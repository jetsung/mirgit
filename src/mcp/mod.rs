//! MCP 服务端模块（无状态 Streamable HTTP，`/mcp` 端点）。
//!
//! - `POST /mcp`：单条 JSON-RPC 2.0 消息；依次做 Origin 校验 → Bearer 认证 → 协议分发；
//! - `GET` / `DELETE /mcp`：返回 405（不提供 SSE 流与会话）；
//! - 认证令牌来源优先级：环境变量 `MIRGIT_MCP_TOKEN` > 配置文件 `mcp_token` >
//!   数据库 `settings` 表 `mcp_token`；三者皆无时一律 401；
//! - 不分配 `Mcp-Session-Id`，无跨请求会话状态。

pub mod protocol;
pub mod resources;
pub mod token;
pub mod tools;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::web::SharedState;
use protocol::{IncomingMessage, RpcError};

/// 当前生效的 MCP 令牌（环境变量 > 配置文件 > 数据库设置）。
///
/// 数据库读取失败时按未配置处理（fail closed），不影响环境变量/配置文件来源。
pub async fn effective_token(state: &SharedState) -> Option<token::EffectiveToken> {
    let settings = match crate::db::settings::get(&state.db, token::SETTINGS_KEY).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("读取 MCP 令牌设置失败：{e:#}");
            None
        }
    };
    token::resolve_token(
        state.mcp_token_env.as_deref(),
        state.mcp_token_file.as_deref(),
        settings.as_deref(),
    )
}

/// 校验 `Origin` 头：携带 `Origin` 时其 `host[:port]` 必须与请求 `Host` 一致
/// （含 `Origin: null` 一律拒绝）；未携带 `Origin` 的非浏览器客户端放行。
pub fn origin_allowed(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    let Some(origin_authority) = origin_authority(origin) else {
        return false;
    };
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    origin_authority.eq_ignore_ascii_case(host)
}

/// 从 `Origin` 提取 `host[:port]`：仅接受 `http://` / `https://` 且不带路径、
/// 查询、片段或用户信息。
fn origin_authority(origin: &str) -> Option<&str> {
    let origin = origin.trim();
    if origin.is_empty() || origin.eq_ignore_ascii_case("null") {
        return None;
    }
    let (scheme, rest) = origin.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    if rest.is_empty()
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('#')
        || rest.contains('@')
    {
        return None;
    }
    Some(rest)
}

/// 从 `Authorization` 头提取 Bearer 令牌（scheme 大小写不敏感，空值视为缺失）。
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let candidate = rest.trim();
    if candidate.is_empty() {
        None
    } else {
        Some(candidate)
    }
}

/// 401 响应：附带 `WWW-Authenticate: Bearer`，不泄露任何业务信息。
fn unauthorized() -> Response {
    let mut resp = (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized", "message": "需要有效的 MCP Bearer 令牌"})),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    resp
}

/// 403 响应：Origin 校验失败。
fn forbidden_origin() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"error": "forbidden", "message": "Origin 校验失败"})),
    )
        .into_response()
}

/// 405 响应：`GET` / `DELETE /mcp` 不支持。
fn method_not_allowed() -> Response {
    let mut resp = (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({"error": "method_not_allowed", "message": "仅支持 POST /mcp"})),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    resp
}

/// JSON-RPC 错误响应（`status` 区分 HTTP 400 解析错误与常规 200 协议错误）。
fn rpc_error_response(status: StatusCode, id: Value, error: &RpcError) -> Response {
    (status, Json(protocol::error_response(id, error))).into_response()
}

/// `POST /mcp`：无状态 Streamable HTTP 端点。
pub async fn post_mcp(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 1. Origin 校验（认证之前）：防 DNS rebinding 跨站访问。
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    if !origin_allowed(origin, host) {
        return forbidden_origin();
    }

    // 2. Bearer 认证：常量时间比较；未配置令牌时恒拒绝。
    let effective = effective_token(&state).await;
    let candidate = bearer_token(&headers).unwrap_or("");
    if !token::verify_bearer(effective.as_ref(), candidate) {
        return unauthorized();
    }

    // 3. 解析 JSON 请求体。
    let value: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            let err = RpcError::new(protocol::PARSE_ERROR, format!("JSON 解析失败：{e}"));
            return rpc_error_response(StatusCode::BAD_REQUEST, Value::Null, &err);
        }
    };

    // 4. 校验 JSON-RPC 2.0 信封。
    let message = match protocol::parse_message(value.clone()) {
        Ok(m) => m,
        Err(err) => {
            let id = protocol::extract_id(&value);
            return rpc_error_response(StatusCode::OK, id, &err);
        }
    };

    // 5. 无 id 的通知：返回 202 空体，不输出 JSON-RPC 响应。
    let IncomingMessage::Request { id, method, params } = message else {
        return StatusCode::ACCEPTED.into_response();
    };

    // 6. 方法分发。
    match dispatch(&state, &method, params).await {
        Ok(result) => {
            (StatusCode::OK, Json(protocol::success_response(id, result))).into_response()
        }
        Err(err) => rpc_error_response(StatusCode::OK, id, &err),
    }
}

/// 方法分发：协议握手、工具与资源路由到对应模块。
async fn dispatch(state: &SharedState, method: &str, params: Value) -> Result<Value, RpcError> {
    match method {
        "initialize" => Ok(protocol::initialize_result(&params)),
        "notifications/initialized" => Ok(json!({})),
        "ping" => Ok(protocol::ping_result()),
        "tools/list" => Ok(json!({"tools": tools::tool_definitions()})),
        "tools/call" => tools::handle_tools_call(state, &params).await,
        "resources/list" => Ok(json!({"resources": resources::list_resources()})),
        "resources/templates/list" => Ok(json!({
            "resourceTemplates": resources::list_resource_templates()
        })),
        "resources/read" => resources::handle_read_resource(state, &params).await,
        other => Err(RpcError::new(
            protocol::METHOD_NOT_FOUND,
            format!("未知方法：{other}"),
        )),
    }
}

/// `GET /mcp`：不提供独立 SSE 流，返回 405。
pub async fn get_mcp() -> Response {
    method_not_allowed()
}

/// `DELETE /mcp`：无会话可删，返回 405。
pub async fn delete_mcp() -> Response {
    method_not_allowed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;

    use crate::web::test_support::{send as send_request, test_state as make_test_state};

    const TOKEN: &str = "mgt_test-token-1234";

    async fn test_state(env_token: Option<&str>, file_token: Option<&str>) -> SharedState {
        make_test_state(env_token, file_token).await
    }

    fn request(
        method: &str,
        body: &str,
        auth: Option<&str>,
        host: &str,
        origin: Option<&str>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri("/mcp")
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(auth) = auth {
            builder = builder.header(header::AUTHORIZATION, auth);
        }
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        builder.body(Body::from(body.to_string())).unwrap()
    }

    fn post(body: &str, auth: Option<&str>) -> Request<Body> {
        request("POST", body, auth, "mirgit.example:18686", None)
    }

    fn rpc(id: Value, method: &str, params: Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
    }

    async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, String) {
        send_request(app, req).await
    }

    async fn app_with_env_token() -> Router {
        crate::web::router(test_state(Some(TOKEN), None).await)
    }

    fn bearer() -> String {
        format!("Bearer {TOKEN}")
    }

    #[tokio::test]
    async fn initialize_requires_valid_bearer() {
        let app = app_with_env_token().await;
        let body = rpc(
            json!(1),
            "initialize",
            json!({"protocolVersion": "2025-06-18"}),
        );

        // 缺少 Authorization。
        let (status, headers, text) = send(&app, post(&body, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(headers.get(header::WWW_AUTHENTICATE).unwrap(), "Bearer");
        assert!(!text.contains("protocolVersion"), "不得泄露业务数据");

        // 非 Bearer 方案。
        let (status, _, _) = send(&app, post(&body, Some("Basic dXNlcjpwYXNz"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // 错误令牌。
        let (status, headers, _) = send(&app, post(&body, Some("Bearer mgt_wrong"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(headers.get(header::WWW_AUTHENTICATE).unwrap(), "Bearer");

        // 有效令牌（scheme 大小写不敏感）。
        let (status, _, _) = send(&app, post(&body, Some(&format!("bearer {TOKEN}")))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn unconfigured_token_rejects_everything() {
        let app = crate::web::router(test_state(None, None).await);
        let body = rpc(json!(1), "initialize", json!({}));
        for auth in [None, Some("Bearer mgt_anything")] {
            let (status, headers, _) = send(&app, post(&body, auth)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(headers.get(header::WWW_AUTHENTICATE).unwrap(), "Bearer");
        }
    }

    #[tokio::test]
    async fn env_token_takes_priority_over_database_token() {
        let state = test_state(Some(TOKEN), None).await;
        crate::db::settings::set(&state.db, token::SETTINGS_KEY, "mgt_db-token-9999")
            .await
            .unwrap();
        let app = crate::web::router(state);
        let body = rpc(json!(1), "ping", json!({}));

        let (status, _, _) = send(&app, post(&body, Some(&bearer()))).await;
        assert_eq!(status, StatusCode::OK, "环境变量令牌应被接受");

        let (status, _, _) = send(&app, post(&body, Some("Bearer mgt_db-token-9999"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "数据库令牌应被拒绝");
    }

    #[tokio::test]
    async fn file_token_works_when_env_absent() {
        let app = crate::web::router(test_state(None, Some(TOKEN)).await);
        let body = rpc(json!(1), "ping", json!({}));
        let (status, _, _) = send(&app, post(&body, Some(&bearer()))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn origin_must_match_host_when_present() {
        let app = app_with_env_token().await;
        let body = rpc(json!(1), "ping", json!({}));
        let auth = bearer();

        // 跨站 Origin → 403（即使令牌有效）。
        let req = request(
            "POST",
            &body,
            Some(&auth),
            "mirgit.example:18686",
            Some("http://evil.example"),
        );
        let (status, _, text) = send(&app, req).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!text.contains("result"));

        // Origin: null → 403。
        let req = request(
            "POST",
            &body,
            Some(&auth),
            "mirgit.example:18686",
            Some("null"),
        );
        let (status, _, _) = send(&app, req).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // 同源 Origin → 放行。
        let req = request(
            "POST",
            &body,
            Some(&auth),
            "mirgit.example:18686",
            Some("http://mirgit.example:18686"),
        );
        let (status, _, _) = send(&app, req).await;
        assert_eq!(status, StatusCode::OK);

        // 无 Origin（非浏览器客户端）→ 放行。
        let (status, _, _) = send(&app, post(&body, Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn initialize_negotiates_protocol_version_without_session_header() {
        let app = app_with_env_token().await;
        let auth = bearer();

        let body = rpc(
            json!(1),
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1.0"},
            }),
        );
        let (status, headers, text) = send(&app, post(&body, Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            headers
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("application/json")
        );
        assert!(
            headers.get("mcp-session-id").is_none(),
            "无状态端点不得分配会话标识"
        );
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["id"], 1);
        assert_eq!(value["result"]["protocolVersion"], "2025-06-18");
        assert!(value["result"]["capabilities"]["tools"].is_object());
        assert!(value["result"]["capabilities"]["resources"].is_object());
        assert_eq!(value["result"]["serverInfo"]["name"], "mirgit");

        // 不受支持的版本 → 回退到服务端最新版本。
        let body = rpc(
            json!("init-2"),
            "initialize",
            json!({"protocolVersion": "1999-01-01"}),
        );
        let (_, _, text) = send(&app, post(&body, Some(&auth))).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["id"], "init-2");
        assert_eq!(value["result"]["protocolVersion"], "2025-11-25");
    }

    #[tokio::test]
    async fn notification_returns_202_without_body() {
        let app = app_with_env_token().await;
        let body = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
        let (status, _, text) = send(&app, post(&body, Some(&bearer()))).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(text.is_empty(), "通知不应返回 JSON-RPC 响应体");
    }

    #[tokio::test]
    async fn ping_and_unknown_method() {
        let app = app_with_env_token().await;
        let auth = bearer();

        let body = rpc(json!(1), "ping", json!({}));
        let (status, _, text) = send(&app, post(&body, Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["result"], json!({}));

        let body = rpc(json!(2), "prompts/list", json!({}));
        let (status, _, text) = send(&app, post(&body, Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], protocol::METHOD_NOT_FOUND);
        assert_eq!(value["id"], 2);
    }

    #[tokio::test]
    async fn invalid_json_and_envelope_errors() {
        let app = app_with_env_token().await;
        let auth = bearer();

        // 非法 JSON → HTTP 400 + -32700 + id null。
        let (status, _, text) = send(&app, post("{not-json", Some(&auth))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], protocol::PARSE_ERROR);
        assert_eq!(value["id"], Value::Null);

        // 非法 JSON-RPC 信封 → -32600，尽量回显合法 id。
        let (status, _, text) = send(&app, post(r#"{"jsonrpc":"2.0","id":5}"#, Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], protocol::INVALID_REQUEST);
        assert_eq!(value["id"], 5);

        // 批量数组不支持 → -32600，id null。
        let (status, _, text) = send(&app, post("[]", Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], protocol::INVALID_REQUEST);
        assert_eq!(value["id"], Value::Null);
    }

    #[tokio::test]
    async fn method_dispatch_routes_tools_and_resources() {
        let app = app_with_env_token().await;
        let auth = bearer();

        let body = rpc(json!(1), "tools/list", json!({}));
        let (status, _, text) = send(&app, post(&body, Some(&auth))).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["result"]["tools"].as_array().unwrap().len(), 11);

        let body = rpc(
            json!(2),
            "tools/call",
            json!({"name": "no_such_tool", "arguments": {}}),
        );
        let (_, _, text) = send(&app, post(&body, Some(&auth))).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], protocol::INVALID_PARAMS);

        let body = rpc(json!(3), "resources/list", json!({}));
        let (_, _, text) = send(&app, post(&body, Some(&auth))).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["result"]["resources"].as_array().unwrap().len(), 2);

        let body = rpc(json!(4), "resources/templates/list", json!({}));
        let (_, _, text) = send(&app, post(&body, Some(&auth))).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value["result"]["resourceTemplates"]
                .as_array()
                .unwrap()
                .len(),
            3
        );

        let body = rpc(
            json!(5),
            "resources/read",
            json!({"uri": "mirgit://settings"}),
        );
        let (_, _, text) = send(&app, post(&body, Some(&auth))).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value["result"]["contents"][0]["mimeType"],
            "application/json"
        );
        assert!(
            value["result"]["contents"][0]["text"]
                .as_str()
                .unwrap()
                .contains("request_timeout_secs")
        );

        let body = rpc(json!(6), "resources/read", json!({"uri": "mirgit://nope"}));
        let (_, _, text) = send(&app, post(&body, Some(&auth))).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], protocol::INVALID_PARAMS);
        assert_eq!(value["error"]["data"]["uri"], "mirgit://nope");
    }

    #[tokio::test]
    async fn get_and_delete_are_method_not_allowed() {
        let app = app_with_env_token().await;
        for method in ["GET", "DELETE"] {
            let (status, headers, _) = send(
                &app,
                request(method, "", Some(&bearer()), "mirgit.example:18686", None),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} /mcp 应 405"
            );
            assert_eq!(headers.get(header::ALLOW).unwrap(), "POST");
        }
    }

    #[test]
    fn origin_and_bearer_helpers() {
        assert!(origin_allowed(None, None));
        assert!(origin_allowed(
            Some("https://mirgit.example"),
            Some("mirgit.example")
        ));
        assert!(origin_allowed(
            Some("http://MirGit.Example:18686"),
            Some("mirgit.example:18686")
        ));
        assert!(!origin_allowed(
            Some("https://evil.example"),
            Some("mirgit.example")
        ));
        assert!(!origin_allowed(Some("null"), Some("mirgit.example")));
        assert!(!origin_allowed(
            Some("https://mirgit.example/path"),
            Some("mirgit.example")
        ));
        assert!(!origin_allowed(
            Some("file:///etc/passwd"),
            Some("mirgit.example")
        ));
        assert!(!origin_allowed(Some("https://mirgit.example"), None));

        let mut headers = HeaderMap::new();
        assert!(bearer_token(&headers).is_none());
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer abc"),
        );
        assert_eq!(bearer_token(&headers), Some("abc"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer  def "),
        );
        assert_eq!(bearer_token(&headers), Some("def"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer "));
        assert!(bearer_token(&headers).is_none());
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Token abc"));
        assert!(bearer_token(&headers).is_none());
    }
}
