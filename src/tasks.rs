//! Tauri 异步任务：仓库刷新/详情/更新/删除、镜像列表/增删、目标检测与建仓。
//!
//! 约定（与 AGENTS.md 一致）：
//! - 所有网络操作跑在 `tauri::async_runtime::spawn`，结果经事件推送到前端，不阻塞 UI；
//! - provider 调用一律包在 `rate_limited!`（转调 `providers::retry_on_rate_limit`），
//!   等待提示经 `progress` 事件回推；
//! - 共享状态锁只在读写快照的短临界区内持有，任务体内不跨 `await` 持锁；
//! - 共享状态锁只在读写快照的短临界区内持有；令牌只留在后端，镜像 URL 组装在此完成。

use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter};

use crate::cache;
use crate::commands::AppStateHolder;
use crate::config;
use crate::events::{
    sanitize_mirrors, sanitize_repos, MirrorsLoadedEvent, MirrorRefreshSource, OperationResultEvent,
    ProgressEvent, EV_MIRRORS_LOADED, EV_OPERATION_RESULT, EV_PROGRESS, EV_REPO_DELETED,
    EV_REPO_DETAILS_LOADED, EV_REPO_UPDATED, EV_REPOS_LOADED, EV_TARGET_REPO_CHECKED,
};
use crate::logic;
use crate::models::{AppConfig, PlatformEntry, PushMirrorInfo, RepoMetadataUpdate};
use crate::providers;

/// 限流退避：命中 429/限流文案时 3s→20s 指数退避，等待提示经 `progress` 事件回推 UI。
macro_rules! rate_limited {
    ($app:expr, $op:expr) => {
        providers::retry_on_rate_limit($op, |wait| {
            let _ = $app.emit(
                EV_PROGRESS,
                ProgressEvent {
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
fn emit_result(app: &AppHandle, ok: bool, message: impl Into<String>) {
    let _ = app.emit(
        EV_OPERATION_RESULT,
        OperationResultEvent {
            ok,
            message: message.into(),
        },
    );
}

/// 选中源平台条目 + 代理列表快照（短临界区）。
fn source_context(
    state: &Mutex<AppStateHolder>,
) -> Result<(PlatformEntry, Vec<crate::models::ProxyEntry>), String> {
    let holder = lock(state);
    let pid = holder.selected_platform_id.clone().ok_or("请先在左侧选择源平台")?;
    let entry = holder
        .config
        .platforms
        .iter()
        .find(|p| p.id == pid)
        .cloned()
        .ok_or("源平台不存在，请刷新配置")?;
    Ok((entry, holder.config.proxies.clone()))
}

/// 源平台的代理 URL（镜像写入上下文用）。
fn proxy_url_for(holder: &AppStateHolder, entry: &PlatformEntry) -> Option<String> {
    entry
        .proxy_id
        .as_deref()
        .and_then(|id| holder.config.proxies.iter().find(|p| p.id == id).map(|p| p.url.clone()))
}

/// 目标平台的专用代理列表（检测/建仓走目标平台的绑定代理，而非源平台代理）。
fn target_proxies(holder: &AppStateHolder, target: &PlatformEntry) -> Vec<crate::models::ProxyEntry> {
    target
        .proxy_id
        .as_deref()
        .and_then(|id| holder.config.proxies.iter().find(|p| p.id == id).cloned())
        .map(|p| vec![p])
        .unwrap_or_default()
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
fn persist_repos_cache(holder: &AppStateHolder, platform_id: &str) -> Result<(), anyhow::Error> {
    let name = holder
        .config
        .platforms
        .iter()
        .find(|p| p.id == platform_id)
        .map(|p| p.name.clone())
        .ok_or_else(|| anyhow::anyhow!("平台不存在：{platform_id}"))?;
    let repos = holder
        .repos_cache
        .get(platform_id)
        .cloned()
        .unwrap_or_default();
    cache::save_platform_repos(platform_id, &name, &repos)
}

/// 拉取仓库列表：完成后更新内存缓存、落盘并推送 `repos-loaded`。
pub fn spawn_refresh_repos(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    platform_id: String,
) {
    tauri::async_runtime::spawn(async move {
        let (entry, proxies) = match source_context(&state) {
            Ok((entry, proxies)) if entry.id == platform_id => (entry, proxies),
            Ok(_) => return, // 选中平台已切换，过期请求直接丢弃
            Err(msg) => {
                emit_result(&app, false, msg);
                return;
            }
        };
        let result = match providers::for_entry(&entry, &proxies) {
            Ok(provider) => rate_limited!(&app, || provider.fetch_repos()).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(repos) => {
                {
                    let mut holder = lock(&state);
                    holder.repos_cache.insert(entry.id.clone(), repos.clone());
                    if let Err(e) = persist_repos_cache(&holder, &entry.id) {
                        tracing::warn!("写入仓库缓存失败：{e:#}");
                    }
                }
                let _ = app.emit(
                    EV_REPOS_LOADED,
                    crate::events::ReposLoadedEvent {
                        platform_id: entry.id.clone(),
                        repos: sanitize_repos(&repos),
                    },
                );
            }
            Err(e) => emit_result(&app, false, format!("拉取仓库失败：{e}")),
        }
    });
}

/// 拉取单仓库详情，推送 `repo-details-loaded`。
pub fn spawn_fetch_details(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    owner: String,
    name: String,
) {
    tauri::async_runtime::spawn(async move {
        let (entry, proxies) = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                emit_result(&app, false, msg);
                return;
            }
        };
        let result = match providers::for_entry(&entry, &proxies) {
            Ok(provider) => rate_limited!(&app, || provider.get_repo_details(&owner, &name)).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(details) => {
                let _ = app.emit(
                    EV_REPO_DETAILS_LOADED,
                    crate::events::RepoDetailsLoadedEvent {
                        platform_id: entry.id.clone(),
                        details,
                    },
                );
            }
            Err(e) => emit_result(&app, false, format!("获取仓库详情失败：{e}")),
        }
    });
}

/// 仓库信息「保存」：推送元数据到上游，成功后拉取最新详情同步列表行并落盘。
pub fn spawn_update_repo(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    owner: String,
    name: String,
    update: RepoMetadataUpdate,
) {
    tauri::async_runtime::spawn(async move {
        let (entry, proxies) = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                emit_result(&app, false, msg);
                return;
            }
        };
        let result = async {
            let provider = providers::for_entry(&entry, &proxies)?;
            rate_limited!(&app, || provider
                .update_repo_metadata(&owner, &name, update.clone()))
            .await?;
            rate_limited!(&app, || provider.get_repo_details(&owner, &name)).await
        }
        .await;
        match result {
            Ok(details) => {
                {
                    let mut holder = lock(&state);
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
                    if let Err(e) = persist_repos_cache(&holder, &entry.id) {
                        tracing::warn!("写入仓库缓存失败：{e:#}");
                    }
                }
                let _ = app.emit(
                    EV_REPO_UPDATED,
                    crate::events::RepoUpdatedEvent {
                        platform_id: entry.id.clone(),
                        details: details.clone(),
                    },
                );
                emit_result(
                    &app,
                    true,
                    format!("仓库 {}/{}/ 已更新到平台并同步", details.owner, details.name)
                        .trim_end_matches('/')
                        .to_string(),
                );
            }
            Err(e) => emit_result(
                &app,
                false,
                format!("更新仓库 {owner}/{name} 失败：{e}"),
            ),
        }
    });
}

/// 删除远端仓库：成功后内存删行 → 缓存 + 配置一并落盘；任一写盘失败回滚内存并提示。
pub fn spawn_delete_repo(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    owner: String,
    name: String,
) {
    tauri::async_runtime::spawn(async move {
        let (entry, proxies) = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                lock(&state).repo_deleting = false;
                emit_result(&app, false, msg);
                return;
            }
        };
        let result = match providers::for_entry(&entry, &proxies) {
            Ok(provider) => rate_limited!(&app, || provider.delete_repo(&owner, &name)).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => {
                let platform_id = entry.id.clone();
                // 内存里先删，并留下回滚用的旧值：远端已销毁，本地缓存/映射必须与磁盘一致。
                let (prev_repos, prev_mapping, mapping_key, new_repos, new_config) = {
                    let mut holder = lock(&state);
                    let prev_repos = holder.repos_cache.get(&platform_id).cloned();
                    let mut new_repos = prev_repos.clone();
                    if let Some(repos) = new_repos.as_mut() {
                        repos.retain(|r| !(r.owner == owner && r.name == name));
                    }
                    if let Some(repos) = &new_repos {
                        holder.repos_cache.insert(platform_id.clone(), repos.clone());
                    }
                    let key = AppConfig::mapping_key(&platform_id, &owner, &name);
                    let prev_mapping = holder.config.repo_mappings.remove(&key);
                    let config_snapshot = holder.config.clone();
                    (prev_repos, prev_mapping, key, new_repos, config_snapshot)
                };
                let cache_result = {
                    let holder = lock(&state);
                    match holder
                        .config
                        .platforms
                        .iter()
                        .find(|p| p.id == platform_id)
                        .map(|p| p.name.clone())
                    {
                        Some(pname) => new_repos
                            .as_ref()
                            .map(|repos| cache::save_platform_repos(&platform_id, &pname, repos))
                            .transpose()
                            .err(),
                        None => None,
                    }
                };
                let config_result = config::save_config(&new_config).err();
                if cache_result.is_some() || config_result.is_some() {
                    // 回滚内存改动并如实报出失败（远端确实已删除）。
                    {
                        let mut holder = lock(&state);
                        if let Some(repos) = prev_repos {
                            holder.repos_cache.insert(platform_id.clone(), repos);
                        }
                        if let Some(mapping) = prev_mapping {
                            holder.config.repo_mappings.insert(mapping_key, mapping);
                        }
                        holder.repo_deleting = false;
                    }
                    let detail = [cache_result, config_result]
                        .into_iter()
                        .flatten()
                        .map(|e| e.to_string())
                        .collect::<Vec<_>>()
                        .join("；");
                    emit_result(
                        &app,
                        false,
                        format!("仓库 {owner}/{name} 已删除，但本地列表/映射写入失败：{detail}"),
                    );
                    return;
                }
                lock(&state).repo_deleting = false;
                let _ = app.emit(
                    EV_REPO_DELETED,
                    crate::events::RepoDeletedEvent {
                        platform_id,
                        owner: owner.clone(),
                        name: name.clone(),
                    },
                );
                emit_result(&app, true, format!("已删除仓库 {owner}/{name}"));
            }
            Err(e) => {
                lock(&state).repo_deleting = false;
                emit_result(&app, false, format!("删除仓库 {owner}/{name} 失败：{e}"));
            }
        }
    });
}

/// 拉取推送镜像列表（打开弹窗 / 增删后的收尾刷新共用）。
pub fn spawn_list_mirrors(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    owner: String,
    repo_path: String,
    source: MirrorRefreshSource,
) {
    tauri::async_runtime::spawn(async move {
        let (entry, proxies) = match source_context(&state) {
            Ok(ctx) => ctx,
            Err(msg) => {
                emit_result(&app, false, msg);
                return;
            }
        };
        if !providers::supports_push_mirrors(entry.platform_type) {
            return;
        }
        let mirrors = match providers::for_entry(&entry, &proxies) {
            Ok(provider) => {
                rate_limited!(&app, || provider.list_push_mirrors(&owner, &repo_path))
                    .await
                    .unwrap_or_default()
            }
            Err(_) => Vec::new(),
        };
        emit_mirrors_loaded(&app, &state, entry.id, owner, repo_path, mirrors, source);
    });
}

/// 组装并推送 `mirrors-loaded`，同时把镜像快照回写到缓存该仓库的行并落盘。
fn emit_mirrors_loaded(
    app: &AppHandle,
    state: &Arc<Mutex<AppStateHolder>>,
    platform_id: String,
    owner: String,
    repo_path: String,
    mirrors: Vec<PushMirrorInfo>,
    source: MirrorRefreshSource,
) {
    {
        let mut holder = lock(state);
        if let Some(repos) = holder.repos_cache.get_mut(&platform_id)
            && let Some(row) = repos.iter_mut().find(|r| {
                r.owner == owner && (r.path == repo_path || r.name == repo_path)
            })
        {
            row.push_mirrors = mirrors.clone();
        }
        if let Err(e) = persist_repos_cache(&holder, &platform_id) {
            tracing::warn!("写入仓库缓存失败：{e:#}");
        }
    }
    let _ = app.emit(
        EV_MIRRORS_LOADED,
        MirrorsLoadedEvent {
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
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    target_platform_id: String,
    path: String,
    source_owner: String,
    source_repo: String,
) {
    // 前置校验都在发请求前完成（短临界区），执行中标志在派发前置位。
    let prepared = {
        let mut holder = lock(&state);
        let prepare: Result<(PlatformEntry, PlatformEntry, String, bool, Vec<crate::models::ProxyEntry>), String> = (|| {
            let (entry, _proxy_url) = {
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
                (entry.clone(), proxy_url_for(&holder, &entry))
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
                        repos
                            .iter()
                            .find(|r| r.owner == source_owner && (r.path == source_repo || r.name == source_repo))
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
            let proxies = holder.config.proxies.clone();
            Ok((entry, target, mirror_url, force, proxies))
        })();
        let (entry, target, mirror_url, force, proxies) = match prepare {
            Ok(v) => v,
            Err(msg) => {
                emit_result(&app, false, msg);
                return;
            }
        };
        if holder.mirror_applying {
            // 不静默丢弃：返回错误让前端复位执行中状态（否则前端锁死）。
            emit_result(&app, false, "已有镜像操作执行中，请稍候");
            return;
        }
        holder.mirror_applying = true;
        (entry, target, mirror_url, force, proxies)
    };
    let (entry, target, mirror_url, force, proxies) = prepared;
    let target_name = target.name.clone();
    tauri::async_runtime::spawn(async move {
        // 增删与列表拉取分离：增删失败时仍尝试拉取真实列表——
        // 推送列表以拉取结果为准（失败不清空既有展示）；拉取也失败则不推送
        // mirrors-loaded，前端保持原列表与按钮状态不变。
        let added = async {
            let provider = providers::for_entry(&entry, &proxies)?;
            rate_limited!(&app, || provider
                .add_push_mirror(&source_owner, &source_repo, &mirror_url, force))
            .await
        }
        .await;
        let mirrors = async {
            let provider = providers::for_entry(&entry, &proxies)?;
            rate_limited!(&app, || provider.list_push_mirrors(&source_owner, &source_repo))
                .await
        }
        .await;
        if let Ok(mirrors) = mirrors {
            emit_mirrors_loaded(
                &app,
                &state,
                entry.id.clone(),
                source_owner.clone(),
                source_repo.clone(),
                mirrors,
                MirrorRefreshSource::Action,
            );
        }
        match added {
            Ok(()) => emit_result(&app, true, format!("已添加 {target_name} 的推送镜像")),
            Err(e) => emit_result(&app, false, format!("创建 {target_name} 镜像失败：{e}")),
        }
        // 操作结束（无论成败）：复位后端执行中标志，否则下一次操作被静默拦截、前端永久锁死。
        lock(&state).mirror_applying = false;
    });
}

/// 「移除」推送镜像：delete（按镜像 ref）→ 刷新列表。
pub fn spawn_remove_mirror(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    mirror_ref: String,
    source_owner: String,
    source_repo: String,
) {
    let (entry, proxies) = {
        let mut holder = lock(&state);
        if holder.mirror_applying {
            // 不静默丢弃：返回错误让前端复位执行中状态（否则前端锁死）。
            emit_result(&app, false, "已有镜像操作执行中，请稍候");
            return;
        }
        holder.mirror_applying = true;
        let ctx: Result<(PlatformEntry, Vec<crate::models::ProxyEntry>), String> = (|| {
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
            let proxies = holder.config.proxies.clone();
            Ok((entry, proxies))
        })();
        match ctx {
            Ok(v) => v,
            Err(msg) => {
                lock(&state).mirror_applying = false;
                emit_result(&app, false, msg);
                return;
            }
        }
    };
    tauri::async_runtime::spawn(async move {
        // 增删与列表拉取分离：删除失败时仍尝试拉取真实列表——
        // 推送列表以拉取结果为准（失败不清空既有展示）；拉取也失败则不推送
        // mirrors-loaded，前端保持原列表与「移除」按钮状态不变。
        let removed = async {
            let provider = providers::for_entry(&entry, &proxies)?;
            rate_limited!(&app, || provider
                .delete_push_mirror(&source_owner, &source_repo, mirror_ref.as_str()))
            .await
        }
        .await;
        let mirrors = async {
            let provider = providers::for_entry(&entry, &proxies)?;
            rate_limited!(&app, || provider.list_push_mirrors(&source_owner, &source_repo))
                .await
        }
        .await;
        if let Ok(mirrors) = mirrors {
            emit_mirrors_loaded(
                &app,
                &state,
                entry.id.clone(),
                source_owner.clone(),
                source_repo.clone(),
                mirrors,
                MirrorRefreshSource::Action,
            );
        }
        match removed {
            Ok(()) => emit_result(&app, true, "已移除该目标平台的推送镜像"),
            Err(e) => emit_result(&app, false, format!("删除镜像失败：{e}")),
        }
        // 操作结束（无论成败）：复位后端执行中标志，否则下一次操作被静默拦截、前端永久锁死。
        lock(&state).mirror_applying = false;
    });
}

/// 检测目标平台仓库是否存在（镜像区「创建」第一步）：
/// 不存在时前端打开可见性确认窗，已存在时仅提示且不创建。
pub fn spawn_check_target_repo(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    target_platform_id: String,
    path: String,
    description: String,
) {
    tauri::async_runtime::spawn(async move {
        let (target, proxies) = {
            let holder = lock(&state);
            let target = match holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == target_platform_id)
                .cloned()
            {
                Some(t) => t,
                None => {
                    emit_result(&app, false, "目标平台不存在");
                    return;
                }
            };
            (target.clone(), target_proxies(&holder, &target))
        };
        let path = logic::normalize_codeup_target_path(&target, &path, &target.username);
        let (owner, repo_name) = logic::split_repo_path(&path, &target.username);
        match providers::for_entry(&target, &proxies) {
            Ok(provider) => {
                match rate_limited!(&app, || provider.repo_exists(&owner, &repo_name)).await {
                    Ok(exists) => {
                        let _ = app.emit(
                            EV_TARGET_REPO_CHECKED,
                            crate::events::TargetRepoCheckedEvent {
                                target_platform_id: target.id.clone(),
                                path,
                                exists,
                                description,
                            },
                        );
                    }
                    Err(e) => emit_result(
                        &app,
                        false,
                        format!("检测仓库 {owner}/{repo_name} 是否存在失败：{e}"),
                    ),
                }
            }
            Err(e) => emit_result(&app, false, e.to_string()),
        }
    });
}

/// 在目标平台创建仓库（确认窗「创建」；owner/repo 从目标路径拆分）。
/// 建仓载荷必须携带源仓库描述；仅建仓，不设置推送镜像。
pub fn spawn_create_target_repo(
    app: AppHandle,
    state: Arc<Mutex<AppStateHolder>>,
    target_platform_id: String,
    path: String,
    private: bool,
    description: String,
) {
    tauri::async_runtime::spawn(async move {
        let (target, proxies) = {
            let holder = lock(&state);
            let target = match holder
                .config
                .platforms
                .iter()
                .find(|p| p.id == target_platform_id)
                .cloned()
            {
                Some(t) => t,
                None => {
                    emit_result(&app, false, "目标平台不存在");
                    return;
                }
            };
            (target.clone(), target_proxies(&holder, &target))
        };
        let path = logic::normalize_codeup_target_path(&target, &path, &target.username);
        let (owner, repo_name) = logic::split_repo_path(&path, &target.username);
        match providers::for_entry(&target, &proxies) {
            Ok(provider) => {
                match rate_limited!(&app, || provider.create_repo(
                    &owner, &repo_name, private, &description
                ))
                .await
                {
                    Ok(()) => emit_result(
                        &app,
                        true,
                        format!("已在 {} 创建仓库 {owner}/{repo_name}", target.name),
                    ),
                    Err(e) => emit_result(
                        &app,
                        false,
                        format!("在 {} 创建仓库失败：{e}", target.name),
                    ),
                }
            }
            Err(e) => emit_result(&app, false, e.to_string()),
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
