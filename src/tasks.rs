//! 后台异步任务：仓库刷新/详情/更新/删除、镜像列表/增删、目标检测与建仓。
//!
//! 约定（与 AGENTS.md 一致）：
//! - 所有网络操作跑在 `tokio::spawn`，结果经 EventHub（SSE）推送到前端，不阻塞 UI；
//! - provider 调用一律包在 `rate_limited!`（转调 `providers::retry_on_rate_limit`），
//!   等待提示经 `progress` 事件回推；
//! - 共享状态锁只在读写快照的短临界区内持有，任务体内不跨 `await` 持锁；
//! - 令牌只留在后端，镜像 URL 组装在此完成；镜像缓存写库（替代旧 JSON 落盘）。

use std::sync::Mutex;

use crate::commands::AppStateHolder;
use crate::events::{
    EV_MIRRORS_LOADED, EV_OPERATION_RESULT, EV_PROGRESS, EV_REPO_DELETED, EV_REPO_DETAILS_LOADED,
    EV_REPO_UPDATED, EV_REPOS_LOADED, EV_TARGET_REPO_CHECKED, MirrorRefreshSource,
    MirrorsLoadedEvent, OperationResultEvent, ProgressEvent, sanitize_mirrors, sanitize_repos,
};
use crate::logic;
use crate::models::{PlatformEntry, PushMirrorInfo, RepoMetadataUpdate};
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

/// 选中源平台条目快照（短临界区）。
fn source_context(state: &SharedState) -> Result<PlatformEntry, String> {
    let holder = lock(&state.holder);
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

/// 落盘某平台的仓库缓存（当前内存快照）。
/// 拉取仓库列表：完成后更新内存缓存、落盘并推送 `repos-loaded`。
pub fn spawn_refresh_repos(state: SharedState, platform_id: String) {
    tokio::spawn(async move {
        let entry = match source_context(&state) {
            Ok(entry) if entry.id == platform_id => entry,
            Ok(_) => return, // 选中平台已切换，过期请求直接丢弃
            Err(msg) => {
                emit_result(&state, false, msg);
                return;
            }
        };
        let result = match providers::for_entry(&entry) {
            Ok(provider) => rate_limited!(&state, || provider.fetch_repos()).await,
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
                state.hub.emit(
                    EV_REPOS_LOADED,
                    &crate::events::ReposLoadedEvent {
                        platform_id: entry.id.clone(),
                        repos: sanitize_repos(&repos),
                    },
                );
            }
            Err(e) => emit_result(&state, false, format!("拉取仓库失败：{e}")),
        }
    });
}

/// 拉取单仓库详情，推送 `repo-details-loaded`。
pub fn spawn_fetch_details(state: SharedState, owner: String, name: String) {
    tokio::spawn(async move {
        let entry = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                emit_result(&state, false, msg);
                return;
            }
        };
        let result = match providers::for_entry(&entry) {
            Ok(provider) => {
                rate_limited!(&state, || provider.get_repo_details(&owner, &name)).await
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(details) => {
                state.hub.emit(
                    EV_REPO_DETAILS_LOADED,
                    &crate::events::RepoDetailsLoadedEvent {
                        platform_id: entry.id.clone(),
                        details,
                    },
                );
            }
            Err(e) => emit_result(&state, false, format!("获取仓库详情失败：{e}")),
        }
    });
}

/// 仓库信息「保存」：推送元数据到上游，成功后拉取最新详情同步列表行并落盘。
pub fn spawn_update_repo(
    state: SharedState,
    owner: String,
    name: String,
    update: RepoMetadataUpdate,
) {
    tokio::spawn(async move {
        let entry = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                emit_result(&state, false, msg);
                return;
            }
        };
        let result = async {
            let provider = providers::for_entry(&entry)?;
            rate_limited!(&state, || provider.update_repo_metadata(
                &owner,
                &name,
                update.clone()
            ))
            .await?;
            rate_limited!(&state, || provider.get_repo_details(&owner, &name)).await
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
                    &state,
                    true,
                    format!(
                        "仓库 {}/{}/ 已更新到平台并同步",
                        details.owner, details.name
                    )
                    .trim_end_matches('/')
                    .to_string(),
                );
            }
            Err(e) => emit_result(&state, false, format!("更新仓库 {owner}/{name} 失败：{e}")),
        }
    });
}

/// 删除远端仓库：成功后内存删行 → 仓库缓存落库；写盘失败回滚内存并提示。
pub fn spawn_delete_repo(state: SharedState, owner: String, name: String) {
    tokio::spawn(async move {
        let entry = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                lock(&state.holder).repo_deleting = false;
                emit_result(&state, false, msg);
                return;
            }
        };
        let result = match providers::for_entry(&entry) {
            Ok(provider) => rate_limited!(&state, || provider.delete_repo(&owner, &name)).await,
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
                    emit_result(
                        &state,
                        false,
                        format!("仓库 {owner}/{name} 已删除，但本地列表写入失败：{e:#}"),
                    );
                    return;
                }
                lock(&state.holder).repo_deleting = false;
                state.hub.emit(
                    EV_REPO_DELETED,
                    &crate::events::RepoDeletedEvent {
                        platform_id,
                        owner: owner.clone(),
                        name: name.clone(),
                    },
                );
                emit_result(&state, true, format!("已删除仓库 {owner}/{name}"));
            }
            Err(e) => {
                lock(&state.holder).repo_deleting = false;
                emit_result(&state, false, format!("删除仓库 {owner}/{name} 失败：{e}"));
            }
        }
    });
}

/// 拉取推送镜像列表（打开弹窗 / 增删后的收尾刷新共用）。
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
        let mirrors = match providers::for_entry(&entry) {
            Ok(provider) => rate_limited!(&state, || provider
                .list_push_mirrors(&owner, &repo_path))
            .await
            .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        emit_mirrors_loaded(&state, entry.id, owner, repo_path, mirrors, source).await;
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

/// 「添加」推送镜像：组装带凭据 URL → add → 刷新列表（两条事件：结果 + 列表）。
#[allow(clippy::too_many_arguments)]
pub fn spawn_add_mirror(
    state: SharedState,
    target_platform_id: String,
    path: String,
    source_owner: String,
    source_repo: String,
) {
    // 前置校验都在发请求前完成（短临界区），执行中标志在派发前置位。
    let prepared = {
        let mut holder = lock(&state.holder);
        let prepare: Result<(PlatformEntry, PlatformEntry, String, bool), String> = (|| {
            let entry = {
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
                    .ok_or("源平台不存在")?
            };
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
            let mirror_url = compose_mirror_url(&target, &path);
            // 目标平台未配网页令牌时按强制推送镜像处理（与原批量流程一致）。
            let force = target.web_token.trim().is_empty();
            Ok((entry, target, mirror_url, force))
        })();
        let (entry, target, mirror_url, force) = match prepare {
            Ok(v) => v,
            Err(msg) => {
                emit_result(&state, false, msg);
                return;
            }
        };
        if holder.mirror_applying {
            // 不静默丢弃：返回错误让前端复位执行中状态（否则前端锁死）。
            emit_result(&state, false, "已有镜像操作执行中，请稍候");
            return;
        }
        holder.mirror_applying = true;
        (entry, target, mirror_url, force)
    };
    let (entry, target, mirror_url, force) = prepared;
    let target_name = target.name.clone();
    tokio::spawn(async move {
        // 增删与列表拉取分离：增删失败时仍尝试拉取真实列表——
        // 推送列表以拉取结果为准（失败不清空既有展示）；拉取也失败则不推送
        // mirrors-loaded，前端保持原列表与按钮状态不变。
        let added = async {
            let provider = providers::for_entry(&entry)?;
            rate_limited!(&state, || provider.add_push_mirror(
                &source_owner,
                &source_repo,
                &mirror_url,
                force
            ))
            .await
        }
        .await;
        let mirrors = async {
            let provider = providers::for_entry(&entry)?;
            rate_limited!(&state, || provider
                .list_push_mirrors(&source_owner, &source_repo))
            .await
        }
        .await;
        if let Ok(mirrors) = mirrors {
            emit_mirrors_loaded(
                &state,
                entry.id.clone(),
                source_owner.clone(),
                source_repo.clone(),
                mirrors,
                MirrorRefreshSource::Action,
            )
            .await;
        }
        match added {
            Ok(()) => emit_result(&state, true, format!("已添加 {target_name} 的推送镜像")),
            Err(e) => emit_result(&state, false, format!("创建 {target_name} 镜像失败：{e}")),
        }
        // 操作结束（无论成败）：复位后端执行中标志，否则下一次操作被静默拦截、前端永久锁死。
        lock(&state.holder).mirror_applying = false;
    });
}

/// 「移除」推送镜像：delete（按镜像 ref）→ 刷新列表。
pub fn spawn_remove_mirror(
    state: SharedState,
    mirror_ref: String,
    source_owner: String,
    source_repo: String,
) {
    let entry = {
        let mut holder = lock(&state.holder);
        if holder.mirror_applying {
            // 不静默丢弃：返回错误让前端复位执行中状态（否则前端锁死）。
            emit_result(&state, false, "已有镜像操作执行中，请稍候");
            return;
        }
        holder.mirror_applying = true;
        let ctx: Result<PlatformEntry, String> = (|| {
            let pid = holder
                .selected_platform_id
                .clone()
                .ok_or("请先在左侧选择源平台")?;
            let entry = holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == pid)
                .cloned()
                .ok_or("源平台不存在")?;
            mirror_write_precondition(&entry)?;
            Ok(entry)
        })();
        match ctx {
            Ok(v) => v,
            Err(msg) => {
                lock(&state.holder).mirror_applying = false;
                emit_result(&state, false, msg);
                return;
            }
        }
    };
    tokio::spawn(async move {
        // 增删与列表拉取分离：删除失败时仍尝试拉取真实列表——
        // 推送列表以拉取结果为准（失败不清空既有展示）；拉取也失败则不推送
        // mirrors-loaded，前端保持原列表与「移除」按钮状态不变。
        let removed = async {
            let provider = providers::for_entry(&entry)?;
            rate_limited!(&state, || provider.delete_push_mirror(
                &source_owner,
                &source_repo,
                mirror_ref.as_str()
            ))
            .await
        }
        .await;
        let mirrors = async {
            let provider = providers::for_entry(&entry)?;
            rate_limited!(&state, || provider
                .list_push_mirrors(&source_owner, &source_repo))
            .await
        }
        .await;
        if let Ok(mirrors) = mirrors {
            emit_mirrors_loaded(
                &state,
                entry.id.clone(),
                source_owner.clone(),
                source_repo.clone(),
                mirrors,
                MirrorRefreshSource::Action,
            )
            .await;
        }
        match removed {
            Ok(()) => emit_result(&state, true, "已移除该目标平台的推送镜像"),
            Err(e) => emit_result(&state, false, format!("删除镜像失败：{e}")),
        }
        // 操作结束（无论成败）：复位后端执行中标志，否则下一次操作被静默拦截、前端永久锁死。
        lock(&state.holder).mirror_applying = false;
    });
}

/// 检测目标平台仓库是否存在（镜像区「创建」第一步）：
/// 不存在时前端打开可见性确认窗，已存在时仅提示且不创建。
pub fn spawn_check_target_repo(
    state: SharedState,
    target_platform_id: String,
    path: String,
    description: String,
) {
    tokio::spawn(async move {
        let target = {
            let holder = lock(&state.holder);
            match holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == target_platform_id)
                .cloned()
            {
                Some(t) => t,
                None => {
                    emit_result(&state, false, "目标平台不存在");
                    return;
                }
            }
        };
        let path = logic::normalize_codeup_target_path(&target, &path, &target.username);
        let (owner, repo_name) = logic::split_repo_path(&path, &target.username);
        match providers::for_entry(&target) {
            Ok(provider) => {
                match rate_limited!(&state, || provider.repo_exists(&owner, &repo_name)).await {
                    Ok(exists) => {
                        state.hub.emit(
                            EV_TARGET_REPO_CHECKED,
                            &crate::events::TargetRepoCheckedEvent {
                                target_platform_id: target.id.clone(),
                                path,
                                exists,
                                description,
                            },
                        );
                    }
                    Err(e) => emit_result(
                        &state,
                        false,
                        format!("检测仓库 {owner}/{repo_name} 是否存在失败：{e}"),
                    ),
                }
            }
            Err(e) => emit_result(&state, false, e.to_string()),
        }
    });
}

/// 在目标平台创建仓库（确认窗「创建」；owner/repo 从目标路径拆分）。
/// 建仓载荷必须携带源仓库描述；仅建仓，不设置推送镜像。
pub fn spawn_create_target_repo(
    state: SharedState,
    target_platform_id: String,
    path: String,
    private: bool,
    description: String,
) {
    tokio::spawn(async move {
        let target = {
            let holder = lock(&state.holder);
            match holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == target_platform_id)
                .cloned()
            {
                Some(t) => t,
                None => {
                    emit_result(&state, false, "目标平台不存在");
                    return;
                }
            }
        };
        let path = logic::normalize_codeup_target_path(&target, &path, &target.username);
        let (owner, repo_name) = logic::split_repo_path(&path, &target.username);
        match providers::for_entry(&target) {
            Ok(provider) => {
                match rate_limited!(&state, || provider.create_repo(
                    &owner,
                    &repo_name,
                    private,
                    &description
                ))
                .await
                {
                    Ok(()) => emit_result(
                        &state,
                        true,
                        format!("已在 {} 创建仓库 {owner}/{repo_name}", target.name),
                    ),
                    Err(e) => emit_result(
                        &state,
                        false,
                        format!("在 {} 创建仓库失败：{e}", target.name),
                    ),
                }
            }
            Err(e) => emit_result(&state, false, e.to_string()),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PlatformType;

    fn entry(pt: PlatformType, web_token: &str, username: &str) -> PlatformEntry {
        let mut e = PlatformEntry::new("t", username, "https://api.example.com", "", "tk", pt);
        e.web_token = web_token.to_string();
        e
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
}
