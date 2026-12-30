//! MCP 工具定义与调用分发（`tools/list`、`tools/call`）。
//!
//! 工具名 snake_case、动词开头；`inputSchema` 为手写 JSON Schema；每个工具带三项
//! `annotations`（`readOnlyHint` / `idempotentHint` / `destructiveHint`）。
//! 成功结果统一 `content: [{type: "text", text: <pretty JSON>}]`，对象/数组数据附
//! `structuredContent`；参数/执行错误返回 `isError: true`（未知工具名除外，
//! 按 JSON-RPC `-32602` 处理）。
//!
//! 写操作全部复用 `tasks.rs` 的 `execute_*` 共享执行函数：与 Web 端共用限流退避、
//! 互斥标志、缓存写路径（数据库 → Redis/Valkey → SSE 事件）与脱敏规则。

use serde_json::{Map, Value, json};

use crate::commands::PlatformView;
use crate::events::{MirrorRefreshSource, sanitize_repos};
use crate::mcp::protocol::{INVALID_PARAMS, RpcError};
use crate::models::{PlatformType, RepoMetadataUpdate};
use crate::tasks;
use crate::web::{SharedState, lock};

/// 全部工具名（与 [`tool_definitions`] 一一对应，单测断言一致）。
const TOOL_NAMES: &[&str] = &[
    "list_platforms",
    "list_repos",
    "get_repo_details",
    "get_settings",
    "update_repo",
    "create_repo",
    "delete_repo",
    "transfer_repo",
    "list_mirrors",
    "add_mirror",
    "remove_mirror",
    "update_settings",
    "update_platform",
    "create_platform",
    "delete_platform",
];

/// 工具定义列表（`tools/list` 的 `tools` 字段）。
pub fn tool_definitions() -> Vec<Value> {
    let read_only = |name: &str, description: &str, schema: Value| {
        tool_def(
            name,
            description,
            schema,
            Annotation {
                read_only: true,
                idempotent: true,
                destructive: false,
            },
        )
    };
    vec![
        read_only(
            "list_platforms",
            "列出 MirGit 中已配置的全部平台（令牌已脱敏），并标记当前选中的源平台。",
            empty_schema(),
        ),
        read_only(
            "list_repos",
            "列出指定平台（缺省为当前选中平台）的仓库摘要。默认读取本地缓存，不发起平台请求；refresh=true 时实时拉取并更新缓存。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "平台 id；缺省使用当前选中的源平台（不改变选中态）"
                    },
                    "refresh": {
                        "type": "boolean",
                        "default": false,
                        "description": "true 时实时拉取仓库列表并更新缓存；默认 false 只读本地缓存"
                    }
                }
            }),
        ),
        read_only(
            "get_repo_details",
            "实时获取指定平台上的仓库详情（描述、主页、可见性、默认分支等）。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "仓库归属（用户/组织，可含多段路径）"
                    },
                    "name": {
                        "type": "string",
                        "description": "仓库名（AtomGit 为 URL 路径段）"
                    }
                },
                "required": ["owner", "name"]
            }),
        ),
        read_only(
            "get_settings",
            "读取 MirGit 全局设置（当前为单次平台 HTTP 请求超时秒数）。",
            empty_schema(),
        ),
        tool_def(
            "update_repo",
            "更新指定平台仓库的描述、主页与可见性，并返回最新仓库详情。description 与 website 不传或传空串表示清空（与 Web 端编辑一致）。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "仓库归属（用户/组织，可含多段路径）"
                    },
                    "name": {
                        "type": "string",
                        "description": "仓库名（AtomGit 为 URL 路径段）"
                    },
                    "description": {
                        "type": "string",
                        "description": "仓库描述；不传或空串表示清空"
                    },
                    "website": {
                        "type": "string",
                        "description": "仓库主页 URL；不传或空串表示清空"
                    },
                    "private": {
                        "type": "boolean",
                        "description": "是否私有"
                    }
                },
                "required": ["owner", "name", "private"]
            }),
            Annotation {
                read_only: false,
                idempotent: true,
                destructive: false,
            },
        ),
        tool_def(
            "create_repo",
            "在指定目标平台按完整路径创建仓库（owner/repo；Codeup 自动补全团队前缀），建仓载荷携带描述；不会自动设置推送镜像。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "目标平台 id"
                    },
                    "path": {
                        "type": "string",
                        "description": "目标仓库完整路径（如 owner/repo；多段归属按平台规则解析）"
                    },
                    "private": {
                        "type": "boolean",
                        "default": false,
                        "description": "是否私有，默认公开"
                    },
                    "description": {
                        "type": "string",
                        "default": "",
                        "description": "仓库描述（随建仓载荷写入），默认空串"
                    }
                },
                "required": ["platform_id", "path"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: false,
            },
        ),
        tool_def(
            "delete_repo",
            "永久删除指定平台上的仓库（不可逆）。必须传入 confirm=true 才会执行；缺少确认时不发起任何请求。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "仓库归属（用户/组织，可含多段路径）"
                    },
                    "name": {
                        "type": "string",
                        "description": "仓库名（AtomGit 为 URL 路径段）"
                    },
                    "confirm": {
                        "type": "boolean",
                        "description": "破坏性操作确认，必须为 true 才会执行删除"
                    }
                },
                "required": ["owner", "name", "confirm"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: true,
            },
        ),
        tool_def(
            "transfer_repo",
            "将指定仓库迁移到新的用户或组织（支持多段归属路径）。必须传入 confirm=true 才会执行；缺少确认时不发起任何请求。与仓库删除共享互斥。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "仓库当前归属（用户/组织，可含多段路径）"
                    },
                    "name": {
                        "type": "string",
                        "description": "仓库名（AtomGit 为 URL 路径段）"
                    },
                    "new_owner": {
                        "type": "string",
                        "description": "目标归属（用户/组织，可含多段路径如 group/sub）"
                    },
                    "confirm": {
                        "type": "boolean",
                        "description": "确认操作，必须为 true 才会执行迁移"
                    }
                },
                "required": ["owner", "name", "new_owner", "confirm"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: true,
            },
        ),
        read_only(
            "list_mirrors",
            "列出指定源平台仓库的推送镜像（镜像 URL 中的凭据已剥除）。源平台不支持推送镜像时返回错误。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "源平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "源仓库归属"
                    },
                    "repo_path": {
                        "type": "string",
                        "description": "源仓库名或 URL 路径段"
                    }
                },
                "required": ["owner", "repo_path"]
            }),
        ),
        tool_def(
            "add_mirror",
            "在源平台为源仓库添加指向目标平台仓库的推送镜像。源平台需支持推送镜像（AtomGit 还需网页令牌），目标平台需配置用户名；镜像 URL 的凭据由服务端组装，参数与结果均不含明文凭据。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "源平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "源仓库归属"
                    },
                    "repo_path": {
                        "type": "string",
                        "description": "源仓库名或 URL 路径段"
                    },
                    "target_platform_id": {
                        "type": "string",
                        "description": "目标平台 id"
                    },
                    "target_path": {
                        "type": "string",
                        "description": "目标仓库完整路径（如 owner/repo；Codeup 为 团队/归属/仓库）"
                    }
                },
                "required": ["owner", "repo_path", "target_platform_id", "target_path"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: false,
            },
        ),
        tool_def(
            "remove_mirror",
            "移除指定源仓库的一条推送镜像（按镜像引用 mirror_ref 删除），返回最新脱敏镜像列表。",
            json!({
                "type": "object",
                "properties": {
                    "platform_id": {
                        "type": "string",
                        "description": "源平台 id；缺省使用当前选中的源平台"
                    },
                    "owner": {
                        "type": "string",
                        "description": "源仓库归属"
                    },
                    "repo_path": {
                        "type": "string",
                        "description": "源仓库名或 URL 路径段"
                    },
                    "mirror_ref": {
                        "type": "string",
                        "description": "镜像引用（Gitea/Forgejo 为 remote_name；AtomGit/GitLab 为数字 id）"
                    }
                },
                "required": ["owner", "repo_path", "mirror_ref"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: true,
            },
        ),
        tool_def(
            "update_settings",
            "更新全局设置：request_timeout_secs 为单次平台 HTTP 请求的总超时秒数（1–600 的整数），保存后立即生效并落库。",
            json!({
                "type": "object",
                "properties": {
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 600,
                        "description": "单次平台 HTTP 请求的总超时秒数（1–600）"
                    }
                },
                "required": ["request_timeout_secs"]
            }),
            Annotation {
                read_only: false,
                idempotent: true,
                destructive: false,
            },
        ),
        tool_def(
            "update_platform",
            "更新指定平台的名称、用户名、团队前缀、组织映射及访问令牌/网页令牌（部分更新，省略字段沿用原值；令牌留空沿用原值）。返回脱敏平台视图，不含明文令牌。",
            json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "平台 id（必填，编辑既有平台）"
                    },
                    "name": {
                        "type": "string",
                        "description": "平台名称；省略沿用原值"
                    },
                    "web_url": {
                        "type": "string",
                        "description": "网页地址；省略沿用原值"
                    },
                    "username": {
                        "type": "string",
                        "description": "用户名；省略沿用原值"
                    },
                    "team_prefix": {
                        "type": "string",
                        "description": "团队前缀（Codeup 专用）；省略沿用原值"
                    },
                    "token": {
                        "type": "string",
                        "description": "平台访问令牌；不传或空串沿用原值"
                    },
                    "web_token": {
                        "type": "string",
                        "description": "网页令牌（AtomGit 推送镜像需要）；不传或空串沿用原值"
                    },
                    "org_map": {
                        "type": "array",
                        "description": "组织名映射规则；省略沿用原值，传数组则整体覆盖",
                        "items": {
                            "type": "object",
                            "properties": {
                                "from": {"type": "string"},
                                "to": {"type": "string"}
                            },
                            "required": ["from", "to"]
                        }
                    }
                },
                "required": ["id"]
            }),
            Annotation {
                read_only: false,
                idempotent: true,
                destructive: false,
            },
        ),
        tool_def(
            "create_platform",
            "新增平台条目（与 Web 端新增平台一致，名称全局唯一）。base_url/web_url 省略时使用该平台类型的官方预设；返回脱敏平台视图，不含明文令牌。",
            json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "平台名称（全局唯一）"
                    },
                    "platform_type": {
                        "type": "string",
                        "enum": ["gitea", "forgejo", "gitlab", "github", "atomgit", "cnb", "codeup"],
                        "description": "平台类型（小写）"
                    },
                    "token": {
                        "type": "string",
                        "description": "平台访问令牌（必填）"
                    },
                    "base_url": {
                        "type": "string",
                        "description": "API 基址；省略时使用该平台类型的官方预设"
                    },
                    "web_url": {
                        "type": "string",
                        "description": "网页访问地址；省略时使用该平台类型的官方预设"
                    },
                    "username": {
                        "type": "string",
                        "description": "认证用户名；省略为空串"
                    },
                    "team_prefix": {
                        "type": "string",
                        "description": "团队前缀（Codeup 专用）；其他平台忽略"
                    },
                    "web_token": {
                        "type": "string",
                        "description": "网页令牌（AtomGit 推送镜像需要）；省略为空串"
                    },
                    "org_map": {
                        "type": "array",
                        "description": "组织名映射规则；整体保存",
                        "items": {
                            "type": "object",
                            "properties": {
                                "from": {"type": "string"},
                                "to": {"type": "string"}
                            },
                            "required": ["from", "to"]
                        }
                    }
                },
                "required": ["name", "platform_type", "token"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: false,
            },
        ),
        tool_def(
            "delete_platform",
            "删除指定平台条目并清理其仓库缓存（不可逆）。必须传入 confirm=true 才会执行；缺少确认时不删除任何数据。",
            json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "平台 id"
                    },
                    "confirm": {
                        "type": "boolean",
                        "description": "破坏性操作确认，必须为 true 才会执行删除"
                    }
                },
                "required": ["id", "confirm"]
            }),
            Annotation {
                read_only: false,
                idempotent: false,
                destructive: true,
            },
        ),
    ]
}

/// 工具注解三项（与真实行为一致）。
struct Annotation {
    read_only: bool,
    idempotent: bool,
    destructive: bool,
}

fn tool_def(name: &str, description: &str, input_schema: Value, ann: Annotation) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
        "annotations": {
            "readOnlyHint": ann.read_only,
            "idempotentHint": ann.idempotent,
            "destructiveHint": ann.destructive,
        }
    })
}

fn empty_schema() -> Value {
    json!({"type": "object", "properties": {}})
}

/// `tools/call` 处理：未知工具名返回 JSON-RPC `-32602`，业务/参数错误返回工具结果
/// `isError: true`。
pub async fn handle_tools_call(state: &SharedState, params: &Value) -> Result<Value, RpcError> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(RpcError::new(
            INVALID_PARAMS,
            "tools/call 缺少工具名称 name",
        ));
    };
    if !TOOL_NAMES.contains(&name) {
        return Err(RpcError::new(INVALID_PARAMS, format!("未知工具：{name}")));
    }
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v) => v.clone(),
    };
    Ok(match dispatch_tool(state, name, &arguments).await {
        Ok(data) => tool_success(data),
        Err(message) => tool_error(message),
    })
}

/// 构造工具成功结果：文本为 pretty JSON，对象/数组同时给 `structuredContent`。
fn tool_success(data: Value) -> Value {
    let pretty = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
    let mut result = json!({
        "content": [{"type": "text", "text": pretty}],
    });
    if data.is_object() || data.is_array() {
        result["structuredContent"] = data;
    }
    result
}

/// 构造工具错误结果（`isError: true` 与中文原因）。
fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("错误：{}", message.into())}],
        "isError": true,
    })
}

/// 工具分发（工具名已由 [`handle_tools_call`] 校验）。
async fn dispatch_tool(
    state: &SharedState,
    name: &str,
    arguments: &Value,
) -> Result<Value, String> {
    match name {
        "list_platforms" => tool_list_platforms(state),
        "list_repos" => tool_list_repos(state, arguments).await,
        "get_repo_details" => tool_get_repo_details(state, arguments).await,
        "get_settings" => tool_get_settings(state),
        "update_repo" => tool_update_repo(state, arguments).await,
        "create_repo" => tool_create_repo(state, arguments).await,
        "delete_repo" => tool_delete_repo(state, arguments).await,
        "transfer_repo" => tool_transfer_repo(state, arguments).await,
        "list_mirrors" => tool_list_mirrors(state, arguments).await,
        "add_mirror" => tool_add_mirror(state, arguments).await,
        "remove_mirror" => tool_remove_mirror(state, arguments).await,
        "update_settings" => tool_update_settings(state, arguments).await,
        "update_platform" => tool_update_platform(state, arguments).await,
        "create_platform" => tool_create_platform(state, arguments).await,
        "delete_platform" => tool_delete_platform(state, arguments).await,
        other => Err(format!("未知工具：{other}")),
    }
}

// ===== 参数解析辅助（中文错误文案） =====

fn require_object(arguments: &Value) -> Result<&Map<String, Value>, String> {
    arguments
        .as_object()
        .ok_or_else(|| "arguments 必须是 JSON 对象".to_string())
}

fn required_str(map: &Map<String, Value>, key: &str) -> Result<String, String> {
    match map.get(key) {
        None | Some(Value::Null) => Err(format!("缺少必填参数 {key}")),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        Some(Value::String(_)) => Err(format!("参数 {key} 不能为空")),
        Some(_) => Err(format!("参数 {key} 必须是字符串")),
    }
}

fn optional_str(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("参数 {key} 必须是字符串")),
    }
}

/// 可选平台 id：缺失、null 或空白串都视为「使用当前选中平台」。
fn optional_platform_id(map: &Map<String, Value>) -> Result<Option<String>, String> {
    Ok(optional_str(map, "platform_id")?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()))
}

fn required_bool(map: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match map.get(key) {
        None | Some(Value::Null) => Err(format!("缺少必填参数 {key}")),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("参数 {key} 必须是布尔值")),
    }
}

fn optional_bool(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("参数 {key} 必须是布尔值")),
    }
}

fn required_u64(map: &Map<String, Value>, key: &str) -> Result<u64, String> {
    match map.get(key) {
        None | Some(Value::Null) => Err(format!("缺少必填参数 {key}")),
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| format!("参数 {key} 必须是非负整数")),
        Some(_) => Err(format!("参数 {key} 必须是整数")),
    }
}

fn to_json<T: serde::Serialize>(value: &T, what: &str) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| format!("序列化{what}失败：{e}"))
}

/// 更新仓库时的可选文本字段：缺失、null 或空白串都归一为 `None`（清空）。
fn optional_clearable_str(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    Ok(optional_str(map, key)?.filter(|s| !s.trim().is_empty()))
}

// ===== 工具实现 =====

/// `list_platforms`：脱敏平台视图 + 当前选中平台。
fn tool_list_platforms(state: &SharedState) -> Result<Value, String> {
    let (platforms, selected) = {
        let holder = lock(&state.holder);
        let platforms: Vec<PlatformView> = holder
            .config
            .platforms
            .iter()
            .map(PlatformView::from)
            .collect();
        (platforms, holder.selected_platform_id.clone())
    };
    Ok(json!({
        "platforms": to_json(&platforms, "平台列表")?,
        "selected_platform_id": selected,
    }))
}

/// `list_repos`：默认读缓存（零网络）；`refresh=true` 调共享执行函数实时拉取。
async fn tool_list_repos(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = optional_platform_id(map)?;
    let refresh = optional_bool(map, "refresh", false)?;
    let entry = tasks::source_context_for(state, platform_id.as_deref())?;
    let repos = if refresh {
        tasks::execute_refresh_repos(state, Some(&entry.id)).await?
    } else {
        let repos = {
            let holder = lock(&state.holder);
            holder
                .repos_cache
                .get(&entry.id)
                .cloned()
                .unwrap_or_default()
        };
        sanitize_repos(&repos)
    };
    Ok(json!({
        "platform_id": entry.id,
        "platform_name": entry.name,
        "repos": to_json(&repos, "仓库列表")?,
    }))
}

/// `get_repo_details`：实时拉取详情。
async fn tool_get_repo_details(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let name = required_str(map, "name")?;
    let details =
        tasks::execute_fetch_details(state, platform_id.as_deref(), &owner, &name).await?;
    to_json(&details, "仓库详情")
}

/// `get_settings`：当前全局设置。
fn tool_get_settings(state: &SharedState) -> Result<Value, String> {
    let timeout = {
        let holder = lock(&state.holder);
        holder.config.request_timeout_secs
    };
    Ok(json!({ "request_timeout_secs": timeout }))
}

/// `update_repo`：推送元数据并返回最新详情。
async fn tool_update_repo(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let name = required_str(map, "name")?;
    let private = required_bool(map, "private")?;
    let update = RepoMetadataUpdate {
        description: optional_clearable_str(map, "description")?,
        website: optional_clearable_str(map, "website")?,
        private,
    };
    let details =
        tasks::execute_update_repo(state, platform_id.as_deref(), &owner, &name, update).await?;
    to_json(&details, "仓库详情")
}

/// `create_repo`：在目标平台创建仓库（不自动设置镜像）。
async fn tool_create_repo(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = required_str(map, "platform_id")?;
    let path = required_str(map, "path")?;
    let private = optional_bool(map, "private", false)?;
    let description = optional_str(map, "description")?.unwrap_or_default();
    let outcome =
        tasks::execute_create_target_repo(state, &platform_id, &path, private, &description)
            .await?;
    Ok(json!({
        "platform_id": outcome.platform_id,
        "platform_name": outcome.platform_name,
        "path": outcome.path,
        "owner": outcome.owner,
        "repo_name": outcome.repo_name,
    }))
}

/// `delete_repo`：必须 `confirm=true`；与 Web 端共享 `repo_deleting` 互斥。
async fn tool_delete_repo(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let confirm = optional_bool(map, "confirm", false)?;
    if !confirm {
        return Err("删除仓库是不可逆操作，需显式传入 confirm=true 确认".to_string());
    }
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let name = required_str(map, "name")?;
    tasks::try_begin_delete(state)?;
    tasks::execute_delete_repo(state, platform_id.as_deref(), &owner, &name).await?;
    Ok(json!({
        "deleted": true,
        "owner": owner,
        "name": name,
    }))
}

/// `transfer_repo`：必须 `confirm=true`；与 Web 端共享 `repo_transferring` / `repo_deleting` 互斥。
async fn tool_transfer_repo(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let confirm = optional_bool(map, "confirm", false)?;
    if !confirm {
        return Err("迁移仓库会改变仓库归属，需显式传入 confirm=true 确认".to_string());
    }
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let name = required_str(map, "name")?;
    let new_owner = required_str(map, "new_owner")?;
    let target = crate::providers::validate_transfer_target(&owner, &new_owner)
        .map_err(|e| format!("迁移仓库 {owner}/{name} 失败：{e}"))?;
    let entry = tasks::source_context_for(state, platform_id.as_deref())?;
    tasks::try_begin_transfer(state)?;
    tasks::execute_transfer_repo(state, Some(&entry.id), &owner, &name, &target).await?;
    Ok(json!({
        "transferred": true,
        "platform_id": entry.id,
        "platform_name": entry.name,
        "owner": owner,
        "name": name,
        "new_owner": target,
        "new_full_name": format!("{target}/{name}"),
    }))
}

/// `list_mirrors`：拉取脱敏镜像列表。
async fn tool_list_mirrors(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let repo_path = required_str(map, "repo_path")?;
    let entry = tasks::source_context_for(state, platform_id.as_deref())?;
    let mirrors = tasks::execute_list_mirrors(
        state,
        Some(&entry.id),
        &owner,
        &repo_path,
        MirrorRefreshSource::List,
    )
    .await?;
    Ok(json!({
        "platform_id": entry.id,
        "platform_name": entry.name,
        "owner": owner,
        "repo_path": repo_path,
        "mirrors": to_json(&mirrors, "镜像列表")?,
    }))
}

/// `add_mirror`：复用全部前置校验与共享执行路径；结果脱敏。
async fn tool_add_mirror(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let repo_path = required_str(map, "repo_path")?;
    let target_platform_id = required_str(map, "target_platform_id")?;
    let target_path = required_str(map, "target_path")?;
    let outcome = tasks::execute_add_mirror(
        state,
        platform_id.as_deref(),
        &target_platform_id,
        &target_path,
        &owner,
        &repo_path,
    )
    .await?;
    Ok(json!({
        "message": outcome.message,
        "mirrors": to_json(&outcome.mirrors, "镜像列表")?,
    }))
}

/// `remove_mirror`：按镜像引用移除并返回最新脱敏列表。
async fn tool_remove_mirror(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let platform_id = optional_platform_id(map)?;
    let owner = required_str(map, "owner")?;
    let repo_path = required_str(map, "repo_path")?;
    let mirror_ref = required_str(map, "mirror_ref")?;
    let outcome = tasks::execute_remove_mirror(
        state,
        platform_id.as_deref(),
        &mirror_ref,
        &owner,
        &repo_path,
    )
    .await?;
    Ok(json!({
        "message": outcome.message,
        "mirrors": to_json(&outcome.mirrors, "镜像列表")?,
    }))
}

/// `update_settings`：校验 1–600、立即生效并落库。
async fn tool_update_settings(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let secs = required_u64(map, "request_timeout_secs")?;
    if let Some(err) = crate::models::request_timeout_secs_error(secs) {
        return Err(err);
    }
    {
        let mut holder = lock(&state.holder);
        holder.config.request_timeout_secs = secs;
    }
    crate::providers::set_request_timeout_secs(secs);
    if let Err(e) =
        crate::db::settings::set(&state.db, "request_timeout_secs", &secs.to_string()).await
    {
        return Err(format!("保存设置失败：{e:#}"));
    }
    tracing::info!(timeout = secs, "全局请求超时已更新（MCP）");
    Ok(json!({ "request_timeout_secs": secs }))
}

/// `update_platform`：部分更新平台信息（含 token / web_token），复用 Web 端共享执行函数；
/// 锁内取快照作为默认值，drop 守卫后再 await 落库；仅输出脱敏平台视图。
async fn tool_update_platform(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let id = required_str(map, "id")?;
    let existing = {
        let holder = lock(&state.holder);
        holder
            .config
            .platforms
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| "平台不存在".to_string())?
    };
    let draft = crate::commands::PlatformDraft {
        id: Some(existing.id.clone()),
        name: optional_str(map, "name")?.unwrap_or(existing.name),
        platform_type: existing.platform_type,
        base_url: existing.base_url,
        web_url: optional_str(map, "web_url")?.unwrap_or(existing.web_url),
        username: optional_str(map, "username")?.unwrap_or(existing.username),
        team_prefix: optional_str(map, "team_prefix")?.unwrap_or(existing.team_prefix),
        token: optional_str(map, "token")?.unwrap_or_default(),
        web_token: optional_str(map, "web_token")?.unwrap_or_default(),
        org_map: match map.get("org_map") {
            None | Some(Value::Null) => existing.org_map,
            Some(v) => {
                serde_json::from_value(v.clone()).map_err(|e| format!("参数 org_map 无效：{e}"))?
            }
        },
    };
    let entry = tasks::execute_save_platform(state, &draft).await?;
    to_json(&crate::commands::PlatformView::from(&entry), "平台视图")
}

/// `create_platform`：新增平台条目，复用 `execute_save_platform`；仅输出脱敏视图。
async fn tool_create_platform(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let name = required_str(map, "name")?;
    let platform_type_str = required_str(map, "platform_type")?;
    let platform_type: PlatformType = serde_json::from_value(json!(platform_type_str))
        .map_err(|_| format!("未知平台类型：{platform_type_str}"))?;
    let token = required_str(map, "token")?;
    let preset = crate::logic::platform_url_preset(platform_type);
    let base_url = match optional_str(map, "base_url")? {
        Some(v) => v,
        None => preset.api.to_string(),
    };
    let web_url = match optional_str(map, "web_url")? {
        Some(v) => v,
        None => preset.web.to_string(),
    };
    let org_map = match map.get("org_map") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => {
            serde_json::from_value(v.clone()).map_err(|e| format!("参数 org_map 无效：{e}"))?
        }
    };
    let draft = crate::commands::PlatformDraft {
        id: None,
        name,
        platform_type,
        base_url,
        web_url,
        username: optional_str(map, "username")?.unwrap_or_default(),
        team_prefix: optional_str(map, "team_prefix")?.unwrap_or_default(),
        token,
        web_token: optional_str(map, "web_token")?.unwrap_or_default(),
        org_map,
    };
    let entry = tasks::execute_save_platform(state, &draft).await?;
    to_json(&crate::commands::PlatformView::from(&entry), "平台视图")
}

/// `delete_platform`：必须 `confirm=true`；与 Web 端共用 `execute_delete_platform`。
async fn tool_delete_platform(state: &SharedState, arguments: &Value) -> Result<Value, String> {
    let map = require_object(arguments)?;
    let confirm = optional_bool(map, "confirm", false)?;
    if !confirm {
        return Err("删除平台会移除平台配置与仓库缓存，需显式传入 confirm=true 确认".to_string());
    }
    let id = required_str(map, "id")?;
    tasks::execute_delete_platform(state, &id).await?;
    Ok(json!({
        "deleted": true,
        "id": id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::models::{PlatformEntry, PlatformType, PushMirrorInfo, RepoSummary};
    use crate::web::test_support::test_state as base_test_state;

    const TOKEN: &str = "PLATFORM-SECRET-1234";
    const WEB_TOKEN: &str = "WEB-SECRET-5678";

    fn gitea_platform(id: &str, base_url: &str) -> PlatformEntry {
        let mut p = PlatformEntry::new(id, "alice", base_url, "", TOKEN, PlatformType::Gitea);
        p.id = id.to_string();
        p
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

    fn mirror(id: i64, url: &str) -> PushMirrorInfo {
        PushMirrorInfo {
            id,
            url: url.into(),
            force: true,
            is_private: false,
            number_of_failures: 0,
            created_at: None,
            last_update_at: None,
            remote_name: Some("origin".into()),
        }
    }

    async fn test_state(
        platforms: Vec<PlatformEntry>,
        selected: Option<&str>,
        repos: Vec<(String, Vec<RepoSummary>)>,
    ) -> SharedState {
        let state = base_test_state().await;
        {
            let mut holder = lock(&state.holder);
            holder.config.platforms = platforms;
            holder.selected_platform_id = selected.map(str::to_string);
            holder.repos_cache = repos.into_iter().collect();
        }
        state
    }

    fn call_result_text(result: &Value) -> String {
        result["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    fn assert_tool_error(result: &Value, needle: &str) {
        assert_eq!(result["isError"], true, "应为工具错误：{result}");
        let text = call_result_text(result);
        assert!(text.contains(needle), "错误文案应含「{needle}」：{text}");
    }

    #[test]
    fn tool_definitions_cover_all_names_and_annotations() {
        let defs = tool_definitions();
        assert_eq!(defs.len(), TOOL_NAMES.len());
        for name in TOOL_NAMES {
            let def = defs
                .iter()
                .find(|d| d["name"] == *name)
                .unwrap_or_else(|| panic!("缺少工具定义 {name}"));
            assert!(
                def["description"].as_str().is_some_and(|s| !s.is_empty()),
                "{name} 描述不能为空"
            );
            assert_eq!(def["inputSchema"]["type"], "object", "{name} schema 类型");
            assert!(def["inputSchema"]["properties"].is_object());
            let ann = &def["annotations"];
            for key in ["readOnlyHint", "idempotentHint", "destructiveHint"] {
                assert!(ann[key].is_boolean(), "{name} 缺少布尔注解 {key}");
            }
        }
        let get = |name: &str| defs.iter().find(|d| d["name"] == name).unwrap();
        for name in [
            "list_platforms",
            "list_repos",
            "get_repo_details",
            "get_settings",
            "list_mirrors",
        ] {
            assert_eq!(
                get(name)["annotations"]["readOnlyHint"],
                true,
                "{name} 应只读"
            );
            assert_eq!(get(name)["annotations"]["destructiveHint"], false);
        }
        for name in [
            "delete_repo",
            "transfer_repo",
            "remove_mirror",
            "delete_platform",
        ] {
            assert_eq!(
                get(name)["annotations"]["destructiveHint"],
                true,
                "{name} 应为破坏性"
            );
            assert_eq!(get(name)["annotations"]["readOnlyHint"], false);
        }
        for name in ["update_repo", "update_settings", "update_platform"] {
            assert_eq!(
                get(name)["annotations"]["idempotentHint"],
                true,
                "{name} 应幂等"
            );
        }
        for name in [
            "create_repo",
            "transfer_repo",
            "add_mirror",
            "create_platform",
            "delete_platform",
        ] {
            assert_eq!(
                get(name)["annotations"]["idempotentHint"],
                false,
                "{name} 应非幂等"
            );
        }
    }

    #[tokio::test]
    async fn list_platforms_masks_tokens_and_marks_selected() {
        let mut atomgit = PlatformEntry::new(
            "p1",
            "alice",
            "https://api.atomgit.com/api/v5",
            "https://atomgit.com",
            TOKEN,
            PlatformType::AtomGit,
        );
        atomgit.id = "p1".into();
        atomgit.web_token = WEB_TOKEN.to_string();
        let state = test_state(vec![atomgit], Some("p1"), vec![]).await;
        let result = handle_tools_call(&state, &json!({"name": "list_platforms", "arguments": {}}))
            .await
            .expect("应成功");
        assert!(result.get("isError").is_none());
        let text = call_result_text(&result);
        assert!(!text.contains(TOKEN), "不得包含明文平台令牌：{text}");
        assert!(!text.contains(WEB_TOKEN), "不得包含明文网页令牌：{text}");
        assert!(text.contains("****1234"), "应展示脱敏令牌：{text}");
        let structured = &result["structuredContent"];
        assert_eq!(structured["selected_platform_id"], "p1");
        assert_eq!(structured["platforms"][0]["id"], "p1");
        assert_eq!(structured["platforms"][0]["has_web_token"], true);
        assert!(!text.contains("\"token\""), "不得出现 token 明文字段");
    }

    #[tokio::test]
    async fn list_repos_reads_cache_without_network_and_sanitizes_mirrors() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let mut cached = repo_summary(
            "alice",
            "demo",
            vec![mirror(
                1,
                &format!("https://alice:{TOKEN}@git.example.com/alice/demo.git"),
            )],
        );
        cached.description = Some("缓存描述".into());
        let state = test_state(
            vec![platform],
            Some("p1"),
            vec![("p1".into(), vec![cached])],
        )
        .await;

        let result = handle_tools_call(&state, &json!({"name": "list_repos", "arguments": {}}))
            .await
            .unwrap();
        assert!(result.get("isError").is_none());
        let text = call_result_text(&result);
        assert!(!text.contains(TOKEN), "镜像 URL 凭据应被剥除：{text}");
        let structured = &result["structuredContent"];
        assert_eq!(structured["platform_id"], "p1");
        assert_eq!(structured["repos"][0]["full_name"], "alice/demo");
        assert_eq!(structured["repos"][0]["description"], "缓存描述");
        no_request.assert_async().await;
    }

    #[tokio::test]
    async fn list_repos_explicit_platform_does_not_change_selection() {
        let server = mockito::Server::new_async().await;
        let p1 = gitea_platform("p1", &server.url());
        let p2 = gitea_platform("p2", &server.url());
        let state = test_state(
            vec![p1, p2],
            Some("p1"),
            vec![("p2".into(), vec![repo_summary("bob", "other", vec![])])],
        )
        .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "list_repos", "arguments": {"platform_id": "p2"}}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none());
        assert_eq!(
            result["structuredContent"]["repos"][0]["full_name"],
            "bob/other"
        );
        assert_eq!(
            lock(&state.holder).selected_platform_id.as_deref(),
            Some("p1"),
            "显式 platform_id 不得改变选中态"
        );
    }

    #[tokio::test]
    async fn list_repos_refresh_fetches_and_updates_cache() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&limit=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"[{"name":"fresh","full_name":"alice/fresh","owner":{"login":"alice"},"permissions":{"admin":true},"description":"新仓库","private":false,"updated_at":"2026-01-02T03:04:05Z"}]"#)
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
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;
        let mut rx = state.hub.subscribe();

        let result = handle_tools_call(
            &state,
            &json!({"name": "list_repos", "arguments": {"refresh": true}}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(
            result["structuredContent"]["repos"][0]["full_name"],
            "alice/fresh"
        );
        page1.assert_async().await;
        page2.assert_async().await;
        // 缓存已更新且推送了 repos-loaded 事件。
        let cached = lock(&state.holder).repos_cache["p1"][0].clone();
        assert_eq!(cached.name, "fresh");
        let mut got_event = false;
        while let Ok(msg) = rx.try_recv() {
            if msg.starts_with("repos-loaded|") {
                got_event = true;
            }
        }
        assert!(got_event, "应推送 repos-loaded 事件");
    }

    #[tokio::test]
    async fn list_repos_default_requires_selected_platform() {
        let state = test_state(vec![], None, vec![]).await;
        let result = handle_tools_call(&state, &json!({"name": "list_repos", "arguments": {}}))
            .await
            .unwrap();
        assert_tool_error(&result, "请先在左侧选择源平台");
    }

    #[tokio::test]
    async fn get_repo_details_and_get_settings() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v1/repos/alice/demo")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"name":"demo","full_name":"alice/demo","owner":{"login":"alice"},"description":"详情描述","website":"https://example.com","private":true,"default_branch":"main","html_url":"https://git.example.com/alice/demo","updated_at":"2026-01-02T03:04:05Z"}"#)
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        let result = handle_tools_call(
            &state,
            &json!({"name": "get_repo_details", "arguments": {"owner": "alice", "name": "demo"}}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(result["structuredContent"]["description"], "详情描述");
        assert_eq!(result["structuredContent"]["default_branch"], "main");
        mock.assert_async().await;

        let settings = handle_tools_call(&state, &json!({"name": "get_settings", "arguments": {}}))
            .await
            .unwrap();
        assert_eq!(
            settings["structuredContent"]["request_timeout_secs"],
            crate::models::DEFAULT_REQUEST_TIMEOUT_SECS
        );
    }

    #[tokio::test]
    async fn get_repo_details_missing_or_bad_params_return_tool_error_without_request() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        let missing = handle_tools_call(
            &state,
            &json!({"name": "get_repo_details", "arguments": {"owner": "alice"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&missing, "缺少必填参数 name");

        let bad_type = handle_tools_call(
            &state,
            &json!({"name": "get_repo_details", "arguments": {"owner": 123, "name": "demo"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&bad_type, "参数 owner 必须是字符串");

        let bad_args = handle_tools_call(
            &state,
            &json!({"name": "get_repo_details", "arguments": "oops"}),
        )
        .await
        .unwrap();
        assert_tool_error(&bad_args, "arguments 必须是 JSON 对象");
        no_request.assert_async().await;
    }

    #[tokio::test]
    async fn unknown_tool_is_jsonrpc_invalid_params() {
        let state = test_state(vec![], None, vec![]).await;
        let err = handle_tools_call(&state, &json!({"name": "no_such_tool", "arguments": {}}))
            .await
            .expect_err("未知工具应返回 JSON-RPC 错误");
        assert_eq!(err.code, INVALID_PARAMS);
        assert!(err.message.contains("未知工具"));
    }

    #[tokio::test]
    async fn update_repo_pushes_metadata_and_syncs_cache() {
        let mut server = mockito::Server::new_async().await;
        let patch = server
            .mock("PATCH", "/api/v1/repos/alice/demo")
            .match_body(mockito::Matcher::PartialJson(json!({
                "description": "新描述",
                "website": "https://example.com",
                "private": true,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        let detail = server
            .mock("GET", "/api/v1/repos/alice/demo")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"name":"demo","full_name":"alice/demo","owner":{"login":"alice"},"description":"新描述","website":"https://example.com","private":true,"updated_at":"2026-01-03T00:00:00Z"}"#)
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![platform],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", vec![])])],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let result = handle_tools_call(
            &state,
            &json!({"name": "update_repo", "arguments": {
                "owner": "alice",
                "name": "demo",
                "description": "新描述",
                "website": "https://example.com",
                "private": true
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(result["structuredContent"]["description"], "新描述");
        assert_eq!(result["structuredContent"]["private"], true);
        patch.assert_async().await;
        detail.assert_async().await;

        {
            let holder = lock(&state.holder);
            assert_eq!(
                holder.repos_cache["p1"][0].description.as_deref(),
                Some("新描述")
            );
            assert!(holder.repos_cache["p1"][0].private);
        }
        let stored = state.cache.load_all().await.unwrap();
        assert_eq!(
            stored["p1"][0].description.as_deref(),
            Some("新描述"),
            "数据库缓存应同步更新"
        );
        let mut got_updated = false;
        while let Ok(msg) = rx.try_recv() {
            if msg.starts_with("repo-updated|") {
                got_updated = true;
            }
        }
        assert!(got_updated, "应推送 repo-updated 事件");
    }

    #[tokio::test]
    async fn update_repo_empty_strings_clear_fields() {
        let mut server = mockito::Server::new_async().await;
        let patch = server
            .mock("PATCH", "/api/v1/repos/alice/demo")
            .match_body(mockito::Matcher::PartialJson(json!({
                "description": null,
                "website": null,
                "private": false,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/repos/alice/demo")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"name":"demo","full_name":"alice/demo","owner":{"login":"alice"},"description":null,"website":null,"private":false}"#)
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "update_repo", "arguments": {
                "owner": "alice",
                "name": "demo",
                "description": "",
                "private": false
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        patch.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_uses_target_path_and_carries_description() {
        let mut server = mockito::Server::new_async().await;
        // owner 为组织（非令牌用户 alice）：走 orgs 端点。
        server
            .mock("GET", "/api/v1/user")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"login":"alice"}"#)
            .expect(1)
            .create_async()
            .await;
        let create = server
            .mock("POST", "/api/v1/orgs/acme/repos")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "newrepo",
                "private": true,
                "auto_init": false,
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        // 不应自动设置镜像：任何 push_mirrors 请求都算失败。
        let no_mirror = server
            .mock("POST", mockito::Matcher::Regex("push_mirrors".into()))
            .expect(0)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], None, vec![]).await;

        let result = handle_tools_call(
            &state,
            &json!({"name": "create_repo", "arguments": {
                "platform_id": "p1",
                "path": "acme/newrepo",
                "private": true,
                "description": "源仓库描述"
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        let structured = &result["structuredContent"];
        assert_eq!(structured["platform_id"], "p1");
        assert_eq!(structured["owner"], "acme");
        assert_eq!(structured["repo_name"], "newrepo");
        assert_eq!(structured["path"], "acme/newrepo");
        create.assert_async().await;
        no_mirror.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_unknown_platform_is_tool_error() {
        let state = test_state(vec![], None, vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "create_repo", "arguments": {"platform_id": "nope", "path": "a/b"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "目标平台不存在");
    }

    #[tokio::test]
    async fn delete_repo_requires_confirm_without_request() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("DELETE", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        // 缺少 confirm。
        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_repo", "arguments": {"owner": "alice", "name": "demo"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "confirm=true");

        // confirm=false。
        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_repo", "arguments": {"owner": "alice", "name": "demo", "confirm": false}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "confirm=true");

        // confirm 类型错误。
        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_repo", "arguments": {"owner": "alice", "name": "demo", "confirm": "yes"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "参数 confirm 必须是布尔值");

        no_request.assert_async().await;
        assert!(
            !lock(&state.holder).repo_deleting,
            "未执行时不得置位互斥标志"
        );
    }

    #[tokio::test]
    async fn delete_repo_confirmed_deletes_and_updates_cache() {
        let mut server = mockito::Server::new_async().await;
        let delete = server
            .mock("DELETE", "/api/v1/repos/alice/demo")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![platform],
            Some("p1"),
            vec![(
                "p1".into(),
                vec![
                    repo_summary("alice", "demo", vec![]),
                    repo_summary("alice", "keep", vec![]),
                ],
            )],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_repo", "arguments": {
                "owner": "alice", "name": "demo", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(result["structuredContent"]["deleted"], true);
        delete.assert_async().await;
        {
            let holder = lock(&state.holder);
            assert!(!holder.repo_deleting, "完成后应复位互斥标志");
            let names: Vec<&str> = holder.repos_cache["p1"]
                .iter()
                .map(|r| r.name.as_str())
                .collect();
            assert_eq!(names, vec!["keep"]);
        }
        let stored = state.cache.load_all().await.unwrap();
        assert_eq!(stored["p1"].len(), 1, "缓存落库应移除已删仓库");
        let mut got_deleted = false;
        while let Ok(msg) = rx.try_recv() {
            if msg.starts_with("repo-deleted|") {
                got_deleted = true;
            }
        }
        assert!(got_deleted, "应推送 repo-deleted 事件");
    }

    #[tokio::test]
    async fn delete_repo_mutex_rejects_and_failure_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        // 互斥：已有删除执行中 → 拒绝且不发起请求。
        lock(&state.holder).repo_deleting = true;
        let no_request = server
            .mock("DELETE", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_repo", "arguments": {
                "owner": "alice", "name": "demo", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "仓库删除进行中");
        no_request.assert_async().await;
        assert!(lock(&state.holder).repo_deleting, "拒绝时不应改动既有标志");

        // 失败出口复位标志。
        lock(&state.holder).repo_deleting = false;
        server
            .mock("DELETE", "/api/v1/repos/alice/demo")
            .with_status(500)
            .with_body("boom")
            .expect(1)
            .create_async()
            .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_repo", "arguments": {
                "owner": "alice", "name": "demo", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "删除仓库 alice/demo 失败");
        assert!(!lock(&state.holder).repo_deleting, "失败出口应复位标志");
    }

    #[tokio::test]
    async fn transfer_repo_requires_confirm_without_request() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("POST", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        // 缺少 confirm。
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "acme"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "confirm=true");

        // confirm=false。
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "acme", "confirm": false
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "confirm=true");

        // confirm 类型错误。
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "acme", "confirm": "yes"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "参数 confirm 必须是布尔值");

        no_request.assert_async().await;
        assert!(
            !lock(&state.holder).repo_transferring,
            "未执行时不得置位互斥标志"
        );
    }

    #[tokio::test]
    async fn transfer_repo_confirmed_transfers_and_updates_cache() {
        let mut server = mockito::Server::new_async().await;
        let transfer = server
            .mock("POST", "/api/v1/repos/alice/demo/transfer")
            .match_body(mockito::Matcher::Json(json!({"new_owner": "acme"})))
            .with_status(202)
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![platform],
            Some("p1"),
            vec![(
                "p1".into(),
                vec![
                    repo_summary("alice", "demo", vec![]),
                    repo_summary("alice", "keep", vec![]),
                ],
            )],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": " acme ", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        let structured = &result["structuredContent"];
        assert_eq!(structured["transferred"], true);
        assert_eq!(structured["platform_id"], "p1");
        assert_eq!(structured["new_owner"], "acme");
        assert_eq!(structured["new_full_name"], "acme/demo");
        transfer.assert_async().await;
        {
            let holder = lock(&state.holder);
            assert!(!holder.repo_transferring, "完成后应复位互斥标志");
            let moved = holder.repos_cache["p1"]
                .iter()
                .find(|r| r.name == "demo")
                .expect("迁移行应仍在缓存");
            assert_eq!(moved.owner, "acme");
            assert_eq!(moved.full_name, "acme/demo");
            assert!(moved.web_url.is_none());
        }
        let stored = state.cache.load_all().await.unwrap();
        assert_eq!(stored["p1"].len(), 2, "缓存落库应保留两行");
        let mut got_transferred = false;
        while let Ok(msg) = rx.try_recv() {
            if msg.starts_with("repo-transferred|") {
                got_transferred = true;
            }
        }
        assert!(got_transferred, "应推送 repo-transferred 事件");
    }

    #[tokio::test]
    async fn transfer_repo_mutex_rejects_and_failure_resets_flag() {
        let mut server = mockito::Server::new_async().await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        // 互斥：已有迁移执行中 → 拒绝且不发起请求。
        lock(&state.holder).repo_transferring = true;
        let no_request = server
            .mock("POST", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "acme", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "仓库迁移进行中");
        no_request.assert_async().await;
        assert!(
            lock(&state.holder).repo_transferring,
            "拒绝时不应改动既有标志"
        );

        // 互斥：删除进行中 → 拒绝。
        lock(&state.holder).repo_transferring = false;
        lock(&state.holder).repo_deleting = true;
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "acme", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "仓库删除进行中");
        assert!(
            !lock(&state.holder).repo_transferring,
            "拒绝时不得置位迁移标志"
        );
        lock(&state.holder).repo_deleting = false;

        // 失败出口复位标志。
        server
            .mock("POST", "/api/v1/repos/alice/demo/transfer")
            .with_status(500)
            .with_body("boom")
            .expect(1)
            .create_async()
            .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "acme", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "迁移仓库 alice/demo 失败");
        assert!(!lock(&state.holder).repo_transferring, "失败出口应复位标志");
    }

    #[tokio::test]
    async fn transfer_repo_invalid_target_rejects_without_request() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("POST", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "transfer_repo", "arguments": {
                "owner": "alice", "name": "demo", "new_owner": "Alice", "confirm": true
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "目标归属与当前归属相同");
        no_request.assert_async().await;
        assert!(
            !lock(&state.holder).repo_transferring,
            "校验失败不得置位互斥标志"
        );
    }

    #[tokio::test]
    async fn list_mirrors_unsupported_platform_is_tool_error_without_request() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let mut github = PlatformEntry::new(
            "gh",
            "alice",
            server.url(),
            "https://github.com",
            TOKEN,
            PlatformType::GitHub,
        );
        github.id = "gh".into();
        let state = test_state(vec![github], Some("gh"), vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "list_mirrors", "arguments": {"owner": "alice", "repo_path": "demo"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "当前平台不支持推送镜像");
        no_request.assert_async().await;
    }

    #[tokio::test]
    async fn list_mirrors_sanitizes_credentials_and_updates_cache() {
        let mut server = mockito::Server::new_async().await;
        let list = server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"[{{"remote_name":"origin","remote_address":"https://bob:{TOKEN}@git.example.com/bob/demo.git","sync_on_commit":true,"last_error":null,"created":"2026-01-02T00:00:00Z"}}]"#
            ))
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(
            vec![platform],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", vec![])])],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let result = handle_tools_call(
            &state,
            &json!({"name": "list_mirrors", "arguments": {"owner": "alice", "repo_path": "demo"}}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        let text = call_result_text(&result);
        assert!(!text.contains(TOKEN), "镜像 URL 不得含明文凭据：{text}");
        assert!(
            result["structuredContent"]["mirrors"][0]["url"]
                .as_str()
                .unwrap()
                .contains("git.example.com/bob/demo.git")
        );
        list.assert_async().await;
        // 缓存行的 push_mirrors 回写（数据层保留原值），事件载荷脱敏。
        let cached = lock(&state.holder).repos_cache["p1"][0]
            .push_mirrors
            .clone();
        assert_eq!(cached.len(), 1);
        let mut got_event = false;
        while let Ok(msg) = rx.try_recv() {
            if msg.starts_with("mirrors-loaded|") {
                assert!(!msg.contains(TOKEN), "事件载荷不得含凭据：{msg}");
                got_event = true;
            }
        }
        assert!(got_event, "应推送 mirrors-loaded 事件");
    }

    #[tokio::test]
    async fn add_mirror_preconditions_reject_without_requests() {
        let mut server = mockito::Server::new_async().await;
        let no_request = server
            .mock("POST", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let no_list = server
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;

        // 目标平台不存在。
        let state = test_state(
            vec![gitea_platform("p1", &server.url())],
            Some("p1"),
            vec![],
        )
        .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "add_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo",
                "target_platform_id": "missing", "target_path": "bob/demo"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "目标平台不存在");

        // 目标平台用户名为空 → 凭据校验失败。
        let mut no_user = gitea_platform("p2", &server.url());
        no_user.username = "  ".into();
        let state = test_state(
            vec![gitea_platform("p1", &server.url()), no_user],
            Some("p1"),
            vec![],
        )
        .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "add_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo",
                "target_platform_id": "p2", "target_path": "bob/demo"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "未填写用户名");

        // AtomGit 源缺少网页令牌。
        let mut atomgit = PlatformEntry::new(
            "ag",
            "alice",
            server.url(),
            "https://atomgit.com",
            TOKEN,
            PlatformType::AtomGit,
        );
        atomgit.id = "ag".into();
        let state = test_state(
            vec![atomgit.clone(), gitea_platform("p2", &server.url())],
            Some("ag"),
            vec![],
        )
        .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "add_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo",
                "target_platform_id": "p2", "target_path": "bob/demo"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "网页令牌");

        // AtomGit 单仓已达 5 条上限。
        let mut atomgit_web = atomgit.clone();
        atomgit_web.web_token = WEB_TOKEN.into();
        let five = vec![
            mirror(1, "https://a/1.git"),
            mirror(2, "https://a/2.git"),
            mirror(3, "https://a/3.git"),
            mirror(4, "https://a/4.git"),
            mirror(5, "https://a/5.git"),
        ];
        let state = test_state(
            vec![atomgit_web, gitea_platform("p2", &server.url())],
            Some("ag"),
            vec![("ag".into(), vec![repo_summary("alice", "demo", five)])],
        )
        .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "add_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo",
                "target_platform_id": "p2", "target_path": "bob/demo"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "最多 5 条");

        // 互斥：已有镜像操作执行中。
        let state = test_state(
            vec![
                gitea_platform("p1", &server.url()),
                gitea_platform("p2", &server.url()),
            ],
            Some("p1"),
            vec![],
        )
        .await;
        lock(&state.holder).mirror_applying = true;
        let result = handle_tools_call(
            &state,
            &json!({"name": "add_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo",
                "target_platform_id": "p2", "target_path": "bob/demo"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "已有镜像操作执行中");
        assert!(
            lock(&state.holder).mirror_applying,
            "拒绝时不应改动既有标志"
        );

        no_request.assert_async().await;
        no_list.assert_async().await;
    }

    #[tokio::test]
    async fn add_mirror_success_sanitizes_result_and_resets_flag() {
        let mut src = mockito::Server::new_async().await;
        let target = mockito::Server::new_async().await;
        let add = src
            .mock("POST", "/api/v1/repos/alice/demo/push_mirrors")
            .match_body(mockito::Matcher::PartialJson(json!({
                "remote_username": "alice",
                "remote_password": TOKEN,
                "interval": "0",
                "sync_on_commit": true,
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        let list = src
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"[{{"remote_name":"origin","remote_address":"https://bob:{TOKEN}@git.example.com/bob/demo.git","sync_on_commit":true}}]"#
            ))
            .expect(1)
            .create_async()
            .await;
        let mut target_platform = gitea_platform("p2", &target.url());
        target_platform.name = "Target".into();
        let state = test_state(
            vec![gitea_platform("p1", &src.url()), target_platform],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", vec![])])],
        )
        .await;
        let mut rx = state.hub.subscribe();

        let result = handle_tools_call(
            &state,
            &json!({"name": "add_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo",
                "target_platform_id": "p2", "target_path": "bob/demo"
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        let text = call_result_text(&result);
        assert!(!text.contains(TOKEN), "结果不得含明文凭据：{text}");
        assert!(text.contains("已添加 Target 的推送镜像"));
        assert_eq!(
            result["structuredContent"]["mirrors"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        add.assert_async().await;
        list.assert_async().await;
        assert!(!lock(&state.holder).mirror_applying, "完成后应复位互斥标志");
        let mut got_event = false;
        while let Ok(msg) = rx.try_recv() {
            if msg.starts_with("mirrors-loaded|") {
                assert!(!msg.contains(TOKEN), "事件载荷不得含凭据：{msg}");
                got_event = true;
            }
        }
        assert!(got_event, "应推送 mirrors-loaded 事件");
    }

    #[tokio::test]
    async fn remove_mirror_success_and_mutex_and_failure_reset() {
        let mut server = mockito::Server::new_async().await;
        let delete = server
            .mock("DELETE", "/api/v1/repos/alice/demo/push_mirrors/origin")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;
        let platform = gitea_platform("p1", &server.url());
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        let result = handle_tools_call(
            &state,
            &json!({"name": "remove_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo", "mirror_ref": "origin"
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(
            result["structuredContent"]["mirrors"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        delete.assert_async().await;
        assert!(!lock(&state.holder).mirror_applying, "完成后应复位互斥标志");

        // 互斥拒绝（不发请求）。
        lock(&state.holder).mirror_applying = true;
        let result = handle_tools_call(
            &state,
            &json!({"name": "remove_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo", "mirror_ref": "origin"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "已有镜像操作执行中");
        lock(&state.holder).mirror_applying = false;

        // 失败出口复位标志。
        server
            .mock("DELETE", "/api/v1/repos/alice/demo/push_mirrors/bad")
            .with_status(500)
            .with_body("boom")
            .expect(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "remove_mirror", "arguments": {
                "owner": "alice", "repo_path": "demo", "mirror_ref": "bad"
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "删除镜像失败");
        assert!(!lock(&state.holder).mirror_applying, "失败出口应复位标志");
    }

    #[tokio::test]
    async fn update_settings_validates_range_and_persists() {
        let state = test_state(vec![], None, vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "update_settings", "arguments": {"request_timeout_secs": 120}}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(result["structuredContent"]["request_timeout_secs"], 120);
        assert_eq!(lock(&state.holder).config.request_timeout_secs, 120);
        let stored = crate::db::settings::get(&state.db, "request_timeout_secs")
            .await
            .unwrap();
        assert_eq!(stored.as_deref(), Some("120"));

        for bad in [0u64, 601] {
            let result = handle_tools_call(
                &state,
                &json!({"name": "update_settings", "arguments": {"request_timeout_secs": bad}}),
            )
            .await
            .unwrap();
            assert_tool_error(&result, "1 到 600");
            assert_eq!(
                lock(&state.holder).config.request_timeout_secs,
                120,
                "越界不得修改现有设置"
            );
        }

        // 非整数类型。
        let result = handle_tools_call(
            &state,
            &json!({"name": "update_settings", "arguments": {"request_timeout_secs": "30"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "参数 request_timeout_secs 必须是整数");

        // 重置回默认超时，避免影响同进程其他测试的全局 provider 超时。
        crate::providers::set_request_timeout_secs(crate::models::DEFAULT_REQUEST_TIMEOUT_SECS);
    }

    #[tokio::test]
    async fn update_platform_refreshes_web_token_and_persists_without_leaking() {
        let mut atomgit = PlatformEntry::new(
            "ag",
            "alice",
            "https://api.atomgit.com/api/v5",
            "https://atomgit.com",
            TOKEN,
            PlatformType::AtomGit,
        );
        atomgit.id = "ag".into();
        atomgit.name = "AtomGit".into();
        atomgit.web_token = WEB_TOKEN.to_string();
        let state = test_state(vec![atomgit], Some("ag"), vec![]).await;

        let new_web = "NEW-WEB-TOKEN-9999";
        let result = handle_tools_call(
            &state,
            &json!({"name": "update_platform", "arguments": {
                "id": "ag", "web_token": new_web
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        let text = call_result_text(&result);
        assert!(!text.contains(new_web), "结果不得含明文网页令牌：{text}");
        assert!(!text.contains(TOKEN), "结果不得含明文平台令牌：{text}");
        assert!(!text.contains(WEB_TOKEN), "结果不得含旧网页令牌：{text}");
        let view = &result["structuredContent"];
        assert_eq!(view["id"], "ag");
        assert_eq!(view["name"], "AtomGit");
        assert_eq!(view["username"], "alice");
        assert_eq!(view["has_web_token"], true);
        // masked_token 对应平台 API 令牌（未改动），网页令牌仅以 has_web_token 表示存在性。
        assert_eq!(view["masked_token"], "****1234");
        assert!(view.get("web_token").is_none(), "视图不得含 web_token 字段");
        assert!(view.get("token").is_none(), "视图不得含 token 字段");

        let in_mem = lock(&state.holder)
            .config
            .platforms
            .iter()
            .find(|p| p.id == "ag")
            .cloned()
            .unwrap();
        assert_eq!(in_mem.web_token, new_web);
        assert_eq!(in_mem.token, TOKEN, "未传 token 时应沿用原值");
        assert_eq!(in_mem.name, "AtomGit");
        let stored = crate::db::platforms::load_all(&state.db).await.unwrap();
        assert_eq!(stored[0].web_token, new_web, "新网页令牌应落库");
        assert_eq!(stored[0].token, TOKEN);
    }

    #[tokio::test]
    async fn update_platform_partial_fields_and_errors() {
        let mut atomgit = PlatformEntry::new(
            "ag",
            "alice",
            "https://api.atomgit.com/api/v5",
            "https://atomgit.com",
            TOKEN,
            PlatformType::AtomGit,
        );
        atomgit.id = "ag".into();
        atomgit.web_token = WEB_TOKEN.to_string();
        let state = test_state(vec![atomgit], None, vec![]).await;

        // 部分字段更新；令牌传空串沿用原值。
        let result = handle_tools_call(
            &state,
            &json!({"name": "update_platform", "arguments": {
                "id": "ag", "name": "AtomGit 主", "username": "bob", "token": "", "web_token": ""
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(result["structuredContent"]["name"], "AtomGit 主");
        assert_eq!(result["structuredContent"]["username"], "bob");
        assert_eq!(result["structuredContent"]["masked_token"], "****1234");
        {
            let p = lock(&state.holder).config.platforms[0].clone();
            assert_eq!(p.token, TOKEN);
            assert_eq!(p.web_token, WEB_TOKEN);
            assert_eq!(p.base_url, "https://api.atomgit.com/api/v5");
        }

        // 缺少 id、平台不存在、非法 org_map。
        let missing = handle_tools_call(
            &state,
            &json!({"name": "update_platform", "arguments": {"web_token": "X"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&missing, "缺少必填参数 id");

        let unknown = handle_tools_call(
            &state,
            &json!({"name": "update_platform", "arguments": {"id": "nope", "name": "X"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&unknown, "平台不存在");

        let bad_map = handle_tools_call(
            &state,
            &json!({"name": "update_platform", "arguments": {"id": "ag", "org_map": "bad"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&bad_map, "org_map 无效");
    }

    #[tokio::test]
    async fn create_platform_persists_masked_view_without_leaking_token() {
        let state = test_state(vec![], None, vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "create_platform", "arguments": {
                "name": "Main",
                "platform_type": "gitea",
                "base_url": "https://git.example.com/api/v1",
                "web_url": "https://git.example.com",
                "username": "alice",
                "token": TOKEN
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        let text = call_result_text(&result);
        assert!(!text.contains(TOKEN), "结果不得含明文令牌：{text}");
        assert_eq!(result["structuredContent"]["name"], "Main");
        assert_eq!(result["structuredContent"]["masked_token"], "****1234");
        assert!(result["structuredContent"].get("token").is_none());
        let view = &result["structuredContent"];
        let id = view["id"].as_str().expect("应返回平台 id").to_string();

        let in_mem = lock(&state.holder)
            .config
            .platforms
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .expect("内存应包含新平台");
        assert_eq!(in_mem.name, "Main");
        assert_eq!(in_mem.token, TOKEN);
        assert_eq!(in_mem.username, "alice");
        let stored = crate::db::platforms::load_all(&state.db)
            .await
            .expect("读取平台失败");
        assert_eq!(stored.len(), 1, "新平台应已落库");
        assert_eq!(stored[0].id, id);
        assert_eq!(stored[0].token, TOKEN);

        let listed = handle_tools_call(&state, &json!({"name": "list_platforms", "arguments": {}}))
            .await
            .unwrap();
        assert_eq!(listed["structuredContent"]["platforms"][0]["id"], id);
    }

    #[tokio::test]
    async fn create_platform_uses_official_preset_when_urls_omitted() {
        let state = test_state(vec![], None, vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "create_platform", "arguments": {
                "name": "GH",
                "platform_type": "github",
                "token": TOKEN
            }}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(
            result["structuredContent"]["base_url"],
            "https://api.github.com"
        );
        assert_eq!(result["structuredContent"]["web_url"], "https://github.com");
    }

    #[tokio::test]
    async fn create_platform_rejects_duplicate_name_without_writes() {
        let mut existing = gitea_platform("p1", "https://git.example.com/api/v1");
        existing.name = "Main".into();
        let state = test_state(vec![existing], None, vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "create_platform", "arguments": {
                "name": "Main",
                "platform_type": "gitea",
                "token": TOKEN
            }}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "已存在");
        assert_eq!(lock(&state.holder).config.platforms.len(), 1);
        let stored = crate::db::platforms::load_all(&state.db).await.unwrap();
        assert!(stored.is_empty(), "失败时不得写入数据库");
    }

    #[tokio::test]
    async fn create_platform_rejects_missing_or_invalid_params() {
        let state = test_state(vec![], None, vec![]).await;
        let cases = [
            (
                json!({"name": "A", "platform_type": "gitea"}),
                "缺少必填参数 token",
            ),
            (
                json!({"name": "A", "platform_type": "gitea", "token": "  "}),
                "参数 token 不能为空",
            ),
            (
                json!({"name": "A", "platform_type": "nope", "token": TOKEN}),
                "未知平台类型：nope",
            ),
            (
                json!({"name": "A", "platform_type": "gitea", "token": TOKEN, "base_url": ""}),
                "API 基址不能为空",
            ),
        ];
        for (args, needle) in cases {
            let result = handle_tools_call(
                &state,
                &json!({"name": "create_platform", "arguments": args}),
            )
            .await
            .unwrap();
            assert_tool_error(&result, needle);
        }
        assert!(
            lock(&state.holder).config.platforms.is_empty(),
            "失败不得创建平台"
        );
    }

    #[tokio::test]
    async fn delete_platform_requires_confirm_without_side_effects() {
        let platform = gitea_platform("p1", "https://git.example.com/api/v1");
        let state = test_state(vec![platform], Some("p1"), vec![]).await;

        let missing = handle_tools_call(
            &state,
            &json!({"name": "delete_platform", "arguments": {"id": "p1"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&missing, "confirm=true");

        let refused = handle_tools_call(
            &state,
            &json!({"name": "delete_platform", "arguments": {"id": "p1", "confirm": false}}),
        )
        .await
        .unwrap();
        assert_tool_error(&refused, "confirm=true");

        let bad_type = handle_tools_call(
            &state,
            &json!({"name": "delete_platform", "arguments": {"id": "p1", "confirm": "yes"}}),
        )
        .await
        .unwrap();
        assert_tool_error(&bad_type, "参数 confirm 必须是布尔值");

        assert_eq!(
            lock(&state.holder).config.platforms.len(),
            1,
            "未确认时不得删除平台"
        );
    }

    #[tokio::test]
    async fn delete_platform_confirmed_removes_platform_and_clears_cache() {
        let mut p1 = gitea_platform("p1", "https://git.example.com/api/v1");
        p1.name = "Main".into();
        let mut p2 = gitea_platform("p2", "https://git2.example.com/api/v1");
        p2.name = "Second".into();
        let state = test_state(vec![p1.clone(), p2.clone()], Some("p1"), vec![]).await;
        crate::db::platforms::save_all(&state.db, &[p1, p2])
            .await
            .expect("初始化平台落库失败");
        state
            .cache
            .save("p1", &[repo_summary("alice", "demo", vec![])])
            .await
            .expect("初始化缓存失败");

        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_platform", "arguments": {"id": "p1", "confirm": true}}),
        )
        .await
        .unwrap();
        assert!(result.get("isError").is_none(), "{result}");
        assert_eq!(result["structuredContent"]["deleted"], true);
        assert_eq!(result["structuredContent"]["id"], "p1");

        let ids: Vec<String> = lock(&state.holder)
            .config
            .platforms
            .iter()
            .map(|p| p.id.clone())
            .collect();
        assert_eq!(ids, vec!["p2"], "内存应移除已删平台");
        let stored = crate::db::platforms::load_all(&state.db).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, "p2");
        let cache = state.cache.load_all().await.unwrap();
        assert!(!cache.contains_key("p1"), "仓库缓存应被清理");

        let listed = handle_tools_call(&state, &json!({"name": "list_platforms", "arguments": {}}))
            .await
            .unwrap();
        let platforms = listed["structuredContent"]["platforms"].as_array().unwrap();
        assert_eq!(platforms.len(), 1);
        assert_eq!(platforms[0]["id"], "p2");
    }

    #[tokio::test]
    async fn delete_platform_unknown_is_tool_error() {
        let platform = gitea_platform("p1", "https://git.example.com/api/v1");
        let state = test_state(vec![platform], Some("p1"), vec![]).await;
        let result = handle_tools_call(
            &state,
            &json!({"name": "delete_platform", "arguments": {"id": "nope", "confirm": true}}),
        )
        .await
        .unwrap();
        assert_tool_error(&result, "平台不存在或已删除");
        assert_eq!(lock(&state.holder).config.platforms.len(), 1);
    }
}
