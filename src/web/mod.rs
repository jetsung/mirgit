//! Web 服务层：axum 路由装配、会话认证中间件、SSE 事件流与前端静态资源托管。
//!
//! 架构（对齐 design.md D1–D3）：
//! - REST handler 薄壳承接原 `commands.rs` 命令语义（`Result<T, String>` → HTTP）；
//! - 后台任务经 `tokio::spawn` 执行，事件经 `broadcast` 通道推送，SSE 端点消费；
//! - 共享状态 `SharedState` 持有原 `AppStateHolder` + 数据库池 + 事件通道；
//! - 管理路由统一经 `require_auth` 校验会话，未认证返回 401。

pub mod auth;

use std::sync::{Arc, Mutex};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde_json::json;
use tokio::sync::broadcast;

use crate::commands::AppStateHolder;
use crate::db::DbPool;
use crate::events;
use crate::models::{PlatformType, RepoSummary};

/// 嵌入的前端构建产物（`just frontend-build` / `pnpm -C frontend build` 生成）。
#[derive(RustEmbed)]
#[folder = "frontend/dist"]
struct Assets;

/// 内嵌品牌图标资产（favicon 与站点品牌同源 artwork）。
#[derive(RustEmbed)]
#[folder = "assets/icons"]
struct BrandIcons;

/// SSE 事件通道：后端任务推送、SSE 端点消费。
#[derive(Clone)]
pub struct EventHub {
    tx: broadcast::Sender<String>,
}

impl EventHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx }
    }

    /// 推送一条事件（事件名 + 序列化载荷）。无订阅者时静默丢弃。
    pub fn emit(&self, name: &str, payload: &impl serde::Serialize) {
        let body = match serde_json::to_string(payload) {
            Ok(body) => body,
            Err(e) => {
                tracing::warn!("事件 {name} 序列化失败：{e}");
                return;
            }
        };
        let _ = self.tx.send(format!("{name}|{body}"));
    }
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

/// 共享应用状态：内存快照 + 数据库池 + 仓库缓存后端 + 事件通道。
#[derive(Clone)]
pub struct SharedState {
    pub holder: Arc<Mutex<AppStateHolder>>,
    pub db: DbPool,
    pub cache: crate::repo_cache::RepoCache,
    pub hub: EventHub,
}

/// 中间件：校验会话已登录；未认证返回 401（不泄露任何业务信息）。
async fn require_auth(State(_state): State<SharedState>, req: Request, next: Next) -> Response {
    let session = req.extensions().get::<tower_sessions::Session>().cloned();
    let authed = match session {
        Some(s) => s
            .get::<bool>(auth::SESSION_AUTH_KEY)
            .await
            .unwrap_or(None)
            .unwrap_or(false),
        None => false,
    };
    if !authed {
        // 登录/设置口令页面放行（SPA 入口），其余一律 401 由前端跳转登录页。
        let path = req.uri().path();
        if is_public_page(path) {
            return next.run(req).await;
        }
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "message": "未登录或会话已过期"})),
        )
            .into_response();
    }
    next.run(req).await
}

/// 业务错误 → HTTP 响应（400 + 中文文案；对齐原 `Result<T, String>` 语义）。
pub fn biz_error(message: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"ok": false, "message": message.into()})),
    )
        .into_response()
}

/// Json 提取失败 → 400。
fn json_error(err: JsonRejection) -> Response {
    biz_error(format!("请求体解析失败：{err}"))
}

// ===== 配置 / 平台 / 设置 handlers（复用 commands 纯函数） =====

/// GET /api/config：配置快照（平台令牌脱敏）。
async fn get_config(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(commands_view::config_view(&holder)).into_response()
}

/// POST /api/platforms：保存平台（新增或编辑）。
async fn save_platform(
    State(state): State<SharedState>,
    result: Result<Json<crate::commands::PlatformDraft>, JsonRejection>,
) -> Response {
    let Json(draft) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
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
            return biz_error(format!("平台名称「{}」已存在", draft.name.trim()));
        }
        let entry = match crate::commands::build_platform(existing.as_ref(), &draft) {
            Ok(e) => e,
            Err(msg) => return biz_error(msg),
        };
        if existing.is_some() {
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
        } else {
            holder.config.platforms.push(entry.clone());
        }
        (entry, holder.config.platforms.clone())
    };
    if let Err(e) = crate::db::platforms::save_all(&state.db, &all_platforms).await {
        return biz_error(format!("保存平台失败：{e:#}"));
    }
    Json(commands_view::platform_view(&entry)).into_response()
}

/// DELETE /api/platforms/:id：删除平台并清理关联。
async fn delete_platform(
    State(state): State<SharedState>,
    axum::extract::Path(platform_id): axum::extract::Path<String>,
) -> Response {
    let remaining = {
        let mut holder = lock(&state.holder);
        if !holder.config.remove_platform(&platform_id) {
            return biz_error("平台不存在或已删除");
        }
        holder.config.platforms.clone()
    };
    let _ = state.cache.delete(&platform_id).await;
    if let Err(e) = crate::db::platforms::save_all(&state.db, &remaining).await {
        return biz_error(format!("保存配置失败：{e:#}"));
    }
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// POST /api/platforms/reorder：平台列表拖拽排序。
async fn reorder_platforms(
    State(state): State<SharedState>,
    result: Result<Json<Vec<String>>, JsonRejection>,
) -> Response {
    let Json(ordered_ids) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let ordered = {
        let mut holder = lock(&state.holder);
        if let Err(msg) =
            crate::commands::reorder_platforms_in_place(&mut holder.config.platforms, &ordered_ids)
        {
            return biz_error(msg);
        }
        holder.config.platforms.clone()
    };
    if let Err(e) = crate::db::platforms::save_all(&state.db, &ordered).await {
        return biz_error(format!("保存排序失败：{e:#}"));
    }
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// GET /api/version：后端版本号（与前端展示对齐）。
async fn version() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "version": env!("CARGO_PKG_VERSION") }))
}

/// GET /api/official-urls/:platform_type：平台地址预设（`fixed=true` 固定只读，
/// `false` 为可编辑默认值）。
async fn official_urls(
    axum::extract::Path(platform_type): axum::extract::Path<String>,
) -> Response {
    let Ok(pt) = serde_json::from_value::<PlatformType>(json!(platform_type)) else {
        return biz_error(format!("未知平台类型：{platform_type}"));
    };
    let preset = crate::logic::platform_url_preset(pt);
    Json(json!({
        "api": preset.api,
        "web": preset.web,
        "fixed": preset.fixed,
    }))
    .into_response()
}

/// GET /api/settings：全局设置。
async fn get_settings(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(json!({"request_timeout_secs": holder.config.request_timeout_secs})).into_response()
}

/// PUT /api/settings：保存全局设置（超时立即生效）。
async fn set_settings(
    State(state): State<SharedState>,
    result: Result<Json<SettingsPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    if let Some(err) = crate::models::request_timeout_secs_error(payload.request_timeout_secs) {
        return biz_error(err);
    }
    {
        let mut holder = lock(&state.holder);
        holder.config.request_timeout_secs = payload.request_timeout_secs;
    }
    crate::providers::set_request_timeout_secs(payload.request_timeout_secs);
    if let Err(e) = crate::db::settings::set(
        &state.db,
        "request_timeout_secs",
        &payload.request_timeout_secs.to_string(),
    )
    .await
    {
        return biz_error(format!("保存设置失败：{e:#}"));
    }
    tracing::info!(timeout = payload.request_timeout_secs, "全局请求超时已更新");
    Json(json!({"request_timeout_secs": payload.request_timeout_secs})).into_response()
}

#[derive(serde::Deserialize)]
struct SettingsPayload {
    request_timeout_secs: u64,
}

// ===== 仓库 / 镜像任务触发 handlers（薄壳，结果经 SSE 回推） =====

/// POST /api/select-platform：选中源平台。
async fn select_platform(
    State(state): State<SharedState>,
    result: Result<Json<PlatformIdPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let mut holder = lock(&state.holder);
    if !holder
        .config
        .platforms
        .iter()
        .any(|p| p.id == payload.platform_id)
    {
        return biz_error("平台不存在");
    }
    holder.selected_platform_id = Some(payload.platform_id);
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct PlatformIdPayload {
    platform_id: String,
}

/// GET /api/selected-platform：当前选中源平台 id。
async fn get_selected_platform(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(holder.selected_platform_id.clone()).into_response()
}

/// GET /api/repos：当前选中平台的仓库缓存。
async fn get_repos(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    let pid = holder.selected_platform_id.clone().unwrap_or_default();
    let repos: Vec<RepoSummary> = holder.repos_cache.get(&pid).cloned().unwrap_or_default();
    Json(events::sanitize_repos(&repos)).into_response()
}

/// POST /api/refresh-repos：派发后台刷新任务。
async fn refresh_repos(
    State(state): State<SharedState>,
    result: Result<Json<PlatformIdPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_refresh_repos(state.clone(), payload.platform_id);
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// POST /api/fetch-repo-details：派发详情拉取任务。
async fn fetch_repo_details(
    State(state): State<SharedState>,
    result: Result<Json<OwnerNamePayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_fetch_details(state.clone(), payload.owner, payload.name);
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct OwnerNamePayload {
    owner: String,
    name: String,
}

/// POST /api/update-repo：派发元数据更新任务。
async fn update_repo(
    State(state): State<SharedState>,
    result: Result<Json<UpdateRepoPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_update_repo(state.clone(), payload.owner, payload.name, payload.update);
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct UpdateRepoPayload {
    owner: String,
    name: String,
    update: crate::models::RepoMetadataUpdate,
}

/// POST /api/delete-repo：派发删除任务（互斥）。
async fn delete_repo(
    State(state): State<SharedState>,
    result: Result<Json<OwnerNamePayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    {
        let mut holder = lock(&state.holder);
        if holder.repo_deleting {
            return biz_error("仓库删除进行中");
        }
        holder.repo_deleting = true;
    }
    crate::tasks::spawn_delete_repo(state.clone(), payload.owner, payload.name);
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// GET /api/repo-deleting：删除互斥状态。
async fn repo_deleting(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(holder.repo_deleting).into_response()
}

/// POST /api/list-mirrors：派发镜像列表任务。
async fn list_mirrors(
    State(state): State<SharedState>,
    result: Result<Json<OwnerRepoPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_list_mirrors(
        state.clone(),
        payload.owner,
        payload.repo_path,
        events::MirrorRefreshSource::List,
    );
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct OwnerRepoPayload {
    owner: String,
    repo_path: String,
}

/// POST /api/add-mirror：派发添加镜像任务。
async fn add_mirror(
    State(state): State<SharedState>,
    result: Result<Json<AddMirrorPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_add_mirror(
        state.clone(),
        payload.target_platform_id,
        payload.path,
        payload.source_owner,
        payload.source_repo,
    );
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct AddMirrorPayload {
    target_platform_id: String,
    path: String,
    source_owner: String,
    source_repo: String,
}

/// POST /api/remove-mirror：派发移除镜像任务。
async fn remove_mirror(
    State(state): State<SharedState>,
    result: Result<Json<RemoveMirrorPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_remove_mirror(
        state.clone(),
        payload.mirror_ref,
        payload.source_owner,
        payload.source_repo,
    );
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct RemoveMirrorPayload {
    mirror_ref: String,
    source_owner: String,
    source_repo: String,
}

/// GET /api/mirror-applying：镜像执行中状态。
async fn mirror_applying(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(holder.mirror_applying).into_response()
}

/// POST /api/check-target-repo：派发目标仓库检测任务。
async fn check_target_repo(
    State(state): State<SharedState>,
    result: Result<Json<CheckTargetPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_check_target_repo(
        state.clone(),
        payload.target_platform_id,
        payload.path,
        payload.description,
    );
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct CheckTargetPayload {
    target_platform_id: String,
    path: String,
    description: String,
}

/// POST /api/create-target-repo：派发目标仓库创建任务。
async fn create_target_repo(
    State(state): State<SharedState>,
    result: Result<Json<CreateTargetPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    crate::tasks::spawn_create_target_repo(
        state.clone(),
        payload.target_platform_id,
        payload.path,
        payload.private,
        payload.description,
    );
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(serde::Deserialize)]
struct CreateTargetPayload {
    target_platform_id: String,
    path: String,
    private: bool,
    description: String,
}

/// POST /api/open-in-browser：返回目标 URL（服务端不再执行 xdg-open，
/// 浏览器端经 window.open 打开；服务端无桌面会话）。
async fn open_in_browser(result: Result<Json<OpenInBrowserPayload>, JsonRejection>) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    if payload.url.trim().is_empty() {
        return biz_error("无法打开浏览器：URL 为空");
    }
    Json(json!({"url": payload.url})).into_response()
}

#[derive(serde::Deserialize)]
struct OpenInBrowserPayload {
    url: String,
}

/// GET /api/events：SSE 事件流（已认证）。
async fn sse_events(
    State(state): State<SharedState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let rx = state.hub.tx.subscribe();
    let stream = async_stream::stream! {
        let mut rx = rx;
        loop {
            match rx.recv().await {
                Ok(msg) => {
                    let Some((name, body)) = msg.split_once('|') else { continue };
                    yield Ok(Event::default().event(name).data(body));
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("SSE 消费滞后，丢弃 {n} 条事件");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

// ===== 静态资源（rust-embed） =====

/// 多页路由 → 产物内入口文件（Astro 默认目录格式：`login/index.html` 等）。
fn resolve_page(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("index.html"),
        "/login" => Some("login/index.html"),
        "/setup" => Some("setup/index.html"),
        "/app" => Some("app/index.html"),
        _ => None,
    }
}

/// 未登录也应可访问的页面路径（登录/设置口令/应用壳；/app 由前端脚本检查登录态后跳转）。
fn is_public_page(path: &str) -> bool {
    matches!(path, "/" | "/login" | "/setup" | "/app")
}

/// 服务嵌入静态资源；未命中路径回退 index.html（SPA）。
async fn static_assets(axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    serve_asset(&format!("/{path}"), &path).await
}

/// GET /：SPA 入口（`{*path}` 通配不匹配空路径，根路径单独接住）。
async fn root_page() -> Response {
    serve_asset("/", "").await
}

async fn serve_asset(lookup: &str, raw: &str) -> Response {
    let lookup = lookup.to_string();
    let path = raw.to_string();
    let file = Assets::get(&lookup)
        .or_else(|| Assets::get(&path))
        .or_else(|| resolve_page(&lookup).and_then(Assets::get))
        // 未知路径回退 index.html（入口页按登录态重定向到 /login /setup /app）。
        .or_else(|| Assets::get("index.html"));
    match file {
        Some(file) => {
            let mime = file.metadata.mimetype();
            (
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(lookup_mime(mime)),
                )],
                file.data,
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "资源不存在").into_response(),
    }
}

/// 常见 MIME 类型静态映射（mime-guess 特性缺失时的兜底）。
fn lookup_mime(mime: &str) -> &'static str {
    match mime {
        "text/html" => "text/html; charset=utf-8",
        "application/javascript" | "text/javascript" => "application/javascript; charset=utf-8",
        "text/css" => "text/css; charset=utf-8",
        "image/png" => "image/png",
        "image/svg+xml" => "image/svg+xml",
        "application/json" => "application/json; charset=utf-8",
        "application/manifest+json" => "application/manifest+json; charset=utf-8",
        "image/x-icon" | "image/vnd.microsoft.icon" => "image/x-icon",
        other => match other {
            "" => "application/octet-stream",
            _ => "application/octet-stream",
        },
    }
}

/// favicon：返回内嵌图标（与桌面版同一 branding 资产）。
async fn favicon() -> Response {
    let icon = Assets::get("favicon.ico")
        .map(|f| (f.data, "image/x-icon"))
        .or_else(|| Assets::get("favicon.png").map(|f| (f.data, "image/png")))
        .or_else(|| BrandIcons::get("mirgit.svg").map(|f| (f.data, "image/svg+xml")));
    match icon {
        Some((data, ctype)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, HeaderValue::from_static(ctype))],
            data,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "无图标").into_response(),
    }
}

/// 锁定共享状态；poisoned 锁也照常取回内容。
pub fn lock(state: &Mutex<AppStateHolder>) -> std::sync::MutexGuard<'_, AppStateHolder> {
    use std::sync::PoisonError;
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// commands 层的视图复用（脱敏）。
mod commands_view {
    use super::*;
    use crate::commands::{ConfigView, PlatformView};

    pub fn platform_view(entry: &crate::models::PlatformEntry) -> PlatformView {
        PlatformView::from(entry)
    }

    pub fn config_view(holder: &AppStateHolder) -> ConfigView {
        ConfigView::from(&holder.config)
    }
}

/// 组装全部路由（含认证中间件分层）。
pub fn router(state: SharedState) -> Router {
    let session_layer =
        tower_sessions::SessionManagerLayer::new(tower_sessions::MemoryStore::default())
            .with_expiry(tower_sessions::Expiry::OnInactivity(
                tower_sessions::cookie::time::Duration::hours(24),
            ));

    let protected = Router::new()
        .route("/api/config", get(get_config))
        .route("/api/platforms", post(save_platform))
        .route("/api/platforms/reorder", post(reorder_platforms))
        .route(
            "/api/platforms/{platform_id}",
            axum::routing::delete(delete_platform),
        )
        .route("/api/settings", get(get_settings).put(set_settings))
        .route("/api/select-platform", post(select_platform))
        .route("/api/selected-platform", get(get_selected_platform))
        .route("/api/repos", get(get_repos))
        .route("/api/refresh-repos", post(refresh_repos))
        .route("/api/fetch-repo-details", post(fetch_repo_details))
        .route("/api/update-repo", post(update_repo))
        .route("/api/delete-repo", post(delete_repo))
        .route("/api/repo-deleting", get(repo_deleting))
        .route("/api/list-mirrors", post(list_mirrors))
        .route("/api/add-mirror", post(add_mirror))
        .route("/api/remove-mirror", post(remove_mirror))
        .route("/api/mirror-applying", get(mirror_applying))
        .route("/api/check-target-repo", post(check_target_repo))
        .route("/api/create-target-repo", post(create_target_repo))
        .route("/api/open-in-browser", post(open_in_browser))
        .route("/api/events", get(sse_events))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let public = Router::new()
        .route("/api/auth/status", get(auth::status))
        .route("/api/auth/setup", post(auth::setup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/official-urls/{platform_type}", get(official_urls))
        .route("/api/version", get(version))
        .route("/favicon.ico", get(favicon))
        .route("/", get(root_page))
        .route("/{*path}", get(static_assets));

    public
        .merge(protected)
        .layer(session_layer)
        .with_state(state)
}
