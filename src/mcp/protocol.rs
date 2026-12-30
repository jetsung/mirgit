//! MCP 协议的 JSON-RPC 2.0 信封、错误码与握手（无状态 Streamable HTTP 子集）。
//!
//! 仅覆盖所需子集：`initialize` 版本协商、通知、`ping` 与 JSON-RPC 错误码；
//! 不实现会话标识、SSE 流与 2026-07-28 新纪元（`server/discover`）。

use serde_json::{Value, json};

/// JSON-RPC 版本标识。
pub const JSONRPC_VERSION: &str = "2.0";

/// 支持的 MCP 协议版本（由新到旧）。
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

/// 服务端最新支持的协议版本（客户端请求版本不受支持时回退到该版本）。
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// JSON-RPC 解析错误（请求体不是合法 JSON）。
pub const PARSE_ERROR: i64 = -32700;
/// JSON-RPC 非法请求（信封或字段不合法）。
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC 方法不存在。
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC 非法参数（含未知工具名、未知资源 URI）。
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC 内部错误。
pub const INTERNAL_ERROR: i64 = -32603;

/// JSON-RPC 错误对象（响应体的 `error` 成员）。
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    /// 构造错误对象。
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// 附带结构化 `data`（如未知资源 URI 的回显）。
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    /// 转为 JSON-RPC `error` 成员的值。
    pub fn to_value(&self) -> Value {
        let mut err = json!({
            "code": self.code,
            "message": self.message,
        });
        if let Some(data) = &self.data {
            err["data"] = data.clone();
        }
        err
    }
}

/// 构造 JSON-RPC 成功响应。
pub fn success_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    })
}

/// 构造 JSON-RPC 错误响应。
pub fn error_response(id: Value, error: &RpcError) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": error.to_value(),
    })
}

/// 从原始 JSON 值提取可用于错误响应的 `id`（仅合法 id 才回显，否则为 `null`）。
pub fn extract_id(value: &Value) -> Value {
    match value.as_object().and_then(|obj| obj.get("id")) {
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Null)) => v.clone(),
        _ => Value::Null,
    }
}

/// 解析后的入站 JSON-RPC 消息。
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingMessage {
    /// 带 `id` 的请求：需要返回 JSON-RPC 响应。
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// 无 `id` 的通知：不返回 JSON-RPC 响应体。
    Notification { method: String, params: Value },
}

/// 校验 JSON-RPC 2.0 信封并解析为请求或通知。
///
/// 约束：顶层必须是对象（不支持批量数组，2025-06-18 已移除 batch）；
/// `jsonrpc` 必须为 `"2.0"`；`method` 必须是非空字符串；`params` 缺省为 `{}`，
/// 存在时必须是对象或数组；`id` 存在时必须是字符串、数字或 `null`。
pub fn parse_message(value: Value) -> Result<IncomingMessage, RpcError> {
    let Some(obj) = value.as_object() else {
        return Err(RpcError::new(
            INVALID_REQUEST,
            "请求必须是单个 JSON-RPC 对象",
        ));
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err(RpcError::new(INVALID_REQUEST, "jsonrpc 字段必须为 \"2.0\""));
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Err(RpcError::new(
            INVALID_REQUEST,
            "缺少字符串类型的 method 字段",
        ));
    };
    if method.trim().is_empty() {
        return Err(RpcError::new(INVALID_REQUEST, "method 不能为空"));
    }
    let params = match obj.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(v @ (Value::Object(_) | Value::Array(_))) => v.clone(),
        Some(_) => {
            return Err(RpcError::new(INVALID_REQUEST, "params 必须是对象或数组"));
        }
    };
    let id = match obj.get("id") {
        None => None,
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Null)) => Some(v.clone()),
        Some(_) => {
            return Err(RpcError::new(
                INVALID_REQUEST,
                "id 必须是字符串、数字或 null",
            ));
        }
    };
    let method = method.to_string();
    match id {
        Some(id) => Ok(IncomingMessage::Request { id, method, params }),
        None => Ok(IncomingMessage::Notification { method, params }),
    }
}

/// 协商协议版本：客户端请求版本受支持时原样回显，否则返回服务端最新支持版本。
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|v| {
            SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .copied()
                .find(|supported| *supported == v)
        })
        .unwrap_or(LATEST_PROTOCOL_VERSION)
}

/// 构造 `initialize` 的 `result`：版本协商、能力声明、服务信息与用途说明。
pub fn initialize_result(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    json!({
        "protocolVersion": negotiate_protocol_version(requested),
        "capabilities": {
            "tools": {},
            "resources": {},
        },
        "serverInfo": {
            "name": "mirgit",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": "MirGit 多平台 Git 仓库与推送镜像管理服务：可查询与更新平台信息（含网页令牌）、读取或更新仓库元数据、创建/删除仓库、管理推送镜像、读写全局设置。delete_repo 等破坏性操作需显式传入 confirm=true。",
    })
}

/// `ping` 的空结果。
pub fn ping_result() -> Value {
    json!({})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_versions_echo_supported_and_fallback_to_latest() {
        for version in SUPPORTED_PROTOCOL_VERSIONS {
            assert_eq!(negotiate_protocol_version(Some(version)), *version);
        }
        assert_eq!(
            negotiate_protocol_version(Some("2024-11-05")),
            LATEST_PROTOCOL_VERSION
        );
        assert_eq!(
            negotiate_protocol_version(Some("")),
            LATEST_PROTOCOL_VERSION
        );
        assert_eq!(negotiate_protocol_version(None), LATEST_PROTOCOL_VERSION);
        assert_eq!(LATEST_PROTOCOL_VERSION, "2025-11-25");
        assert_eq!(SUPPORTED_PROTOCOL_VERSIONS.len(), 3);
    }

    #[test]
    fn initialize_result_reports_capabilities_and_version() {
        let result = initialize_result(&json!({"protocolVersion": "2025-06-18"}));
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert!(result["capabilities"]["tools"].is_object());
        assert!(result["capabilities"]["resources"].is_object());
        assert_eq!(result["serverInfo"]["name"], "mirgit");
        assert_eq!(result["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(
            result["instructions"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );

        let fallback = initialize_result(&json!({"protocolVersion": "1999-01-01"}));
        assert_eq!(fallback["protocolVersion"], LATEST_PROTOCOL_VERSION);
    }

    #[test]
    fn parse_message_accepts_request_and_notification() {
        let req = parse_message(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "ping",
        }))
        .expect("合法请求应解析成功");
        assert_eq!(
            req,
            IncomingMessage::Request {
                id: json!(7),
                method: "ping".into(),
                params: json!({}),
            }
        );

        let notification = parse_message(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
        }))
        .expect("合法通知应解析成功");
        assert_eq!(
            notification,
            IncomingMessage::Notification {
                method: "notifications/initialized".into(),
                params: json!({}),
            }
        );

        let with_params = parse_message(json!({
            "jsonrpc": "2.0",
            "id": "abc",
            "method": "tools/call",
            "params": {"name": "list_platforms"},
        }))
        .unwrap();
        match with_params {
            IncomingMessage::Request { id, params, .. } => {
                assert_eq!(id, json!("abc"));
                assert_eq!(params["name"], "list_platforms");
            }
            _ => panic!("应为请求"),
        }
    }

    #[test]
    fn parse_message_rejects_invalid_envelopes() {
        for bad in [
            json!([]),
            json!("ping"),
            json!(null),
            json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}),
            json!({"id": 1, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": 1}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "  "}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": 3}),
            json!({"jsonrpc": "2.0", "id": {}, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": true, "method": "ping"}),
        ] {
            let err = parse_message(bad.clone()).expect_err("非法信封应报错");
            assert_eq!(err.code, INVALID_REQUEST, "输入：{bad}");
        }
    }

    #[test]
    fn response_and_error_shapes_match_jsonrpc() {
        let ok = success_response(json!(1), json!({"a": 1}));
        assert_eq!(ok["jsonrpc"], "2.0");
        assert_eq!(ok["id"], 1);
        assert_eq!(ok["result"]["a"], 1);
        assert!(ok.get("error").is_none());

        let err = RpcError::new(INVALID_PARAMS, "未知资源").with_data(json!({"uri": "x://y"}));
        let resp = error_response(json!("id-1"), &err);
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], "id-1");
        assert_eq!(resp["error"]["code"], INVALID_PARAMS);
        assert_eq!(resp["error"]["message"], "未知资源");
        assert_eq!(resp["error"]["data"]["uri"], "x://y");
        assert!(resp.get("result").is_none());

        let plain = error_response(Value::Null, &RpcError::new(PARSE_ERROR, "坏 JSON"));
        assert!(plain["error"].get("data").is_none());
    }

    #[test]
    fn extract_id_only_echoes_valid_ids() {
        assert_eq!(extract_id(&json!({"id": 3})), json!(3));
        assert_eq!(extract_id(&json!({"id": "a"})), json!("a"));
        assert_eq!(extract_id(&json!({"id": null})), json!(null));
        assert_eq!(extract_id(&json!({"id": {"bad": true}})), json!(null));
        assert_eq!(extract_id(&json!({})), json!(null));
        assert_eq!(extract_id(&json!([1, 2])), json!(null));
    }

    #[test]
    fn ping_returns_empty_object() {
        assert_eq!(ping_result(), json!({}));
    }
}
