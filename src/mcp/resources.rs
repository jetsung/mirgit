//! MCP 只读资源与资源模板（`resources/list`、`resources/templates/list`、`resources/read`）。
//!
//! 资源内容全部来自本地配置与仓库缓存（不发起平台网络请求），统一
//! `application/json` 且已脱敏：
//! - 静态资源：`mirgit://platforms`、`mirgit://settings`；
//! - 资源模板：`mirgit://repos/{platform_id}`、`mirgit://repo/{platform_id}/{owner}/{name}`、
//!   `mirgit://mirrors/{platform_id}/{owner}/{repo}`。
//!
//! 未知 URI、未知平台或仓库不在缓存时返回 JSON-RPC `-32602`（`data` 回显 `uri`）。

use serde_json::{Value, json};

use crate::commands::{AppStateHolder, PlatformView};
use crate::events::{sanitize_mirrors, sanitize_repos};
use crate::mcp::protocol::{INTERNAL_ERROR, INVALID_PARAMS, RpcError};
use crate::models::RepoSummary;
use crate::web::{SharedState, lock};

/// 资源 MIME 类型。
pub const MIME_JSON: &str = "application/json";

/// 静态资源列表（`resources/list` 的 `resources` 字段）。
pub fn list_resources() -> Vec<Value> {
    vec![
        json!({
            "uri": "mirgit://platforms",
            "name": "platforms",
            "description": "已配置的平台列表（令牌已脱敏）与当前选中平台",
            "mimeType": MIME_JSON,
        }),
        json!({
            "uri": "mirgit://settings",
            "name": "settings",
            "description": "MirGit 全局设置（单次平台 HTTP 请求超时秒数）",
            "mimeType": MIME_JSON,
        }),
    ]
}

/// 资源模板列表（`resources/templates/list` 的 `resourceTemplates` 字段）。
pub fn list_resource_templates() -> Vec<Value> {
    vec![
        json!({
            "uriTemplate": "mirgit://repos/{platform_id}",
            "name": "platform-repos",
            "description": "指定平台的本地缓存仓库摘要列表（镜像 URL 已剥除凭据）",
            "mimeType": MIME_JSON,
        }),
        json!({
            "uriTemplate": "mirgit://repo/{platform_id}/{owner}/{name}",
            "name": "repo",
            "description": "指定平台缓存中的单个仓库行（按 owner 与仓库名/URL 路径段匹配）",
            "mimeType": MIME_JSON,
        }),
        json!({
            "uriTemplate": "mirgit://mirrors/{platform_id}/{owner}/{repo}",
            "name": "repo-mirrors",
            "description": "指定平台仓库的推送镜像列表（缓存，URL 已剥除凭据；不支持镜像的平台返回空数组）",
            "mimeType": MIME_JSON,
        }),
    ]
}

/// 解析后的资源请求。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResourceRequest {
    Platforms,
    Settings,
    Repos {
        platform_id: String,
    },
    Repo {
        platform_id: String,
        owner: String,
        name: String,
    },
    Mirrors {
        platform_id: String,
        owner: String,
        repo: String,
    },
}

/// 解析 `mirgit://` 资源 URI；不合法或未知形态返回 `None`。
///
/// `owner` 允许含多段路径（如 GitLab 子群组 `org/team`）：`repo` / `mirrors`
/// 模板把 `{platform_id}` 后的末段视为仓库名、中间各段拼回 `owner`。
fn parse_resource_uri(uri: &str) -> Option<ResourceRequest> {
    let rest = uri.strip_prefix("mirgit://")?;
    let (head, tail) = match rest.split_once('/') {
        Some((h, t)) => (h, Some(t)),
        None => (rest, None),
    };
    match (head, tail) {
        ("platforms", None) => Some(ResourceRequest::Platforms),
        ("settings", None) => Some(ResourceRequest::Settings),
        ("repos", Some(pid)) if !pid.is_empty() && !pid.contains('/') => {
            Some(ResourceRequest::Repos {
                platform_id: pid.to_string(),
            })
        }
        ("repo", Some(tail)) => {
            let (platform_id, owner, name) = split_platform_owner_name(tail)?;
            Some(ResourceRequest::Repo {
                platform_id,
                owner,
                name,
            })
        }
        ("mirrors", Some(tail)) => {
            let (platform_id, owner, repo) = split_platform_owner_name(tail)?;
            Some(ResourceRequest::Mirrors {
                platform_id,
                owner,
                repo,
            })
        }
        _ => None,
    }
}

/// 拆分 `{platform_id}/{owner...}/{name}`：首段为平台 id，末段为仓库名，中间为归属。
fn split_platform_owner_name(tail: &str) -> Option<(String, String, String)> {
    let mut segments: Vec<&str> = tail.split('/').collect();
    if segments.len() < 3 {
        return None;
    }
    let name = segments.pop()?.trim();
    let platform_id = segments.remove(0).trim();
    let owner = segments.join("/");
    let owner = owner.trim();
    if platform_id.is_empty() || owner.is_empty() || name.is_empty() {
        return None;
    }
    Some((platform_id.to_string(), owner.to_string(), name.to_string()))
}

fn resource_error(uri: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(INVALID_PARAMS, message).with_data(json!({"uri": uri}))
}

fn platform_exists(holder: &AppStateHolder, platform_id: &str) -> bool {
    holder.config.platforms.iter().any(|p| p.id == platform_id)
}

/// 在缓存仓库列表中查找仓库行：`owner` 精确匹配，仓库名同时匹配 `path`（AtomGit URL
/// 路径段）与 `name`（与 `tasks.rs` 镜像回写匹配规则一致）。
fn find_cached_repo<'a>(
    repos: &'a [RepoSummary],
    owner: &str,
    name: &str,
) -> Option<&'a RepoSummary> {
    repos
        .iter()
        .find(|r| r.owner == owner && (r.path == name || r.name == name))
}

/// 读取资源内容（纯本地快照，不发起网络请求）。
fn read_resource_value(state: &SharedState, uri: &str) -> Result<Value, RpcError> {
    let Some(request) = parse_resource_uri(uri) else {
        return Err(resource_error(uri, format!("未知资源 URI：{uri}")));
    };
    match request {
        ResourceRequest::Platforms => {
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
            let platforms = serde_json::to_value(&platforms)
                .map_err(|e| RpcError::new(INTERNAL_ERROR, format!("序列化平台列表失败：{e}")))?;
            Ok(json!({
                "platforms": platforms,
                "selected_platform_id": selected,
            }))
        }
        ResourceRequest::Settings => {
            let timeout = {
                let holder = lock(&state.holder);
                holder.config.request_timeout_secs
            };
            Ok(json!({ "request_timeout_secs": timeout }))
        }
        ResourceRequest::Repos { platform_id } => {
            let repos = {
                let holder = lock(&state.holder);
                if !platform_exists(&holder, &platform_id) {
                    return Err(resource_error(uri, format!("平台不存在：{platform_id}")));
                }
                holder
                    .repos_cache
                    .get(&platform_id)
                    .cloned()
                    .unwrap_or_default()
            };
            let repos = sanitize_repos(&repos);
            let repos = serde_json::to_value(&repos)
                .map_err(|e| RpcError::new(INTERNAL_ERROR, format!("序列化仓库列表失败：{e}")))?;
            Ok(json!({
                "platform_id": platform_id,
                "repos": repos,
            }))
        }
        ResourceRequest::Repo {
            platform_id,
            owner,
            name,
        } => {
            let row = {
                let holder = lock(&state.holder);
                if !platform_exists(&holder, &platform_id) {
                    return Err(resource_error(uri, format!("平台不存在：{platform_id}")));
                }
                holder
                    .repos_cache
                    .get(&platform_id)
                    .and_then(|repos| find_cached_repo(repos, &owner, &name))
                    .cloned()
                    .ok_or_else(|| resource_error(uri, format!("仓库 {owner}/{name} 不在缓存中")))?
            };
            let sanitized = sanitize_repos(std::slice::from_ref(&row));
            let row = sanitized
                .first()
                .ok_or_else(|| RpcError::new(INTERNAL_ERROR, "仓库行序列化失败"))?;
            serde_json::to_value(row)
                .map_err(|e| RpcError::new(INTERNAL_ERROR, format!("序列化仓库失败：{e}")))
        }
        ResourceRequest::Mirrors {
            platform_id,
            owner,
            repo,
        } => {
            let mirrors = {
                let holder = lock(&state.holder);
                let Some(entry) = holder.config.platforms.iter().find(|p| p.id == platform_id)
                else {
                    return Err(resource_error(uri, format!("平台不存在：{platform_id}")));
                };
                if !crate::providers::supports_push_mirrors(entry.platform_type) {
                    // 不支持推送镜像的平台：不要求仓库在缓存，直接返回空数组。
                    Vec::new()
                } else {
                    let row = holder
                        .repos_cache
                        .get(&platform_id)
                        .and_then(|repos| find_cached_repo(repos, &owner, &repo))
                        .ok_or_else(|| {
                            resource_error(uri, format!("仓库 {owner}/{repo} 不在缓存中"))
                        })?;
                    sanitize_mirrors(&row.push_mirrors)
                }
            };
            let mirrors = serde_json::to_value(&mirrors)
                .map_err(|e| RpcError::new(INTERNAL_ERROR, format!("序列化镜像列表失败：{e}")))?;
            Ok(json!({
                "platform_id": platform_id,
                "owner": owner,
                "repo": repo,
                "mirrors": mirrors,
            }))
        }
    }
}

/// `resources/read` 处理：返回 `contents: [{uri, mimeType, text}]`。
pub async fn handle_read_resource(state: &SharedState, params: &Value) -> Result<Value, RpcError> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if uri.is_empty() {
        return Err(RpcError::new(INVALID_PARAMS, "缺少资源 URI uri"));
    }
    let content = read_resource_value(state, uri)?;
    let text = serde_json::to_string_pretty(&content)
        .map_err(|e| RpcError::new(INTERNAL_ERROR, format!("序列化资源内容失败：{e}")))?;
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": MIME_JSON,
            "text": text,
        }]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::mcp::protocol::INVALID_PARAMS;
    use crate::models::{PlatformEntry, PlatformType, PushMirrorInfo};
    use crate::web::test_support::test_state as base_test_state;

    const TOKEN: &str = "PLATFORM-SECRET-1234";
    const WEB_TOKEN: &str = "WEB-SECRET-5678";

    fn repo_summary(
        owner: &str,
        name: &str,
        path: &str,
        mirrors: Vec<PushMirrorInfo>,
    ) -> RepoSummary {
        RepoSummary {
            owner: owner.into(),
            name: name.into(),
            path: path.into(),
            full_name: format!("{owner}/{name}"),
            description: Some("描述".into()),
            website: None,
            private: false,
            web_url: None,
            push_mirrors: mirrors,
            updated_at: None,
        }
    }

    fn mirror(url: &str) -> PushMirrorInfo {
        PushMirrorInfo {
            id: 1,
            url: url.into(),
            force: false,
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
        let state = base_test_state(None, None).await;
        {
            let mut holder = lock(&state.holder);
            holder.config.platforms = platforms;
            holder.selected_platform_id = selected.map(str::to_string);
            holder.repos_cache = repos.into_iter().collect();
        }
        state
    }

    fn platform(id: &str, pt: PlatformType) -> PlatformEntry {
        let mut p = PlatformEntry::new(id, "alice", "https://git.example.com", "", TOKEN, pt);
        p.id = id.to_string();
        p.web_token = WEB_TOKEN.to_string();
        p
    }

    fn content_text(result: &Value) -> String {
        result["contents"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn resource_and_template_lists_cover_contract() {
        let resources = list_resources();
        let uris: Vec<&str> = resources
            .iter()
            .map(|r| r["uri"].as_str().unwrap())
            .collect();
        assert_eq!(uris, vec!["mirgit://platforms", "mirgit://settings"]);
        for r in &resources {
            assert_eq!(r["mimeType"], "application/json");
            assert!(r["name"].as_str().is_some_and(|s| !s.is_empty()));
        }

        let templates = list_resource_templates();
        let patterns: Vec<&str> = templates
            .iter()
            .map(|t| t["uriTemplate"].as_str().unwrap())
            .collect();
        assert_eq!(
            patterns,
            vec![
                "mirgit://repos/{platform_id}",
                "mirgit://repo/{platform_id}/{owner}/{name}",
                "mirgit://mirrors/{platform_id}/{owner}/{repo}",
            ]
        );
        for t in &templates {
            assert_eq!(t["mimeType"], "application/json");
        }
    }

    #[test]
    fn parse_resource_uri_handles_static_and_multi_segment_owner() {
        assert_eq!(
            parse_resource_uri("mirgit://platforms"),
            Some(ResourceRequest::Platforms)
        );
        assert_eq!(
            parse_resource_uri("mirgit://settings"),
            Some(ResourceRequest::Settings)
        );
        assert_eq!(
            parse_resource_uri("mirgit://repos/p1"),
            Some(ResourceRequest::Repos {
                platform_id: "p1".into()
            })
        );
        assert_eq!(
            parse_resource_uri("mirgit://repo/p1/alice/demo"),
            Some(ResourceRequest::Repo {
                platform_id: "p1".into(),
                owner: "alice".into(),
                name: "demo".into(),
            })
        );
        assert_eq!(
            parse_resource_uri("mirgit://repo/p1/org/team/demo"),
            Some(ResourceRequest::Repo {
                platform_id: "p1".into(),
                owner: "org/team".into(),
                name: "demo".into(),
            })
        );
        assert_eq!(
            parse_resource_uri("mirgit://mirrors/p1/alice/demo"),
            Some(ResourceRequest::Mirrors {
                platform_id: "p1".into(),
                owner: "alice".into(),
                repo: "demo".into(),
            })
        );
        for bad in [
            "http://platforms",
            "mirgit://unknown",
            "mirgit://repos/",
            "mirgit://repos/p1/extra",
            "mirgit://repo/p1/alice",
            "mirgit://mirrors/p1/alice",
            "mirgit://repo//alice/demo",
        ] {
            assert!(
                parse_resource_uri(bad).is_none(),
                "非法 URI 应解析失败：{bad}"
            );
        }
    }

    #[tokio::test]
    async fn read_platforms_masks_tokens() {
        let mut p = platform("p1", PlatformType::AtomGit);
        p.web_url = "https://atomgit.com".into();
        let state = test_state(vec![p], Some("p1"), vec![]).await;
        let result = handle_read_resource(&state, &json!({"uri": "mirgit://platforms"}))
            .await
            .expect("读取应成功");
        assert_eq!(result["contents"][0]["uri"], "mirgit://platforms");
        assert_eq!(result["contents"][0]["mimeType"], "application/json");
        let text = content_text(&result);
        assert!(!text.contains(TOKEN), "不得含明文平台令牌：{text}");
        assert!(!text.contains(WEB_TOKEN), "不得含明文网页令牌：{text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["selected_platform_id"], "p1");
        assert_eq!(value["platforms"][0]["id"], "p1");
        assert_eq!(value["platforms"][0]["masked_token"], "****1234");
        assert_eq!(value["platforms"][0]["has_web_token"], true);
    }

    #[tokio::test]
    async fn read_settings_returns_timeout() {
        let state = test_state(vec![], None, vec![]).await;
        let result = handle_read_resource(&state, &json!({"uri": "mirgit://settings"}))
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&content_text(&result)).unwrap();
        assert_eq!(
            value["request_timeout_secs"],
            crate::models::DEFAULT_REQUEST_TIMEOUT_SECS
        );
    }

    #[tokio::test]
    async fn read_repos_and_repo_sanitize_and_match() {
        let mut atomgit = platform("ag", PlatformType::AtomGit);
        atomgit.web_url = "https://atomgit.com".into();
        let repos = vec![
            repo_summary(
                "alice",
                "UniDNS",
                "unidns",
                vec![mirror(&format!(
                    "https://alice:{TOKEN}@atomgit.com/alice/unidns.git"
                ))],
            ),
            repo_summary("org/team", "demo", "", vec![]),
        ];
        let state = test_state(
            vec![atomgit],
            Some("ag"),
            vec![("ag".into(), repos.clone())],
        )
        .await;

        // 平台仓库列表：镜像 URL 凭据剥除。
        let result = handle_read_resource(&state, &json!({"uri": "mirgit://repos/ag"}))
            .await
            .unwrap();
        let text = content_text(&result);
        assert!(!text.contains(TOKEN), "仓库列表不得含凭据：{text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["platform_id"], "ag");
        assert_eq!(value["repos"].as_array().unwrap().len(), 2);

        // 单仓库：AtomGit 按 URL 路径段（path）匹配。
        let result = handle_read_resource(&state, &json!({"uri": "mirgit://repo/ag/alice/unidns"}))
            .await
            .unwrap();
        let text = content_text(&result);
        assert!(!text.contains(TOKEN), "仓库行不得含凭据：{text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["name"], "UniDNS");
        assert_eq!(value["full_name"], "alice/UniDNS");

        // 多段 owner 匹配。
        let result =
            handle_read_resource(&state, &json!({"uri": "mirgit://repo/ag/org/team/demo"}))
                .await
                .unwrap();
        let value: Value = serde_json::from_str(&content_text(&result)).unwrap();
        assert_eq!(value["full_name"], "org/team/demo");
    }

    #[tokio::test]
    async fn read_mirrors_sanitizes_and_unsupported_platform_returns_empty() {
        let atomgit = platform("ag", PlatformType::AtomGit);
        let gitea = platform("gt", PlatformType::Gitea);
        let repos = vec![repo_summary(
            "alice",
            "demo",
            "",
            vec![mirror(&format!(
                "https://bob:{TOKEN}@git.example.com/bob/demo.git"
            ))],
        )];
        let state = test_state(
            vec![atomgit, gitea],
            Some("ag"),
            vec![("ag".into(), repos.clone()), ("gt".into(), repos.clone())],
        )
        .await;

        let result =
            handle_read_resource(&state, &json!({"uri": "mirgit://mirrors/ag/alice/demo"}))
                .await
                .unwrap();
        let text = content_text(&result);
        assert!(!text.contains(TOKEN), "镜像列表不得含凭据：{text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["mirrors"].as_array().unwrap().len(), 1);
        assert!(
            value["mirrors"][0]["url"]
                .as_str()
                .unwrap()
                .contains("git.example.com/bob/demo.git")
        );

        // 不支持推送镜像的平台（CNB/GitHub/Codeup）：即使仓库不在缓存也返回空数组。
        let unsupported =
            test_state(vec![platform("gh", PlatformType::GitHub)], None, vec![]).await;
        let result = handle_read_resource(
            &unsupported,
            &json!({"uri": "mirgit://mirrors/gh/alice/demo"}),
        )
        .await
        .unwrap();
        let value: Value = serde_json::from_str(&content_text(&result)).unwrap();
        assert_eq!(value["mirrors"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn unknown_uri_platform_or_cached_repo_returns_invalid_params() {
        let state = test_state(
            vec![platform("p1", PlatformType::Gitea)],
            Some("p1"),
            vec![("p1".into(), vec![repo_summary("alice", "demo", "", vec![])])],
        )
        .await;

        for uri in [
            "mirgit://unknown",
            "mirgit://repos/missing",
            "mirgit://repo/missing/alice/demo",
            "mirgit://repo/p1/alice/missing",
            "mirgit://mirrors/missing/alice/demo",
            "mirgit://mirrors/p1/alice/missing",
        ] {
            let err = handle_read_resource(&state, &json!({"uri": uri}))
                .await
                .expect_err("应返回 JSON-RPC 错误");
            assert_eq!(err.code, INVALID_PARAMS, "{uri}");
            assert_eq!(err.data.as_ref().unwrap()["uri"], uri, "应回显 uri");
        }

        // 缺少 uri。
        let err = handle_read_resource(&state, &json!({}))
            .await
            .expect_err("缺少 uri 应报错");
        assert_eq!(err.code, INVALID_PARAMS);
    }
}
