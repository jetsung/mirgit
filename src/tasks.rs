//! 后台异步任务与共享执行函数：仓库刷新/详情/更新/删除、镜像列表/增删、目标检测与建仓。
//!
//! 约定（与 AGENTS.md 一致）：
//! - 每个操作提供 `execute_*` 异步执行函数（前置校验、限流退避、provider 调用、缓存落库
//!   与 SSE 推送）；Web 端 `spawn_*` 仅做 `tokio::spawn` 包装，MCP 工具直接 `await`
//!   执行函数并取得结果——两端共享同一执行语义；
//! - provider 调用一律包在 `rate_limited!`（转调 `providers::retry_on_rate_limit`），
//!   等待提示经 `progress` 事件回推；
//! - 共享状态锁只在读写快照的短临界区内持有，任务体内不跨 `await` 持锁；
//! - 令牌只留在后端，镜像 URL 组装在此完成；镜像缓存写库（替代旧 JSON 落盘）。

use std::sync::Mutex;

use crate::commands::AppStateHolder;
use crate::events::{
    EV_MIRRORS_LOADED, EV_OPERATION_RESULT, EV_PROGRESS, EV_REPO_DELETED, EV_REPO_DETAILS_LOADED,
    EV_REPO_TRANSFERRED, EV_REPO_UPDATED, EV_REPOS_LOADED, EV_TARGET_REPO_CHECKED,
    MirrorRefreshSource, MirrorsLoadedEvent, OperationResultEvent, ProgressEvent,
    RepoTransferredEvent, sanitize_mirrors, sanitize_repos,
};
use crate::logic;
use crate::models::{PlatformEntry, PushMirrorInfo, RepoDetails, RepoMetadataUpdate, RepoSummary};
use crate::providers;
use crate::web::SharedState;

/// 限流退避：命中 429/限流文案时 3s→20s 指数退避，等待提示经 `progress` 事件回推 UI。
macro_rules! rate_limited {
    ($state:expr, $op:expr) => {
        providers::retry_on_rate_limit($op, |wait| {
            $state.hub.emit(
                EV_PROGRESS,
                &ProgressEvent {
                    message: format!("命中平台速率限制，{} 秒后重试…", wait.as_secs()),
                },
            );
        })
    };
}

/// 锁定共享状态；poisoned 锁也照常取回内容，避免任务崩溃。
fn lock(state: &Mutex<AppStateHolder>) -> std::sync::MutexGuard<'_, AppStateHolder> {
    use std::sync::PoisonError;
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 发送通用操作结果。
fn emit_result(state: &SharedState, ok: bool, message: impl Into<String>) {
    state.hub.emit(
        EV_OPERATION_RESULT,
        &OperationResultEvent {
            ok,
            message: message.into(),
        },
    );
}

/// 锁内解析源平台：`Some(id)` 按 id 查找（不改变选中态）；`None` 取当前选中平台。
fn resolve_source_locked(
    holder: &AppStateHolder,
    platform_id: Option<&str>,
) -> Result<PlatformEntry, String> {
    match platform_id {
        Some(pid) => holder
            .config
            .platforms
            .iter()
            .find(|p| p.id == pid)
            .cloned()
            .ok_or_else(|| "平台不存在".to_string()),
        None => {
            let pid = holder
                .selected_platform_id
                .clone()
                .ok_or("请先在左侧选择源平台")?;
            holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == pid)
                .cloned()
                .ok_or_else(|| "源平台不存在，请刷新配置".to_string())
        }
    }
}

/// 解析源平台条目快照（短临界区）：`None` 取当前选中平台，`Some(id)` 显式指定。
pub fn source_context_for(
    state: &SharedState,
    platform_id: Option<&str>,
) -> Result<PlatformEntry, String> {
    let holder = lock(&state.holder);
    resolve_source_locked(&holder, platform_id)
}

/// 选中源平台条目快照（短临界区）。
fn source_context(state: &SharedState) -> Result<PlatformEntry, String> {
    source_context_for(state, None)
}

/// 镜像写入前置校验（纯函数，可单测）：
/// 网页令牌是 AtomGit 网页端内部 API 的登录态，缺失即拦截；其他平台无此要求。
pub fn mirror_write_precondition(entry: &PlatformEntry) -> Result<(), String> {
    if entry.platform_type == crate::models::PlatformType::AtomGit
        && entry.web_token.trim().is_empty()
    {
        return Err("需先在编辑平台中填写「网页令牌」（浏览器 F12 复制）".to_string());
    }
    Ok(())
}

/// 组装推送镜像目标 URL（含凭据；只在本模块与 provider 间流转，禁止写日志）。
pub fn compose_mirror_url(target: &PlatformEntry, path: &str) -> String {
    format!(
        "https://{}:{}@{}/{}.git",
        target.username,
        target.token,
        target.git_host(),
        path.trim().trim_end_matches('/')
    )
}

/// 尝试置位仓库删除互斥标志；删除或迁移进行中时返回错误（REST handler 与 MCP 工具共用）。
pub fn try_begin_delete(state: &SharedState) -> Result<(), String> {
    let mut holder = lock(&state.holder);
    if holder.repo_deleting {
        return Err("仓库删除进行中".to_string());
    }
    if holder.repo_transferring {
        return Err("仓库迁移进行中，无法删除".to_string());
    }
    holder.repo_deleting = true;
    Ok(())
}

/// 尝试置位仓库迁移互斥标志；删除或迁移进行中时返回错误（REST handler 共用）。
pub fn try_begin_transfer(state: &SharedState) -> Result<(), String> {
    let mut holder = lock(&state.holder);
    if holder.repo_deleting {
        return Err("仓库删除进行中，无法迁移".to_string());
    }
    if holder.repo_transferring {
        return Err("仓库迁移进行中".to_string());
    }
    holder.repo_transferring = true;
    Ok(())
}

/// 镜像操作执行结果（`mirrors` 为刷新成功后的脱敏列表）。
#[derive(Debug, Clone)]
#[allow(dead_code)] // 供 MCP 工具（src/mcp/tools.rs）读取完整结果字段
pub struct MirrorActionOutcome {
    pub message: String,
    pub mirrors: Option<Vec<PushMirrorInfo>>,
}

/// 目标仓库检测结果。
#[derive(Debug, Clone)]
#[allow(dead_code)] // 供 MCP 工具（src/mcp/tools.rs）读取完整结果字段
pub struct TargetRepoCheckOutcome {
    pub target_platform_id: String,
    pub path: String,
    pub owner: String,
    pub repo_name: String,
    pub exists: bool,
    pub description: String,
}

/// 目标仓库创建结果。
#[derive(Debug, Clone)]
#[allow(dead_code)] // 供 MCP 工具（src/mcp/tools.rs）读取完整结果字段
pub struct CreateRepoOutcome {
    pub platform_id: String,
    pub platform_name: String,
    pub path: String,
    pub owner: String,
    pub repo_name: String,
}

/// 拉取仓库列表：完成后更新内存缓存、落库并推送 `repos-loaded`。
/// `platform_id` 为 `None` 时使用当前选中平台；显式传入时不改变选中态。
pub async fn execute_refresh_repos(
    state: &SharedState,
    platform_id: Option<&str>,
) -> Result<Vec<RepoSummary>, String> {
    let entry = match source_context_for(state, platform_id) {
        Ok(entry) => entry,
        Err(msg) => {
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    let result = match providers::for_entry(&entry) {
        Ok(provider) => rate_limited!(state, || provider.fetch_repos()).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(repos) => {
            {
                let mut holder = lock(&state.holder);
                holder.repos_cache.insert(entry.id.clone(), repos.clone());
            }
            let snapshot = {
                let holder = lock(&state.holder);
                holder
                    .repos_cache
                    .get(&entry.id)
                    .cloned()
                    .unwrap_or_default()
            };
            // 缓存顺序：先入库（repo_cache 表）→ 再同步 Redis / Valkey → 再推送前端。
            if let Err(e) = state.cache.save(&entry.id, &snapshot).await {
                tracing::warn!("写入仓库缓存失败：{e:#}");
            }
            let sanitized = sanitize_repos(&repos);
            state.hub.emit(
                EV_REPOS_LOADED,
                &crate::events::ReposLoadedEvent {
                    platform_id: entry.id.clone(),
                    repos: sanitized.clone(),
                },
            );
            Ok(sanitized)
        }
        Err(e) => {
            let msg = format!("拉取仓库失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 拉取仓库列表（Web 端异步任务包装）。
pub fn spawn_refresh_repos(state: SharedState, platform_id: String) {
    tokio::spawn(async move {
        // 选中平台已切换，过期请求直接丢弃（保持原语义）。
        match source_context(&state) {
            Ok(entry) if entry.id == platform_id => {}
            Ok(_) => return,
            Err(msg) => {
                emit_result(&state, false, msg);
                return;
            }
        }
        let _ = execute_refresh_repos(&state, Some(&platform_id)).await;
    });
}

/// 拉取单仓库详情，推送 `repo-details-loaded`。
pub async fn execute_fetch_details(
    state: &SharedState,
    platform_id: Option<&str>,
    owner: &str,
    name: &str,
) -> Result<RepoDetails, String> {
    let entry = match source_context_for(state, platform_id) {
        Ok(entry) => entry,
        Err(msg) => {
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    let result = match providers::for_entry(&entry) {
        Ok(provider) => rate_limited!(state, || provider.get_repo_details(owner, name)).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(details) => {
            state.hub.emit(
                EV_REPO_DETAILS_LOADED,
                &crate::events::RepoDetailsLoadedEvent {
                    platform_id: entry.id.clone(),
                    details: details.clone(),
                },
            );
            Ok(details)
        }
        Err(e) => {
            let msg = format!("获取仓库详情失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 拉取单仓库详情（Web 端异步任务包装）。
pub fn spawn_fetch_details(state: SharedState, owner: String, name: String) {
    tokio::spawn(async move {
        let _ = execute_fetch_details(&state, None, &owner, &name).await;
    });
}

/// 仓库信息「保存」：推送元数据到上游，成功后拉取最新详情同步列表行并落盘。
pub async fn execute_update_repo(
    state: &SharedState,
    platform_id: Option<&str>,
    owner: &str,
    name: &str,
    update: RepoMetadataUpdate,
) -> Result<RepoDetails, String> {
    let entry = match source_context_for(state, platform_id) {
        Ok(entry) => entry,
        Err(msg) => {
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    let result = async {
        let provider = providers::for_entry(&entry)?;
        rate_limited!(state, || provider.update_repo_metadata(
            owner,
            name,
            update.clone()
        ))
        .await?;
        rate_limited!(state, || provider.get_repo_details(owner, name)).await
    }
    .await;
    match result {
        Ok(details) => {
            {
                let mut holder = lock(&state.holder);
                // 身份字段（owner/name/full_name）不变，仅同步内容字段。
                if let Some(repos) = holder.repos_cache.get_mut(&entry.id)
                    && let Some(row) = repos
                        .iter_mut()
                        .find(|r| r.owner == details.owner && r.name == details.name)
                {
                    row.description = details.description.clone();
                    row.website = details.website.clone();
                    row.private = details.private;
                    row.updated_at = details.updated_at.clone();
                }
            }
            let snapshot = {
                let holder = lock(&state.holder);
                holder
                    .repos_cache
                    .get(&entry.id)
                    .cloned()
                    .unwrap_or_default()
            };
            if let Err(e) = state.cache.save(&entry.id, &snapshot).await {
                tracing::warn!("写入仓库缓存失败：{e:#}");
            }
            state.hub.emit(
                EV_REPO_UPDATED,
                &crate::events::RepoUpdatedEvent {
                    platform_id: entry.id.clone(),
                    details: details.clone(),
                },
            );
            emit_result(
                state,
                true,
                format!(
                    "仓库 {}/{}/ 已更新到平台并同步",
                    details.owner, details.name
                )
                .trim_end_matches('/')
                .to_string(),
            );
            Ok(details)
        }
        Err(e) => {
            let msg = format!("更新仓库 {owner}/{name} 失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 仓库信息「保存」（Web 端异步任务包装）。
pub fn spawn_update_repo(
    state: SharedState,
    owner: String,
    name: String,
    update: RepoMetadataUpdate,
) {
    tokio::spawn(async move {
        let _ = execute_update_repo(&state, None, &owner, &name, update).await;
    });
}

/// 删除远端仓库：调用方须先经 [`try_begin_delete`] 置位互斥标志（所有出口在此复位）。
/// 成功后内存删行 → 仓库缓存落库；写盘失败回滚内存并提示。
pub async fn execute_delete_repo(
    state: &SharedState,
    platform_id: Option<&str>,
    owner: &str,
    name: &str,
) -> Result<(), String> {
    let entry = match source_context_for(state, platform_id) {
        Ok(entry) => entry,
        Err(msg) => {
            lock(&state.holder).repo_deleting = false;
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    let result = match providers::for_entry(&entry) {
        Ok(provider) => rate_limited!(state, || provider.delete_repo(owner, name)).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => {
            let platform_id = entry.id.clone();
            // 内存里先删，并留下回滚用的旧值：远端已销毁，本地缓存必须与库一致。
            let (prev_repos, new_repos) = {
                let mut holder = lock(&state.holder);
                let prev_repos = holder.repos_cache.get(&platform_id).cloned();
                let mut new_repos = prev_repos.clone();
                if let Some(repos) = new_repos.as_mut() {
                    repos.retain(|r| !(r.owner == owner && r.name == name));
                }
                if let Some(repos) = &new_repos {
                    holder
                        .repos_cache
                        .insert(platform_id.clone(), repos.clone());
                }
                (prev_repos, new_repos)
            };
            if let Some(repos) = &new_repos
                && let Err(e) = state.cache.save(&platform_id, repos).await
            {
                // 回滚内存改动并如实报出失败（远端确实已删除）。
                {
                    let mut holder = lock(&state.holder);
                    if let Some(repos) = prev_repos {
                        holder.repos_cache.insert(platform_id, repos);
                    }
                    holder.repo_deleting = false;
                }
                let msg = format!("仓库 {owner}/{name} 已删除，但本地列表写入失败：{e:#}");
                emit_result(state, false, msg.clone());
                return Err(msg);
            }
            lock(&state.holder).repo_deleting = false;
            state.hub.emit(
                EV_REPO_DELETED,
                &crate::events::RepoDeletedEvent {
                    platform_id,
                    owner: owner.to_string(),
                    name: name.to_string(),
                },
            );
            emit_result(state, true, format!("已删除仓库 {owner}/{name}"));
            Ok(())
        }
        Err(e) => {
            lock(&state.holder).repo_deleting = false;
            let msg = format!("删除仓库 {owner}/{name} 失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 删除远端仓库（Web 端异步任务包装；互斥标志已由 handler 经 [`try_begin_delete`] 置位）。
pub fn spawn_delete_repo(state: SharedState, owner: String, name: String) {
    tokio::spawn(async move {
        let _ = execute_delete_repo(&state, None, &owner, &name).await;
    });
}

/// 迁移远端仓库：调用方须先经 [`try_begin_transfer`] 置位互斥标志（所有出口在此复位）。
/// 成功后按旧 `owner`/`name` 就地更新缓存行（`owner`/`full_name`、`web_url = None`）并落库，
/// 再发 `repo-transferred` 事件与成功结果；写库失败回滚内存并如实报错（远端已生效）。
pub async fn execute_transfer_repo(
    state: &SharedState,
    platform_id: Option<&str>,
    owner: &str,
    name: &str,
    new_owner: &str,
) -> Result<(), String> {
    let entry = match source_context_for(state, platform_id) {
        Ok(entry) => entry,
        Err(msg) => {
            lock(&state.holder).repo_transferring = false;
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    let target = match providers::validate_transfer_target(owner, new_owner) {
        Ok(target) => target,
        Err(e) => {
            lock(&state.holder).repo_transferring = false;
            let msg = format!("迁移仓库 {owner}/{name} 失败：{e}");
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    let result = match providers::for_entry(&entry) {
        Ok(provider) => rate_limited!(state, || provider.transfer_repo(owner, name, &target)).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => {
            let platform_id = entry.id.clone();
            let new_full_name = format!("{target}/{name}");
            // 内存里先改，并留下回滚用的旧值：远端已迁移，本地缓存必须与库一致。
            let (prev_repos, new_repos) = {
                let mut holder = lock(&state.holder);
                let prev_repos = holder.repos_cache.get(&platform_id).cloned();
                let mut new_repos = prev_repos.clone();
                if let Some(repos) = new_repos.as_mut() {
                    for row in repos.iter_mut() {
                        if row.owner == owner && row.name == name {
                            row.owner = target.clone();
                            row.full_name = new_full_name.clone();
                            row.web_url = None;
                        }
                    }
                }
                if let Some(repos) = &new_repos {
                    holder
                        .repos_cache
                        .insert(platform_id.clone(), repos.clone());
                }
                (prev_repos, new_repos)
            };
            if let Some(repos) = &new_repos
                && let Err(e) = state.cache.save(&platform_id, repos).await
            {
                // 回滚内存改动并如实报出失败（远端确实已迁移）。
                {
                    let mut holder = lock(&state.holder);
                    if let Some(repos) = prev_repos {
                        holder.repos_cache.insert(platform_id, repos);
                    }
                    holder.repo_transferring = false;
                }
                let msg = format!("仓库 {owner}/{name} 已迁移，但本地列表写入失败：{e:#}");
                emit_result(state, false, msg.clone());
                return Err(msg);
            }
            lock(&state.holder).repo_transferring = false;
            state.hub.emit(
                EV_REPO_TRANSFERRED,
                &RepoTransferredEvent {
                    platform_id,
                    owner: owner.to_string(),
                    name: name.to_string(),
                    new_owner: target.clone(),
                    new_full_name,
                },
            );
            emit_result(
                state,
                true,
                format!("已迁移仓库 {owner}/{name} 至 {target}"),
            );
            Ok(())
        }
        Err(e) => {
            lock(&state.holder).repo_transferring = false;
            let msg = format!("迁移仓库 {owner}/{name} 失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 迁移远端仓库（Web 端异步任务包装；互斥标志已由 handler 经 [`try_begin_transfer`] 置位）。
pub fn spawn_transfer_repo(state: SharedState, owner: String, name: String, new_owner: String) {
    tokio::spawn(async move {
        let _ = execute_transfer_repo(&state, None, &owner, &name, &new_owner).await;
    });
}

/// 拉取推送镜像列表（指定平台条目）：成功后回写缓存、落库并推送 `mirrors-loaded`。
async fn execute_list_mirrors_for_entry(
    state: &SharedState,
    entry: &PlatformEntry,
    owner: &str,
    repo_path: &str,
    source: MirrorRefreshSource,
) -> Result<Vec<PushMirrorInfo>, String> {
    if !providers::supports_push_mirrors(entry.platform_type) {
        return Err("当前平台不支持推送镜像".to_string());
    }
    let mirrors = match providers::for_entry(entry) {
        Ok(provider) => rate_limited!(state, || provider.list_push_mirrors(owner, repo_path)).await,
        Err(e) => Err(e),
    }
    .map_err(|e| format!("拉取推送镜像失败：{e}"))?;
    emit_mirrors_loaded(
        state,
        entry.id.clone(),
        owner.to_string(),
        repo_path.to_string(),
        mirrors.clone(),
        source,
    )
    .await;
    Ok(sanitize_mirrors(&mirrors))
}

/// 拉取推送镜像列表（共享执行函数）：`platform_id` 缺省取当前选中平台。
pub async fn execute_list_mirrors(
    state: &SharedState,
    platform_id: Option<&str>,
    owner: &str,
    repo_path: &str,
    source: MirrorRefreshSource,
) -> Result<Vec<PushMirrorInfo>, String> {
    let entry = source_context_for(state, platform_id)?;
    execute_list_mirrors_for_entry(state, &entry, owner, repo_path, source).await
}

/// 拉取推送镜像列表（Web 端异步任务包装；打开弹窗 / 增删后的收尾刷新共用）。
pub fn spawn_list_mirrors(
    state: SharedState,
    owner: String,
    repo_path: String,
    source: MirrorRefreshSource,
) {
    tokio::spawn(async move {
        let entry = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                emit_result(&state, false, msg);
                return;
            }
        };
        if !providers::supports_push_mirrors(entry.platform_type) {
            return;
        }
        if execute_list_mirrors_for_entry(&state, &entry, &owner, &repo_path, source)
            .await
            .is_err()
        {
            // 原 UI 行为：拉取失败仍以空列表刷新（不清空既有展示）。
            emit_mirrors_loaded(&state, entry.id, owner, repo_path, Vec::new(), source).await;
        }
    });
}

/// 组装并推送 `mirrors-loaded`，同时把镜像快照回写到缓存该仓库的行并落盘。
async fn emit_mirrors_loaded(
    state: &SharedState,
    platform_id: String,
    owner: String,
    repo_path: String,
    mirrors: Vec<PushMirrorInfo>,
    source: MirrorRefreshSource,
) {
    {
        let mut holder = lock(&state.holder);
        if let Some(repos) = holder.repos_cache.get_mut(&platform_id)
            && let Some(row) = repos
                .iter_mut()
                .find(|r| r.owner == owner && (r.path == repo_path || r.name == repo_path))
        {
            row.push_mirrors = mirrors.clone();
        }
    }
    let snapshot = {
        let holder = lock(&state.holder);
        holder
            .repos_cache
            .get(&platform_id)
            .cloned()
            .unwrap_or_default()
    };
    if let Err(e) = state.cache.save(&platform_id, &snapshot).await {
        tracing::warn!("写入仓库缓存失败：{e:#}");
    }
    state.hub.emit(
        EV_MIRRORS_LOADED,
        &MirrorsLoadedEvent {
            platform_id,
            owner,
            repo_path,
            mirrors: sanitize_mirrors(&mirrors),
            source,
        },
    );
}

/// 「添加」推送镜像（共享执行函数）：组装带凭据 URL → add → 刷新列表（两条事件：结果 + 列表）。
/// 前置校验都在发请求前完成（短临界区），执行中标志在派发前置位、所有出口复位。
#[allow(clippy::too_many_arguments)]
pub async fn execute_add_mirror(
    state: &SharedState,
    platform_id: Option<&str>,
    target_platform_id: &str,
    path: &str,
    source_owner: &str,
    source_repo: &str,
) -> Result<MirrorActionOutcome, String> {
    let prepared = {
        let mut holder = lock(&state.holder);
        let prepare: Result<(PlatformEntry, PlatformEntry, String, bool), String> = (|| {
            let entry = resolve_source_locked(&holder, platform_id)?;
            if !providers::supports_push_mirrors(entry.platform_type) {
                return Err("当前平台不支持推送镜像".to_string());
            }
            mirror_write_precondition(&entry)?;
            let target = holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == target_platform_id)
                .cloned()
                .ok_or("目标平台不存在")?;
            if let Some(reason) = logic::mirror_target_credentials_error(&target) {
                return Err(reason);
            }
            // 总量上限是 AtomGit 平台侧规则（单仓同时最多 5 条推送镜像）。
            if entry.platform_type == crate::models::PlatformType::AtomGit {
                let count = holder
                    .repos_cache
                    .get(&entry.id)
                    .and_then(|repos| {
                        repos.iter().find(|r| {
                            r.owner == source_owner
                                && (r.path == source_repo || r.name == source_repo)
                        })
                    })
                    .map(|r| r.push_mirrors.len())
                    .unwrap_or(0);
                if count >= providers::atomgit::MIRROR_TOTAL_LIMIT {
                    return Err(format!(
                        "已达平台上限：单个仓库最多 {} 条推送镜像，请先移除一条再添加",
                        providers::atomgit::MIRROR_TOTAL_LIMIT
                    ));
                }
            }
            let mirror_url = compose_mirror_url(&target, path);
            // 目标平台未配网页令牌时按强制推送镜像处理（与原批量流程一致）。
            let force = target.web_token.trim().is_empty();
            Ok((entry, target, mirror_url, force))
        })();
        let (entry, target, mirror_url, force) = match prepare {
            Ok(v) => v,
            Err(msg) => {
                drop(holder);
                emit_result(state, false, msg.clone());
                return Err(msg);
            }
        };
        if holder.mirror_applying {
            drop(holder);
            let msg = "已有镜像操作执行中，请稍候".to_string();
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
        holder.mirror_applying = true;
        (entry, target, mirror_url, force)
    };
    let (entry, target, mirror_url, force) = prepared;
    let target_name = target.name.clone();
    // 增删与列表拉取分离：增删失败时仍尝试拉取真实列表——
    // 推送列表以拉取结果为准（失败不清空既有展示）；拉取也失败则不推送
    // mirrors-loaded，前端保持原列表与按钮状态不变。
    let added = async {
        let provider = providers::for_entry(&entry)?;
        rate_limited!(state, || provider.add_push_mirror(
            source_owner,
            source_repo,
            &mirror_url,
            force
        ))
        .await
    }
    .await;
    let mirrors = async {
        let provider = providers::for_entry(&entry)?;
        rate_limited!(state, || provider
            .list_push_mirrors(source_owner, source_repo))
        .await
    }
    .await;
    let mut latest = None;
    if let Ok(mirrors) = mirrors {
        emit_mirrors_loaded(
            state,
            entry.id.clone(),
            source_owner.to_string(),
            source_repo.to_string(),
            mirrors.clone(),
            MirrorRefreshSource::Action,
        )
        .await;
        latest = Some(sanitize_mirrors(&mirrors));
    }
    let outcome = match added {
        Ok(()) => {
            let message = format!("已添加 {target_name} 的推送镜像");
            emit_result(state, true, message.clone());
            Ok(MirrorActionOutcome {
                message,
                mirrors: latest,
            })
        }
        Err(e) => {
            let msg = format!("创建 {target_name} 镜像失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    };
    // 操作结束（无论成败）：复位后端执行中标志，否则下一次操作被静默拦截、前端永久锁死。
    lock(&state.holder).mirror_applying = false;
    outcome
}

/// 「添加」推送镜像（Web 端异步任务包装）。
#[allow(clippy::too_many_arguments)]
pub fn spawn_add_mirror(
    state: SharedState,
    target_platform_id: String,
    path: String,
    source_owner: String,
    source_repo: String,
) {
    tokio::spawn(async move {
        let _ = execute_add_mirror(
            &state,
            None,
            &target_platform_id,
            &path,
            &source_owner,
            &source_repo,
        )
        .await;
    });
}

/// 「移除」推送镜像（共享执行函数）：delete（按镜像 ref）→ 刷新列表。
pub async fn execute_remove_mirror(
    state: &SharedState,
    platform_id: Option<&str>,
    mirror_ref: &str,
    source_owner: &str,
    source_repo: &str,
) -> Result<MirrorActionOutcome, String> {
    let entry = {
        let mut holder = lock(&state.holder);
        if holder.mirror_applying {
            drop(holder);
            let msg = "已有镜像操作执行中，请稍候".to_string();
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
        holder.mirror_applying = true;
        let ctx: Result<PlatformEntry, String> = (|| {
            let entry = resolve_source_locked(&holder, platform_id)?;
            if !providers::supports_push_mirrors(entry.platform_type) {
                return Err("当前平台不支持推送镜像".to_string());
            }
            mirror_write_precondition(&entry)?;
            Ok(entry)
        })();
        match ctx {
            Ok(v) => v,
            Err(msg) => {
                holder.mirror_applying = false;
                drop(holder);
                emit_result(state, false, msg.clone());
                return Err(msg);
            }
        }
    };
    // 增删与列表拉取分离：删除失败时仍尝试拉取真实列表——
    // 推送列表以拉取结果为准（失败不清空既有展示）；拉取也失败则不推送
    // mirrors-loaded，前端保持原列表与「移除」按钮状态不变。
    let removed = async {
        let provider = providers::for_entry(&entry)?;
        rate_limited!(state, || provider.delete_push_mirror(
            source_owner,
            source_repo,
            mirror_ref
        ))
        .await
    }
    .await;
    let mirrors = async {
        let provider = providers::for_entry(&entry)?;
        rate_limited!(state, || provider
            .list_push_mirrors(source_owner, source_repo))
        .await
    }
    .await;
    let mut latest = None;
    if let Ok(mirrors) = mirrors {
        emit_mirrors_loaded(
            state,
            entry.id.clone(),
            source_owner.to_string(),
            source_repo.to_string(),
            mirrors.clone(),
            MirrorRefreshSource::Action,
        )
        .await;
        latest = Some(sanitize_mirrors(&mirrors));
    }
    let outcome = match removed {
        Ok(()) => {
            let message = "已移除该目标平台的推送镜像".to_string();
            emit_result(state, true, message.clone());
            Ok(MirrorActionOutcome {
                message,
                mirrors: latest,
            })
        }
        Err(e) => {
            let msg = format!("删除镜像失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    };
    // 操作结束（无论成败）：复位后端执行中标志，否则下一次操作被静默拦截、前端永久锁死。
    lock(&state.holder).mirror_applying = false;
    outcome
}

/// 「移除」推送镜像（Web 端异步任务包装）。
pub fn spawn_remove_mirror(
    state: SharedState,
    mirror_ref: String,
    source_owner: String,
    source_repo: String,
) {
    tokio::spawn(async move {
        let _ = execute_remove_mirror(&state, None, &mirror_ref, &source_owner, &source_repo).await;
    });
}

/// 检测目标平台仓库是否存在（镜像区「创建」第一步）：
/// 不存在时前端打开可见性确认窗，已存在时仅提示且不创建。
pub async fn execute_check_target_repo(
    state: &SharedState,
    target_platform_id: &str,
    path: &str,
    description: &str,
) -> Result<TargetRepoCheckOutcome, String> {
    let target = {
        let holder = lock(&state.holder);
        holder
            .config
            .platforms
            .iter()
            .find(|p| p.id == target_platform_id)
            .cloned()
    };
    let Some(target) = target else {
        let msg = "目标平台不存在".to_string();
        emit_result(state, false, msg.clone());
        return Err(msg);
    };
    let path = logic::normalize_codeup_target_path(&target, path, &target.username);
    let (owner, repo_name) = logic::split_repo_path(&path, &target.username);
    let provider = match providers::for_entry(&target) {
        Ok(provider) => provider,
        Err(e) => {
            let msg = e.to_string();
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    match rate_limited!(state, || provider.repo_exists(&owner, &repo_name)).await {
        Ok(exists) => {
            state.hub.emit(
                EV_TARGET_REPO_CHECKED,
                &crate::events::TargetRepoCheckedEvent {
                    target_platform_id: target.id.clone(),
                    path: path.clone(),
                    exists,
                    description: description.to_string(),
                },
            );
            Ok(TargetRepoCheckOutcome {
                target_platform_id: target.id,
                path,
                owner,
                repo_name,
                exists,
                description: description.to_string(),
            })
        }
        Err(e) => {
            let msg = format!("检测仓库 {owner}/{repo_name} 是否存在失败：{e}");
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 检测目标平台仓库是否存在（Web 端异步任务包装）。
pub fn spawn_check_target_repo(
    state: SharedState,
    target_platform_id: String,
    path: String,
    description: String,
) {
    tokio::spawn(async move {
        let _ = execute_check_target_repo(&state, &target_platform_id, &path, &description).await;
    });
}

/// 在目标平台创建仓库（确认窗「创建」；owner/repo 从目标路径拆分）。
/// 建仓载荷必须携带源仓库描述；仅建仓，不设置推送镜像。
pub async fn execute_create_target_repo(
    state: &SharedState,
    target_platform_id: &str,
    path: &str,
    private: bool,
    description: &str,
) -> Result<CreateRepoOutcome, String> {
    let target = {
        let holder = lock(&state.holder);
        holder
            .config
            .platforms
            .iter()
            .find(|p| p.id == target_platform_id)
            .cloned()
    };
    let Some(target) = target else {
        let msg = "目标平台不存在".to_string();
        emit_result(state, false, msg.clone());
        return Err(msg);
    };
    let path = logic::normalize_codeup_target_path(&target, path, &target.username);
    let (owner, repo_name) = logic::split_repo_path(&path, &target.username);
    let provider = match providers::for_entry(&target) {
        Ok(provider) => provider,
        Err(e) => {
            let msg = e.to_string();
            emit_result(state, false, msg.clone());
            return Err(msg);
        }
    };
    match rate_limited!(state, || provider.create_repo(
        &owner,
        &repo_name,
        private,
        description
    ))
    .await
    {
        Ok(()) => {
            let message = format!("已在 {} 创建仓库 {owner}/{repo_name}", target.name);
            emit_result(state, true, message);
            Ok(CreateRepoOutcome {
                platform_id: target.id,
                platform_name: target.name,
                path,
                owner,
                repo_name,
            })
        }
        Err(e) => {
            let msg = format!("在 {} 创建仓库失败：{e}", target.name);
            emit_result(state, false, msg.clone());
            Err(msg)
        }
    }
}

/// 在目标平台创建仓库（Web 端异步任务包装）。
pub fn spawn_create_target_repo(
    state: SharedState,
    target_platform_id: String,
    path: String,
    private: bool,
    description: String,
) {
    tokio::spawn(async move {
        let _ =
            execute_create_target_repo(&state, &target_platform_id, &path, private, &description)
                .await;
    });
}

/// 保存平台（新增或编辑），Web 端与 MCP 工具共享执行函数。
/// 锁内校验 + 内存变更 + 快照 → drop 守卫 → 锁外 await 落库。
/// 令牌留空沿用原值由 `commands::build_platform` 统一处理；调用方仅输出脱敏视图。
pub async fn execute_save_platform(
    state: &SharedState,
    draft: &crate::commands::PlatformDraft,
) -> Result<PlatformEntry, String> {
    let (entry, all_platforms) = {
        let mut holder = lock(&state.holder);
        let existing = draft
            .id
            .as_deref()
            .and_then(|id| holder.config.platforms.iter().find(|p| p.id == id).cloned());
        if holder
            .config
            .is_name_taken(draft.name.trim(), draft.id.as_deref())
        {
            return Err(format!("平台名称「{}」已存在", draft.name.trim()));
        }
        let entry = crate::commands::build_platform(existing.as_ref(), draft)?;
        if let Some(slot) = holder
            .config
            .platforms
            .iter_mut()
            .find(|p| p.id == entry.id)
        {
            *slot = entry.clone();
        } else {
            holder.config.platforms.push(entry.clone());
        }
        (entry, holder.config.platforms.clone())
    };
    crate::db::platforms::save_all(&state.db, &all_platforms)
        .await
        .map_err(|e| format!("保存平台失败：{e:#}"))?;
    Ok(entry)
}

/// 删除平台并清理其仓库缓存，Web 端与 MCP 工具共享执行函数。
/// 锁内移除平台并快照剩余列表 → drop 守卫 → 删缓存并落库；落库失败按原索引恢复内存。
pub async fn execute_delete_platform(
    state: &SharedState,
    platform_id: &str,
) -> Result<PlatformEntry, String> {
    let (removed, index, remaining) = {
        let mut holder = lock(&state.holder);
        let Some(index) = holder
            .config
            .platforms
            .iter()
            .position(|p| p.id == platform_id)
        else {
            return Err("平台不存在或已删除".to_string());
        };
        let removed = holder.config.platforms.remove(index);
        (removed, index, holder.config.platforms.clone())
    };
    let _ = state.cache.delete(platform_id).await;
    if let Err(e) = crate::db::platforms::save_all(&state.db, &remaining).await {
        let mut holder = lock(&state.holder);
        let restore_at = index.min(holder.config.platforms.len());
        holder.config.platforms.insert(restore_at, removed.clone());
        tracing::warn!(%platform_id, "删除平台落库失败，回滚内存：{e:#}");
        return Err(format!("保存配置失败：{e:#}"));
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PlatformType, RepoMetadataUpdate, RepoSummary};
    use crate::web::{EventHub, SharedState};
    use std::sync::Arc;

    fn entry(pt: PlatformType, web_token: &str, username: &str) -> PlatformEntry {
        let mut e = PlatformEntry::new("t", username, "https://api.example.com", "", "tk", pt);
        e.web_token = web_token.to_string();
        e
    }

    fn repo_summary(owner: &str, name: &str, mirrors: Vec<PushMirrorInfo>) -> RepoSummary {
        RepoSummary {
            owner: owner.into(),
            name: name.into(),
            path: String::new(),
            full_name: format!("{owner}/{name}"),
            description: Some("旧描述".into()),
            website: None,
            private: false,
            web_url: None,
            push_mirrors: mirrors,
            updated_at: None,
        }
    }

    async fn test_state(
        platforms: Vec<PlatformEntry>,
        selected: Option<&str>,
        repos: Vec<(String, Vec<RepoSummary>)>,
    ) -> SharedState {
        let dir = std::env::temp_dir().join(format!("mirgit-tasks-{}", uuid::Uuid::new_v4()));
        let db = crate::db::init_pool(&dir, None)
            .await
            .expect("初始化测试库失败");
        let cache = crate::repo_cache::RepoCache::connect(&db, None)
            .await
            .expect("初始化缓存失败");
        let repos_cache = repos.into_iter().collect();
        SharedState {
            holder: Arc::new(Mutex::new(AppStateHolder {
                config: crate::models::AppConfig {
                    platforms,
                    request_timeout_secs: crate::models::DEFAULT_REQUEST_TIMEOUT_SECS,
                },
                repos_cache,
                selected_platform_id: selected.map(str::to_string),
                repo_deleting: false,
                repo_transferring: false,
                mirror_applying: false,
            })),
            db,
            cache,
            hub: EventHub::new(),
        }
    }

    fn drain_events(rx: &mut tokio::sync::broadcast::Receiver<String>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            out.push(msg);
        }
        out
    }

    fn has_event(events: &[String], name: &str) -> bool {
        events.iter().any(|e| e.starts_with(&format!("{name}|")))
    }

    fn gitea_platform(id: &str, base_url: &str) -> PlatformEntry {
        let mut p = PlatformEntry::new(
            id,
            "alice",
            base_url,
            "",
            "abcdefgh1234",
            PlatformType::Gitea,
        );
        p.id = id.to_string();
        p
    }

    fn repo_json(name: &str) -> String {
        format!(
            r#"{{"name":"{name}","full_name":"alice/{name}","owner":{{"login":"alice"}},"permissions":{{"admin":true,"push":true,"pull":true}},"description":"新描述","website":"https://example.com","private":true,"updated_at":"2026-01-02T03:04:05Z"}}"#
        )
    }

    #[test]
    fn mirror_write_requires_web_token_for_atomgit_only() {
        assert!(mirror_write_precondition(&entry(PlatformType::AtomGit, "  ", "u")).is_err());
        assert!(mirror_write_precondition(&entry(PlatformType::AtomGit, "web", "u")).is_ok());
        assert!(mirror_write_precondition(&entry(PlatformType::Gitea, "", "u")).is_ok());
    }

    #[test]
    fn compose_mirror_url_embeds_credentials_and_path() {
        let url = compose_mirror_url(&entry(PlatformType::Gitea, "", "alice"), "org/demo/");
        assert_eq!(url, "https://alice:tk@api.example.com/org/demo.git");
    }

    #[tokio::test]
    async fn source_context_for_defaults_to_selected_and_explicit_keeps_selection() {
        let mut p1 = entry(PlatformType::Gitea, "", "u");
        p1.id = "p1".into();
        let mut p2 = entry(PlatformType::GitHub, "", "u");
        p2.id = "p2".into();
        let state = test_state(vec![p1, p2], Some("p1"), Vec::new()).await;

        // 缺省取当前选中平台。
        let selected = source_context_for(&state, None).expect("应取选中平台");
        assert_eq!(selected.id, "p1");

        // 显式平台返回指定平台且不改变选中态。
        let explicit = source_context_for(&state, Some("p2")).expect("应取显式平台");
        assert_eq!(explicit.id, "p2");
        assert_eq!(
            lock(&state.holder).selected_platform_id.as_deref(),
            Some("p1"),
            "显式平台不得改变选中态"
        );

        // 无选中平台时缺省报错；显式不存在的平台报「平台不存在」。
        let state = test_state(Vec::new(), None, Vec::new()).await;
        assert!(source_context_for(&state, None).is_err());
        assert_eq!(
            source_context_for(&state, Some("missing")).unwrap_err(),
            "平台不存在"
        );
    }

    #[tokio::test]
    async fn execute_refresh_repos_explicit_platform_ignores_selected_switch() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&limit=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("alpha")))
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&limit=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;
        let mut p1 = entry(PlatformType::Gitea, "", "u");
        p1.id = "p1".into();
        let p2 = gitea_platform("p2", &server.url());
        let state = test_state(vec![p1, p2], Some("p1"), Vec::new()).await;
        let mut rx = state.hub.subscribe();

        // 选中平台是 p1，但显式指定 p2：不做过期丢弃、不改变选中态。
        let repos = execute_refresh_repos(&state, Some("p2"))
            .await
            .expect("显式平台刷新应成功");
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].full_name, "alice/alpha");
        assert_eq!(
            lock(&state.holder).selected_platform_id.as_deref(),
            Some("p1")
        );
        // 内存缓存与数据库缓存同步更新。
        assert_eq!(
            lock(&state.holder).repos_cache["p2"].len(),
            1,
            "内存缓存应更新"
        );
        let stored = state.cache.load_all().await.expect("读取缓存");
        assert_eq!(stored["p2"].len(), 1, "数据库缓存应落库");
        let events = drain_events(&mut rx);
        assert!(has_event(&events, EV_REPOS_LOADED), "应推送 repos-loaded");
        page1.assert_async().await;
        page2.assert_async().await;
    }

    #[tokio::test]
    async fn execute_refresh_repos_default_reads_selected_platform() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&limit=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("alpha")))
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&limit=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        let repos = execute_refresh_repos(&state, None)
            .await
            .expect("缺省选中平台刷新应成功");
        assert_eq!(repos.len(), 1);
    }

    #[tokio::test]
    async fn execute_update_repo_updates_cache_and_emits_events() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("PATCH", "/api/v1/repos/alice/demo")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo"))
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/repos/alice/demo")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo"))
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![p1],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", Vec::new())])],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let details = execute_update_repo(
            &state,
            Some("p1"),
            "alice",
            "demo",
            RepoMetadataUpdate {
                description: Some("新描述".into()),
                website: Some("https://example.com".into()),
                private: true,
            },
        )
        .await
        .expect("更新应成功");
        assert_eq!(details.description.as_deref(), Some("新描述"));
        let (cached_description, cached_private) = {
            let holder = lock(&state.holder);
            let cached = &holder.repos_cache["p1"][0];
            (cached.description.clone(), cached.private)
        };
        assert_eq!(cached_description.as_deref(), Some("新描述"));
        assert!(cached_private);
        let stored = state.cache.load_all().await.expect("读取缓存");
        assert_eq!(
            stored["p1"][0].description.as_deref(),
            Some("新描述"),
            "数据库缓存应同步"
        );
        let events = drain_events(&mut rx);
        assert!(has_event(&events, EV_REPO_UPDATED), "应推送 repo-updated");
        assert!(has_event(&events, EV_OPERATION_RESULT), "应推送操作结果");
    }

    #[tokio::test]
    async fn execute_update_repo_failure_emits_error_result() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("PATCH", "/api/v1/repos/alice/demo")
            .with_status(500)
            .with_body("boom")
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        let mut rx = state.hub.subscribe();

        let err = execute_update_repo(
            &state,
            Some("p1"),
            "alice",
            "demo",
            RepoMetadataUpdate {
                description: None,
                website: None,
                private: false,
            },
        )
        .await
        .expect_err("平台失败应上抛");
        assert!(err.contains("更新仓库 alice/demo 失败"), "{err}");
        let events = drain_events(&mut rx);
        let result_event = events
            .iter()
            .find(|e| e.starts_with(&format!("{EV_OPERATION_RESULT}|")))
            .expect("应推送 operation-result");
        assert!(result_event.contains("\"ok\":false"), "{result_event}");
    }

    #[tokio::test]
    async fn try_begin_delete_rejects_when_in_progress() {
        let state = test_state(Vec::new(), None, Vec::new()).await;
        assert!(try_begin_delete(&state).is_ok());
        assert!(lock(&state.holder).repo_deleting);
        assert_eq!(
            try_begin_delete(&state).unwrap_err(),
            "仓库删除进行中",
            "互斥标志置位后再次删除应被拒"
        );
    }

    #[tokio::test]
    async fn execute_delete_repo_success_updates_cache_and_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("DELETE", "/api/v1/repos/alice/demo")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![p1],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", Vec::new())])],
        )
        .await;
        try_begin_delete(&state).expect("置位互斥标志");
        let mut rx = state.hub.subscribe();

        execute_delete_repo(&state, Some("p1"), "alice", "demo")
            .await
            .expect("删除应成功");
        assert!(!lock(&state.holder).repo_deleting, "成功后应复位互斥标志");
        assert!(
            lock(&state.holder).repos_cache["p1"].is_empty(),
            "缓存应移除已删仓库"
        );
        let stored = state.cache.load_all().await.expect("读取缓存");
        assert!(stored["p1"].is_empty(), "数据库缓存应同步");
        let events = drain_events(&mut rx);
        assert!(has_event(&events, EV_REPO_DELETED), "应推送 repo-deleted");
        assert!(has_event(&events, EV_OPERATION_RESULT), "应推送操作结果");
    }

    #[tokio::test]
    async fn try_begin_transfer_respects_delete_and_transfer_mutex() {
        let state = test_state(Vec::new(), None, Vec::new()).await;

        // 迁移置位后：重复迁移与删除均被拒。
        try_begin_transfer(&state).expect("置位迁移标志");
        assert!(lock(&state.holder).repo_transferring);
        assert_eq!(try_begin_transfer(&state).unwrap_err(), "仓库迁移进行中");
        assert!(
            try_begin_delete(&state).unwrap_err().contains("迁移进行中"),
            "迁移期间应拒绝删除"
        );
        assert!(!lock(&state.holder).repo_deleting, "被拒时不得置位删除标志");

        // 复位后放行删除；删除进行中拒绝迁移。
        lock(&state.holder).repo_transferring = false;
        try_begin_delete(&state).expect("复位后应可置位删除标志");
        assert!(lock(&state.holder).repo_deleting);
        assert!(
            try_begin_transfer(&state)
                .unwrap_err()
                .contains("删除进行中"),
            "删除期间应拒绝迁移"
        );
        assert!(
            !lock(&state.holder).repo_transferring,
            "被拒时不得置位迁移标志"
        );

        // 删除复位后放行迁移。
        lock(&state.holder).repo_deleting = false;
        try_begin_transfer(&state).expect("删除复位后应可迁移");
        assert!(lock(&state.holder).repo_transferring);
    }

    #[tokio::test]
    async fn execute_transfer_repo_success_updates_cache_and_emits_events() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/repos/alice/demo/transfer")
            .match_header("authorization", "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "new_owner": "acme",
            })))
            .with_status(202)
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let mut row = repo_summary("alice", "demo", Vec::new());
        row.path = "demo".into();
        row.web_url = Some("https://git.example.com/alice/demo".into());
        let state = test_state(vec![p1], Some("p1"), vec![("p1".into(), vec![row])]).await;
        try_begin_transfer(&state).expect("置位迁移标志");
        let mut rx = state.hub.subscribe();

        execute_transfer_repo(&state, Some("p1"), "alice", "demo", " acme ")
            .await
            .expect("迁移应成功");
        assert!(
            !lock(&state.holder).repo_transferring,
            "成功后应复位迁移标志"
        );
        {
            let holder = lock(&state.holder);
            let row = &holder.repos_cache["p1"][0];
            assert_eq!(row.owner, "acme");
            assert_eq!(row.full_name, "acme/demo");
            assert_eq!(row.path, "demo", "仓库名/path 不变");
            assert!(row.web_url.is_none(), "旧网页地址应清空");
            assert_eq!(row.description.as_deref(), Some("旧描述"));
        }
        let stored = state.cache.load_all().await.expect("读取缓存");
        assert_eq!(stored["p1"][0].owner, "acme");
        assert_eq!(stored["p1"][0].full_name, "acme/demo");
        let events = drain_events(&mut rx);
        assert!(
            has_event(&events, EV_REPO_TRANSFERRED),
            "应推送 repo-transferred"
        );
        let transferred = events
            .iter()
            .find(|e| e.starts_with(&format!("{EV_REPO_TRANSFERRED}|")))
            .expect("应推送 repo-transferred 事件");
        assert!(
            transferred.contains("\"new_owner\":\"acme\""),
            "{transferred}"
        );
        assert!(
            transferred.contains("\"new_full_name\":\"acme/demo\""),
            "{transferred}"
        );
        assert!(has_event(&events, EV_OPERATION_RESULT), "应推送操作结果");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn execute_transfer_repo_failure_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/api/v1/repos/alice/demo/transfer")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"not allowed"}"#)
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        try_begin_transfer(&state).expect("置位迁移标志");
        let mut rx = state.hub.subscribe();

        let err = execute_transfer_repo(&state, Some("p1"), "alice", "demo", "acme")
            .await
            .expect_err("平台拒绝应上抛");
        assert!(err.contains("迁移仓库 alice/demo 失败"), "{err}");
        assert!(err.contains("not allowed"), "应保留平台原文：{err}");
        assert!(
            !lock(&state.holder).repo_transferring,
            "失败出口应复位迁移标志"
        );
        let events = drain_events(&mut rx);
        let result_event = events
            .iter()
            .find(|e| e.starts_with(&format!("{EV_OPERATION_RESULT}|")))
            .expect("应推送 operation-result");
        assert!(result_event.contains("\"ok\":false"), "{result_event}");
    }

    #[tokio::test]
    async fn execute_transfer_repo_invalid_target_sends_no_request_and_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/repos/alice/demo/transfer")
            .expect(0)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        let mut rx = state.hub.subscribe();

        for target in ["", "   ", "ALICE", "/acme", "acme/", "a b", "a//b"] {
            lock(&state.holder).repo_transferring = true;
            let err = execute_transfer_repo(&state, Some("p1"), "alice", "demo", target)
                .await
                .expect_err("非法目标应被拒");
            assert!(err.contains("迁移仓库 alice/demo 失败"), "{err}");
            assert!(!lock(&state.holder).repo_transferring, "校验失败应复位标志");
        }
        let events = drain_events(&mut rx);
        assert!(events.iter().all(|e| e.contains("\"ok\":false")));
        assert!(
            !events
                .iter()
                .any(|e| e.starts_with(&format!("{EV_REPO_TRANSFERRED}|")))
        );
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn execute_transfer_repo_cache_failure_rolls_back_memory() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/api/v1/repos/alice/demo/transfer")
            .with_status(202)
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let mut row = repo_summary("alice", "demo", Vec::new());
        row.web_url = Some("https://git.example.com/alice/demo".into());
        let state = test_state(vec![p1], Some("p1"), vec![("p1".into(), vec![row])]).await;
        try_begin_transfer(&state).expect("置位迁移标志");
        // 关闭数据库池使缓存落库失败。
        state.db.close().await;
        let mut rx = state.hub.subscribe();

        let err = execute_transfer_repo(&state, Some("p1"), "alice", "demo", "acme")
            .await
            .expect_err("写库失败应上抛");
        assert!(err.contains("已迁移"), "{err}");
        assert!(err.contains("本地列表写入失败"), "{err}");
        assert!(
            !lock(&state.holder).repo_transferring,
            "写库失败出口应复位标志"
        );
        {
            let holder = lock(&state.holder);
            let row = &holder.repos_cache["p1"][0];
            assert_eq!(row.owner, "alice", "内存应回滚旧归属");
            assert_eq!(row.full_name, "alice/demo");
            assert_eq!(
                row.web_url.as_deref(),
                Some("https://git.example.com/alice/demo"),
                "内存应回滚旧网页地址"
            );
        }
        let events = drain_events(&mut rx);
        assert!(
            !events
                .iter()
                .any(|e| e.starts_with(&format!("{EV_REPO_TRANSFERRED}|"))),
            "写库失败不得推送成功事件"
        );
        assert!(has_event(&events, EV_OPERATION_RESULT));
    }

    #[tokio::test]
    async fn execute_delete_repo_failure_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("DELETE", "/api/v1/repos/alice/demo")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"not allowed"}"#)
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        try_begin_delete(&state).expect("置位互斥标志");
        let mut rx = state.hub.subscribe();

        let err = execute_delete_repo(&state, Some("p1"), "alice", "demo")
            .await
            .expect_err("平台拒绝应上抛");
        assert!(err.contains("删除仓库 alice/demo 失败"), "{err}");
        assert!(!lock(&state.holder).repo_deleting, "失败出口应复位互斥标志");
        let events = drain_events(&mut rx);
        assert!(has_event(&events, EV_OPERATION_RESULT));
    }

    #[tokio::test]
    async fn execute_list_mirrors_unsupported_platform_returns_error() {
        let mut p1 = entry(PlatformType::GitHub, "", "u");
        p1.id = "p1".into();
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        let err = execute_list_mirrors(
            &state,
            Some("p1"),
            "alice",
            "demo",
            MirrorRefreshSource::List,
        )
        .await
        .expect_err("GitHub 不支持推送镜像");
        assert_eq!(err, "当前平台不支持推送镜像");
    }

    #[tokio::test]
    async fn execute_list_mirrors_success_sanitizes_credentials_and_updates_cache() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[{"remote_name":"remote1","remote_address":"https://user:SECRET@host/owner/repo.git","sync_on_commit":true}]"#,
            )
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![p1],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", Vec::new())])],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let mirrors = execute_list_mirrors(
            &state,
            Some("p1"),
            "alice",
            "demo",
            MirrorRefreshSource::List,
        )
        .await
        .expect("拉取应成功");
        assert_eq!(mirrors.len(), 1);
        assert!(
            !mirrors[0].url.contains("SECRET"),
            "工具返回应剥除凭据：{}",
            mirrors[0].url
        );
        let events = drain_events(&mut rx);
        let mirror_event = events
            .iter()
            .find(|e| e.starts_with(&format!("{EV_MIRRORS_LOADED}|")))
            .expect("应推送 mirrors-loaded");
        assert!(!mirror_event.contains("SECRET"), "事件载荷应脱敏");
        assert_eq!(
            lock(&state.holder).repos_cache["p1"][0].push_mirrors.len(),
            1
        );
    }

    #[tokio::test]
    async fn execute_add_mirror_preconditions_reject_without_requests() {
        // AtomGit 缺网页令牌。
        let mut atomgit = entry(PlatformType::AtomGit, "  ", "u");
        atomgit.id = "atom".into();
        let mut target = entry(PlatformType::Gitea, "", "bob");
        target.id = "target".into();
        let state = test_state(vec![atomgit, target.clone()], Some("atom"), Vec::new()).await;
        let err = execute_add_mirror(&state, Some("atom"), "target", "org/demo", "alice", "demo")
            .await
            .expect_err("AtomGit 缺网页令牌应被拒");
        assert!(err.contains("网页令牌"), "{err}");
        assert!(!lock(&state.holder).mirror_applying, "前置失败不应置位标志");

        // 目标平台凭据不完整。
        let mut src = entry(PlatformType::Gitea, "", "alice");
        src.id = "src".into();
        let mut empty_target = entry(PlatformType::Gitea, "", "");
        empty_target.id = "empty".into();
        empty_target.token.clear();
        let state = test_state(vec![src.clone(), empty_target], Some("src"), Vec::new()).await;
        let err = execute_add_mirror(&state, Some("src"), "empty", "org/demo", "alice", "demo")
            .await
            .expect_err("目标平台缺凭据应被拒");
        assert!(!err.is_empty());

        // AtomGit 单仓镜像总量上限。
        let mut atomgit = entry(PlatformType::AtomGit, "web-tk", "u");
        atomgit.id = "atom".into();
        let mut target = entry(PlatformType::Gitea, "", "bob");
        target.id = "target".into();
        let full_mirrors = vec![
            PushMirrorInfo {
                id: 1,
                url: "https://host/a/b.git".into(),
                force: false,
                is_private: false,
                number_of_failures: 0,
                created_at: None,
                last_update_at: None,
                remote_name: None,
            };
            5
        ];
        let state = test_state(
            vec![atomgit, target.clone()],
            Some("atom"),
            vec![(
                "atom".into(),
                vec![repo_summary("alice", "demo", full_mirrors)],
            )],
        )
        .await;
        let err = execute_add_mirror(&state, Some("atom"), "target", "org/demo", "alice", "demo")
            .await
            .expect_err("达到 5 条上限应被拒");
        assert!(err.contains("已达平台上限"), "{err}");

        // 镜像操作互斥。
        let state = test_state(vec![src.clone(), target], Some("src"), Vec::new()).await;
        lock(&state.holder).mirror_applying = true;
        let err = execute_add_mirror(&state, Some("src"), "target", "org/demo", "alice", "demo")
            .await
            .expect_err("互斥中应被拒");
        assert_eq!(err, "已有镜像操作执行中，请稍候");
        assert!(
            lock(&state.holder).mirror_applying,
            "互斥拒绝不应复位既有标志"
        );
    }

    #[tokio::test]
    async fn execute_add_mirror_success_updates_cache_and_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/api/v1/repos/alice/demo/push_mirrors")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "remote_address": "https://target.example.com/org/demo.git",
                "remote_username": "bob",
                "remote_password": "target-token",
                "interval": "0",
                "sync_on_commit": true,
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(r#"{"remote_name":"remote1"}"#)
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[{"remote_name":"remote1","remote_address":"https://bob:SECRET@target.example.com/org/demo.git","sync_on_commit":true}]"#,
            )
            .expect(1)
            .create_async()
            .await;
        let src = gitea_platform("src", &server.url());
        let mut target = PlatformEntry::new(
            "Target",
            "bob",
            "https://target.example.com/api/v1",
            "",
            "target-token",
            PlatformType::Gitea,
        );
        target.id = "target".into();
        let state = test_state(
            vec![src, target],
            Some("src"),
            vec![(
                "src".into(),
                vec![repo_summary("alice", "demo", Vec::new())],
            )],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let outcome =
            execute_add_mirror(&state, Some("src"), "target", "org/demo", "alice", "demo")
                .await
                .expect("添加镜像应成功");
        assert!(outcome.message.contains("已添加"), "{}", outcome.message);
        let latest = outcome.mirrors.expect("应返回刷新后的镜像列表");
        assert_eq!(latest.len(), 1);
        assert!(
            !latest[0].url.contains("SECRET"),
            "返回列表应脱敏：{}",
            latest[0].url
        );
        assert!(!lock(&state.holder).mirror_applying, "成功后应复位标志");
        assert_eq!(
            lock(&state.holder).repos_cache["src"][0].push_mirrors.len(),
            1
        );
        let events = drain_events(&mut rx);
        assert!(has_event(&events, EV_MIRRORS_LOADED));
        assert!(has_event(&events, EV_OPERATION_RESULT));
        let all = events.join("\n");
        assert!(!all.contains("target-token"), "事件不得泄露目标凭据");
    }

    #[tokio::test]
    async fn execute_add_mirror_failure_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(500)
            .with_body("boom")
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(500)
            .expect(1)
            .create_async()
            .await;
        let src = gitea_platform("src", &server.url());
        let mut target = PlatformEntry::new(
            "Target",
            "bob",
            "https://target.example.com/api/v1",
            "",
            "target-token",
            PlatformType::Gitea,
        );
        target.id = "target".into();
        let state = test_state(vec![src, target], Some("src"), Vec::new()).await;

        let err = execute_add_mirror(&state, Some("src"), "target", "org/demo", "alice", "demo")
            .await
            .expect_err("创建失败应上抛");
        assert!(err.contains("创建 Target 镜像失败"), "{err}");
        assert!(!lock(&state.holder).mirror_applying, "失败出口应复位标志");
    }

    #[tokio::test]
    async fn execute_remove_mirror_mutex_success_and_failure_reset() {
        let mut server = mockito::Server::new_async().await;
        let delete = server
            .mock("DELETE", "/api/v1/repos/alice/demo/push_mirrors/remote1")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;
        let list = server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;
        let src = gitea_platform("src", &server.url());
        let state = test_state(
            vec![src],
            Some("src"),
            vec![(
                "src".into(),
                vec![repo_summary("alice", "demo", Vec::new())],
            )],
        )
        .await;

        // 互斥中直接拒绝。
        lock(&state.holder).mirror_applying = true;
        let err = execute_remove_mirror(&state, Some("src"), "remote1", "alice", "demo")
            .await
            .expect_err("互斥中应被拒");
        assert_eq!(err, "已有镜像操作执行中，请稍候");
        lock(&state.holder).mirror_applying = false;

        let outcome = execute_remove_mirror(&state, Some("src"), "remote1", "alice", "demo")
            .await
            .expect("移除应成功");
        assert!(outcome.message.contains("已移除"), "{}", outcome.message);
        assert_eq!(outcome.mirrors.expect("应返回最新列表").len(), 0);
        assert!(!lock(&state.holder).mirror_applying, "成功后应复位标志");
        delete.assert_async().await;
        list.assert_async().await;

        // 失败出口同样复位标志。
        let mut server2 = mockito::Server::new_async().await;
        server2
            .mock("DELETE", "/api/v1/repos/alice/demo/push_mirrors/remote1")
            .with_status(500)
            .expect(1)
            .create_async()
            .await;
        server2
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(500)
            .expect(1)
            .create_async()
            .await;
        let src2 = gitea_platform("src2", &server2.url());
        let state2 = test_state(vec![src2], Some("src2"), Vec::new()).await;
        let err = execute_remove_mirror(&state2, Some("src2"), "remote1", "alice", "demo")
            .await
            .expect_err("删除失败应上抛");
        assert!(err.contains("删除镜像失败"), "{err}");
        assert!(!lock(&state2.holder).mirror_applying, "失败出口应复位标志");
    }

    #[tokio::test]
    async fn execute_create_target_repo_normalizes_path_and_carries_description() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/api/v1/user")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"login":"alice"}"#)
            .expect(1)
            .create_async()
            .await;
        let create = server
            .mock("POST", "/api/v1/user/repos")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "name": "demo",
                "private": true,
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo"))
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        let mut rx = state.hub.subscribe();

        let outcome = execute_create_target_repo(&state, "p1", "alice/demo", true, "源仓库描述")
            .await
            .expect("建仓应成功");
        assert_eq!(outcome.owner, "alice");
        assert_eq!(outcome.repo_name, "demo");
        assert_eq!(outcome.path, "alice/demo");
        assert!(has_event(&drain_events(&mut rx), EV_OPERATION_RESULT));
        create.assert_async().await;
    }

    #[tokio::test]
    async fn execute_check_target_repo_emits_checked_event() {
        let mut server = mockito::Server::new_async().await;
        let hit = server
            .mock("GET", "/api/v1/repos/alice/demo")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo"))
            .expect(1)
            .create_async()
            .await;
        let p1 = gitea_platform("p1", &server.url());
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;
        let mut rx = state.hub.subscribe();

        let outcome = execute_check_target_repo(&state, "p1", "alice/demo", "描述")
            .await
            .expect("检测应成功");
        assert!(outcome.exists);
        assert_eq!(outcome.path, "alice/demo");
        let events = drain_events(&mut rx);
        assert!(has_event(&events, EV_TARGET_REPO_CHECKED));
        hit.assert_async().await;
    }

    #[tokio::test]
    async fn execute_delete_platform_removes_platform_and_clears_cache() {
        let mut p1 = gitea_platform("p1", "https://git.example.com/api/v1");
        p1.name = "Main".into();
        let mut p2 = gitea_platform("p2", "https://git2.example.com/api/v1");
        p2.name = "Second".into();
        let state = test_state(vec![p1.clone(), p2.clone()], Some("p1"), Vec::new()).await;
        crate::db::platforms::save_all(&state.db, &[p1, p2])
            .await
            .expect("初始化平台落库失败");
        state
            .cache
            .save("p1", &[repo_summary("alice", "demo", Vec::new())])
            .await
            .expect("初始化缓存失败");

        let removed = execute_delete_platform(&state, "p1")
            .await
            .expect("删除平台应成功");
        assert_eq!(removed.id, "p1");
        {
            let holder = lock(&state.holder);
            let ids: Vec<&str> = holder
                .config
                .platforms
                .iter()
                .map(|p| p.id.as_str())
                .collect();
            assert_eq!(ids, vec!["p2"], "内存应移除已删平台");
        }
        let stored = crate::db::platforms::load_all(&state.db)
            .await
            .expect("读取平台失败");
        assert_eq!(stored.len(), 1, "数据库应移除已删平台");
        assert_eq!(stored[0].id, "p2");
        let cache = state.cache.load_all().await.expect("读取缓存失败");
        assert!(!cache.contains_key("p1"), "仓库缓存应被清理");
    }

    #[tokio::test]
    async fn execute_delete_platform_unknown_returns_error() {
        let mut p1 = gitea_platform("p1", "https://git.example.com/api/v1");
        p1.name = "Main".into();
        let state = test_state(vec![p1], Some("p1"), Vec::new()).await;

        let err = execute_delete_platform(&state, "nope")
            .await
            .expect_err("未知平台应报错");
        assert_eq!(err, "平台不存在或已删除");
        assert_eq!(
            lock(&state.holder).config.platforms.len(),
            1,
            "失败不应移除任何平台"
        );
    }

    #[tokio::test]
    async fn execute_delete_platform_db_failure_rolls_back_memory() {
        let mut p1 = gitea_platform("p1", "https://git.example.com/api/v1");
        p1.name = "Main".into();
        let mut p2 = gitea_platform("p2", "https://git2.example.com/api/v1");
        p2.name = "Second".into();
        let state = test_state(vec![p1, p2], Some("p1"), Vec::new()).await;
        // 关闭数据库池使落库失败。
        state.db.close().await;

        let err = execute_delete_platform(&state, "p1")
            .await
            .expect_err("落库失败应报错");
        assert!(err.contains("保存配置失败"), "{err}");
        let ids: Vec<String> = lock(&state.holder)
            .config
            .platforms
            .iter()
            .map(|p| p.id.clone())
            .collect();
        assert_eq!(ids, vec!["p1", "p2"], "失败应按原索引恢复内存");
    }
}
