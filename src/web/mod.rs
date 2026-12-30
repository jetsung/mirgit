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

    /// 订阅事件流（SSE handler 与测试共用）。
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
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
    /// 环境变量 `MIRGIT_MCP_TOKEN` 提供的 MCP 令牌（来源展示与优先级解析）。
    pub mcp_token_env: Option<String>,
    /// 配置文件 `mcp_token` 提供的 MCP 令牌（来源展示与优先级解析）。
    pub mcp_token_file: Option<String>,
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

// ===== MCP 访问令牌管理 handlers（会话认证） =====

/// GET /api/mcp：MCP 启用状态、生效来源与脱敏令牌。
async fn get_mcp_settings(State(state): State<SharedState>) -> Response {
    let effective = crate::mcp::effective_token(&state).await;
    let (enabled, source, masked_token) = match &effective {
        Some(t) => (true, t.source.as_str(), crate::mcp::token::masked(&t.token)),
        None => (
            false,
            crate::mcp::token::TokenSource::None.as_str(),
            String::new(),
        ),
    };
    Json(json!({
        "enabled": enabled,
        "source": source,
        "masked_token": masked_token,
    }))
    .into_response()
}

/// POST /api/mcp/token：生成新的数据库 MCP 令牌（明文仅本次响应返回一次）。
async fn generate_mcp_token(State(state): State<SharedState>) -> Response {
    let token_value = crate::mcp::token::generate_token();
    if let Err(e) =
        crate::db::settings::set(&state.db, crate::mcp::token::SETTINGS_KEY, &token_value).await
    {
        return biz_error(format!("保存 MCP 令牌失败：{e:#}"));
    }
    let effective = crate::mcp::effective_token(&state).await;
    let source = effective
        .as_ref()
        .map(|t| t.source.as_str())
        .unwrap_or(crate::mcp::token::TokenSource::None.as_str());
    tracing::info!(source, "已生成新的 MCP 访问令牌");
    Json(json!({
        "token": token_value,
        "masked_token": crate::mcp::token::masked(&token_value),
        "source": source,
    }))
    .into_response()
}

/// DELETE /api/mcp/token：清除数据库中的 MCP 令牌（环境变量/配置文件来源不受影响）。
async fn delete_mcp_token(State(state): State<SharedState>) -> Response {
    if let Err(e) = crate::db::settings::delete(&state.db, crate::mcp::token::SETTINGS_KEY).await {
        return biz_error(format!("清除 MCP 令牌失败：{e:#}"));
    }
    tracing::info!("已清除数据库中的 MCP 访问令牌");
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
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
    if let Err(msg) = crate::tasks::try_begin_delete(&state) {
        return biz_error(msg);
    }
    crate::tasks::spawn_delete_repo(state.clone(), payload.owner, payload.name);
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// GET /api/repo-deleting：删除互斥状态。
async fn repo_deleting(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(holder.repo_deleting).into_response()
}

#[derive(serde::Deserialize)]
struct TransferRepoPayload {
    owner: String,
    name: String,
    new_owner: String,
}

/// POST /api/transfer-repo：派发仓库迁移任务（与删除互斥）。
async fn transfer_repo(
    State(state): State<SharedState>,
    result: Result<Json<TransferRepoPayload>, JsonRejection>,
) -> Response {
    let Json(payload) = match result {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    if let Err(msg) = crate::tasks::try_begin_transfer(&state) {
        return biz_error(msg);
    }
    crate::tasks::spawn_transfer_repo(
        state.clone(),
        payload.owner,
        payload.name,
        payload.new_owner,
    );
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// GET /api/repo-transferring：迁移互斥状态。
async fn repo_transferring(State(state): State<SharedState>) -> Response {
    let holder = lock(&state.holder);
    Json(holder.repo_transferring).into_response()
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
    let rx = state.hub.subscribe();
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
        .route("/api/mcp", get(get_mcp_settings))
        .route(
            "/api/mcp/token",
            post(generate_mcp_token).delete(delete_mcp_token),
        )
        .route("/api/select-platform", post(select_platform))
        .route("/api/selected-platform", get(get_selected_platform))
        .route("/api/repos", get(get_repos))
        .route("/api/refresh-repos", post(refresh_repos))
        .route("/api/fetch-repo-details", post(fetch_repo_details))
        .route("/api/update-repo", post(update_repo))
        .route("/api/delete-repo", post(delete_repo))
        .route("/api/repo-deleting", get(repo_deleting))
        .route("/api/transfer-repo", post(transfer_repo))
        .route("/api/repo-transferring", get(repo_transferring))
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
        .route(
            "/mcp",
            post(crate::mcp::post_mcp)
                .get(crate::mcp::get_mcp)
                .delete(crate::mcp::delete_mcp),
        )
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

/// 测试辅助：构造测试用 `SharedState` 与会话 Cookie（供 web / mcp 测试共用）。
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    /// 构造测试状态（临时 SQLite 数据库 + 内存事件通道，无平台与缓存）。
    pub async fn test_state(env_token: Option<&str>, file_token: Option<&str>) -> SharedState {
        let dir = std::env::temp_dir().join(format!("mirgit-web-{}", uuid::Uuid::new_v4()));
        let db = crate::db::init_pool(&dir, None)
            .await
            .expect("初始化测试库失败");
        let cache = crate::repo_cache::RepoCache::connect(&db, None)
            .await
            .expect("初始化缓存失败");
        SharedState {
            holder: Arc::new(Mutex::new(AppStateHolder {
                config: crate::models::AppConfig {
                    platforms: Vec::new(),
                    request_timeout_secs: crate::models::DEFAULT_REQUEST_TIMEOUT_SECS,
                },
                repos_cache: std::collections::HashMap::new(),
                selected_platform_id: None,
                repo_deleting: false,
                repo_transferring: false,
                mirror_applying: false,
            })),
            db,
            cache,
            hub: EventHub::new(),
            mcp_token_env: env_token.map(str::to_string),
            mcp_token_file: file_token.map(str::to_string),
        }
    }

    /// 发送请求并读取完整响应（状态码、响应头、UTF-8 文本）。
    pub async fn send(
        app: &Router,
        req: Request<Body>,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let resp = app.clone().oneshot(req).await.expect("请求应被处理");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    /// 构造 JSON 请求（可带会话 Cookie）。
    pub fn json_request(
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        body: Option<&str>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        builder
            .body(Body::from(body.unwrap_or("").to_string()))
            .unwrap()
    }

    /// 首次设置口令并登录，返回后续请求可用的 `Cookie` 头值。
    pub async fn login_cookie(app: &Router) -> String {
        let (status, _, _) = send(
            app,
            json_request(
                "POST",
                "/api/auth/setup",
                None,
                Some(r#"{"password":"secret-password"}"#),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "首次设置口令应成功");
        let (status, headers, _) = send(
            app,
            json_request(
                "POST",
                "/api/auth/login",
                None,
                Some(r#"{"password":"secret-password"}"#),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "登录应成功");
        headers
            .get(header::SET_COOKIE)
            .expect("登录响应应携带 Set-Cookie")
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::Value;

    fn mcp_ping_request(token: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
            .unwrap()
    }

    #[tokio::test]
    async fn mcp_token_lifecycle_and_endpoint_auth() {
        let app = router(test_state(None, None).await);
        let cookie = login_cookie(&app).await;

        // 未登录访问管理端点 → 401。
        let (status, _, _) = send(&app, json_request("GET", "/api/mcp", None, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // 初始：未启用。
        let (status, _, text) =
            send(&app, json_request("GET", "/api/mcp", Some(&cookie), None)).await;
        assert_eq!(status, StatusCode::OK);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["enabled"], false);
        assert_eq!(v["source"], "none");
        assert_eq!(v["masked_token"], "");

        // 生成令牌：明文仅在本次响应出现。
        let (status, _, text) = send(
            &app,
            json_request("POST", "/api/mcp/token", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let v: Value = serde_json::from_str(&text).unwrap();
        let token = v["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("mgt_"), "令牌应带 mgt_ 前缀");
        let masked = format!("****{}", &token[token.len() - 4..]);
        assert_eq!(v["masked_token"], masked);
        assert_eq!(v["source"], "settings");

        // 此后 GET 只返回脱敏令牌。
        let (_, _, text) = send(&app, json_request("GET", "/api/mcp", Some(&cookie), None)).await;
        assert!(!text.contains(&token), "读取状态不得返回明文令牌");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["source"], "settings");
        assert_eq!(v["masked_token"], masked);

        // 新令牌可访问 /mcp。
        let (status, _, _) = send(&app, mcp_ping_request(&token)).await;
        assert_eq!(status, StatusCode::OK);

        // 停用数据库令牌。
        let (status, _, text) = send(
            &app,
            json_request("DELETE", "/api/mcp/token", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["ok"], true);

        // 原令牌访问 /mcp 被拒。
        let (status, headers, _) = send(&app, mcp_ping_request(&token)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(headers.get(header::WWW_AUTHENTICATE).unwrap(), "Bearer");

        // 状态回到未启用。
        let (_, _, text) = send(&app, json_request("GET", "/api/mcp", Some(&cookie), None)).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["enabled"], false);
        assert_eq!(v["source"], "none");
    }

    #[tokio::test]
    async fn env_token_source_is_reported_and_survives_database_clear() {
        let app = router(test_state(Some("mgt_env-token-1234"), None).await);
        let cookie = login_cookie(&app).await;

        let (_, _, text) = send(&app, json_request("GET", "/api/mcp", Some(&cookie), None)).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["source"], "env");
        assert_eq!(v["masked_token"], "****1234");

        // 生成数据库令牌不会改变生效来源。
        let (_, _, text) = send(
            &app,
            json_request("POST", "/api/mcp/token", Some(&cookie), None),
        )
        .await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["source"], "env");
        assert!(v["token"].as_str().unwrap().starts_with("mgt_"));

        // 清除数据库令牌后环境变量令牌仍有效。
        let (status, _, _) = send(
            &app,
            json_request("DELETE", "/api/mcp/token", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = send(&app, mcp_ping_request("mgt_env-token-1234")).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn config_token_source_is_reported() {
        let app = router(test_state(None, Some("mgt_file-token-5678")).await);
        let cookie = login_cookie(&app).await;
        let (_, _, text) = send(&app, json_request("GET", "/api/mcp", Some(&cookie), None)).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["source"], "config");
        assert_eq!(v["masked_token"], "****5678");
    }

    #[tokio::test]
    async fn transfer_repo_auth_mutex_and_dispatch() {
        let state = test_state(None, None).await;
        let app = router(state.clone());
        let body = r#"{"owner":"alice","name":"demo","new_owner":"acme"}"#;

        // 未认证 → 401。
        let (status, _, _) = send(
            &app,
            json_request("POST", "/api/transfer-repo", None, Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let cookie = login_cookie(&app).await;
        let (status, _, text) = send(
            &app,
            json_request("GET", "/api/repo-transferring", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(text, "false");

        // 删除进行中 → 400 中文文案且不置位迁移标志。
        lock(&state.holder).repo_deleting = true;
        let (status, _, text) = send(
            &app,
            json_request("POST", "/api/transfer-repo", Some(&cookie), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(text.contains("删除"), "{text}");
        assert!(!lock(&state.holder).repo_transferring);
        lock(&state.holder).repo_deleting = false;

        // 迁移进行中 → 重复请求 400 且状态保持 true。
        lock(&state.holder).repo_transferring = true;
        let (status, _, text) = send(
            &app,
            json_request("POST", "/api/transfer-repo", Some(&cookie), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(text.contains("迁移"), "{text}");
        let (_, _, text) = send(
            &app,
            json_request("GET", "/api/repo-transferring", Some(&cookie), None),
        )
        .await;
        assert_eq!(text, "true");
        lock(&state.holder).repo_transferring = false;

        // 正常请求：返回 {"ok":true} 并派发任务（无选中平台 → 任务失败并复位标志）。
        let mut rx = state.hub.subscribe();
        let (status, _, text) = send(
            &app,
            json_request("POST", "/api/transfer-repo", Some(&cookie), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["ok"], true);
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("任务应推送事件")
            .expect("事件通道应可用");
        assert!(event.starts_with("operation-result|"), "{event}");
        assert!(!lock(&state.holder).repo_transferring, "任务出口应复位标志");
    }
}
