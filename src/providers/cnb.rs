//! CNB（cnb.cool）API 的 `GitProvider` 实现。
//!
//! 依据参考实现：
//! - 鉴权：`Authorization: <token>`（无 Bearer 前缀），`Accept: application/vnd.cnb.api+json`
//! - 建仓：`POST {api}/{owner}/-/repos`，载荷 `{name, description, visibility: "public"|"private"}`
//!
//! 除建仓外的端点（列表/详情/更新）按 CNB REST 风格推导，**未经真实实例验证**，
//! 与实际不符时按真实响应调整（参见项目根 AGENTS.md 的“新增平台清单”）。

use std::fmt;

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;

use super::GitProvider;
use crate::models::{RepoDetails, RepoMetadataUpdate, RepoSummary, mask_token};

/// 鉴权头名称。
const AUTH_HEADER: &str = "Authorization";
/// CNB API 内容协商头。
const ACCEPT_HEADER: &str = "application/vnd.cnb.api+json";
/// CNB 删除仓库要求的身份票据头：**值为空也必须发送**，缺该头平台直接拒绝删除。
/// 应用内不做微信授权，恒发空值占位（票据只能由用户在网页侧产生）。
const IDENTITY_TICKET_HEADER: &str = "x-cnb-identity-ticket";
/// 默认分页大小。
const DEFAULT_PAGE_LIMIT: u32 = 50;

/// 内部反序列化用：CNB 仓库对象（宽松：未知字段忽略，可见性兼容 `visibility` 字符串与 `private` 布尔）。
#[derive(Debug, Deserialize)]
struct CnbRepo {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    owner: Option<CnbOwner>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    private: Option<bool>,
    #[serde(default)]
    web_url: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

/// 内部反序列化用：归属者信息。
#[derive(Debug, Deserialize)]
struct CnbOwner {
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

impl CnbRepo {
    /// 归属者：`path` 是完整归属路径（`org/repo`，支持多级），仓库转移后随之变化；
    /// `owner` 字段（实测 `/user/repos` 常缺失）仅作兜底，不保证随转移更新。
    fn owner_login(&self) -> String {
        super::owner_from_full_name(&self.path).unwrap_or_else(|| {
            self.owner
                .as_ref()
                .and_then(|o| {
                    o.login
                        .clone()
                        .or_else(|| o.username.clone())
                        .or_else(|| o.path.clone())
                })
                .unwrap_or_default()
        })
    }

    fn is_private(&self) -> bool {
        self.private
            .unwrap_or_else(|| self.visibility.as_deref() == Some("private"))
    }

    fn web_page(&self) -> Option<String> {
        self.web_url
            .clone()
            .or_else(|| self.html_url.clone())
            .or_else(|| self.homepage.clone())
    }
}

impl From<CnbRepo> for RepoSummary {
    fn from(r: CnbRepo) -> Self {
        let (private, web_url) = (r.is_private(), r.web_page());
        Self {
            owner: r.owner_login(),
            name: r.name.clone(),
            path: String::new(),
            full_name: if r.path.is_empty() { r.name } else { r.path },
            description: r.description,
            website: None,
            private,
            web_url,
            push_mirrors: Vec::new(),
            updated_at: r.updated_at.clone(),
        }
    }
}

impl From<CnbRepo> for RepoDetails {
    fn from(r: CnbRepo) -> Self {
        let (private, web_url) = (r.is_private(), r.web_page());
        Self {
            owner: r.owner_login(),
            name: r.name.clone(),
            full_name: if r.path.is_empty() { r.name } else { r.path },
            description: r.description,
            website: None,
            private,
            default_branch: None,
            html_url: web_url,
            updated_at: None,
        }
    }
}

/// CNB 平台 provider。
pub struct CnbProvider {
    client: super::ApiClient,
    /// 归一化后的 API 根（默认 `https://api.cnb.cool`）。
    api_root: String,
    token: String,
    page_limit: u32,
}

impl fmt::Debug for CnbProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CnbProvider")
            .field("api_root", &self.api_root)
            .field("token", &mask_token(&self.token))
            .finish()
    }
}

impl CnbProvider {
    /// 创建 provider；`base_url` 归一化去尾斜杠。
    pub fn new(base_url: &str, token: &str, username: &str) -> Self {
        Self::with_page_limit(base_url, token, username, DEFAULT_PAGE_LIMIT)
    }

    /// 同 [`CnbProvider::new`]，但允许自定义分页大小（测试用）。
    pub fn with_page_limit(base_url: &str, token: &str, username: &str, page_limit: u32) -> Self {
        let client = super::build_client();
        let _ = username; // 列表走 /user/repos（当前令牌决定归属），用户名仅供建仓 owner 参考。
        Self {
            client,
            api_root: normalize_api_root(base_url),
            token: token.to_string(),
            page_limit,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.api_root))
            .header(AUTH_HEADER, self.token.clone())
            .header("Accept", ACCEPT_HEADER)
    }
}

/// 归一化 CNB API 根：去尾斜杠。
fn normalize_api_root(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_string()
}

#[async_trait]
impl GitProvider for CnbProvider {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>> {
        // 当前令牌用户的仓库（`/{owner}/-/repos` 需要知道准确的 owner，
        // 而 `/user/repos` 直接由令牌决定“我拥有的”）。
        let mut all = Vec::new();
        let mut page = 1u32;
        loop {
            let items: Vec<CnbRepo> = self
                .request(
                    reqwest::Method::GET,
                    &format!("/user/repos?page={page}&page_size={}", self.page_limit),
                )
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let empty = items.is_empty();
            all.extend(items.into_iter().map(RepoSummary::from));
            if empty {
                break;
            }
            page += 1;
        }
        tracing::info!(
            total = all.len(),
            token = %mask_token(&self.token),
            "已拉取 CNB 全部仓库"
        );
        Ok(all)
    }

    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails> {
        let resp = self
            .request(reqwest::Method::GET, &format!("/{owner}/{name}"))
            .send()
            .await?;
        if resp.status() == StatusCode::FORBIDDEN {
            return Err(super::status_err(
                &format!("查询 CNB 仓库 {owner}/{name}"),
                resp.status(),
            ));
        }
        let repo: CnbRepo = resp.error_for_status()?.json().await?;
        let mut details = RepoDetails::from(repo);
        if details.owner.is_empty() {
            details.owner = owner.to_string();
        }
        Ok(details)
    }

    async fn update_repo_metadata(
        &self,
        owner: &str,
        name: &str,
        meta: RepoMetadataUpdate,
    ) -> anyhow::Result<()> {
        self.request(reqwest::Method::PATCH, &format!("/{owner}/{name}"))
            .json(&json!({
                "description": meta.description,
                "visibility": if meta.private { "private" } else { "public" },
            }))
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("更新 CNB 仓库 {owner}/{name} 元数据失败：{e}"))?;
        Ok(())
    }

    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool> {
        let resp = self
            .request(reqwest::Method::GET, &format!("/{owner}/{name}"))
            .send()
            .await?;
        match resp.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => Err(super::status_err(
                &format!("查询 CNB 仓库 {owner}/{name}"),
                status,
            )),
        }
    }

    async fn create_repo(
        &self,
        owner: &str,
        name: &str,
        private: bool,
        description: &str,
    ) -> anyhow::Result<()> {
        self.request(reqwest::Method::POST, &format!("/{owner}/-/repos"))
            .json(&json!({
                "name": name,
                "description": description,
                "visibility": if private { "private" } else { "public" },
            }))
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("创建 CNB 仓库 {owner}/{name} 失败：{e}"))?;
        tracing::info!(owner, name, private, "已在 CNB 创建仓库");
        Ok(())
    }
    /// 删除仓库：`DELETE /{owner}/{repo}`（注意**没有** `/-/` 段，与建仓端点不同形）。
    /// 需令牌具备删除权限（`repo-delete:rw`）；**必须额外携带 `x-cnb-identity-ticket` 请求头**
    /// （可留空）：缺该头时平台拒绝删除而非返回可读文案，应用内不做微信授权，故恒发空值占位。
    ///
    /// **删除被拒的真实原因**：CNB 把「通过 Open API 删除组织下资源」归入组织的**危险操作**，
    /// 默认关闭；未开启时删除请求会被平台拒绝。开关位于
    /// `https://cnb.cool/<组织>/-/settings/groupControl`（见 `PlatformEntry::group_control_url`，
    /// 删除确认窗已给出说明与一键跳转）。开启后本路径即正常生效。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()> {
        let resp = self
            .request(
                reqwest::Method::DELETE,
                &format!("/{}", super::encode_repo_path(owner, name)),
            )
            .header(IDENTITY_TICKET_HEADER, "")
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("删除 CNB 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "CNB 删除仓库需令牌具备仓库删除权限（repo-delete:rw），且组织需在「组织管控 → 危险操作」中开启「允许通过 Open API 删除组织下资源」",
            ));
        }
        tracing::info!(owner, name, "已删除 CNB 仓库");
        Ok(())
    }

    /// 迁移仓库：`POST /{owner}/{repo}/-/transfer`，载荷 `{"source": "<owner>/<repo>", "target": "<新归属>"}`。
    ///
    /// 依据 CNB OpenAPI「把仓库转移到另一个组织」：需令牌具备 `repo-manage:rw` 与
    /// `repo-code:rw`。`target` 支持组织路径（多段原样透传）。2xx 视为成功。
    async fn transfer_repo(&self, owner: &str, name: &str, new_owner: &str) -> anyhow::Result<()> {
        let target = super::validate_transfer_target(owner, new_owner)?;
        let source = super::encode_repo_path(owner, name);
        let resp = self
            .request(reqwest::Method::POST, &format!("/{}/-/transfer", source))
            .json(&json!({ "source": source, "target": target }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("迁移 CNB 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "CNB 迁移仓库需令牌具备 repo-manage:rw 与 repo-code:rw 权限，且目标组织/用户需存在",
            ));
        }
        tracing::info!(owner, name, new_owner = %target, "已迁移 CNB 仓库");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 建仓载荷必须携带源仓库描述（镜像区「创建目标仓库」约束）。
    #[tokio::test]
    async fn create_repo_carries_source_description() {
        let mut server = mockito::Server::new_async().await;
        let create = server
            .mock("POST", "/jetsung/-/repos")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "description": "源仓库描述",
                "visibility": "private",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;

        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .create_repo("jetsung", "demo", true, "源仓库描述")
            .await
            .expect("建仓应成功");
        create.assert_async().await;
    }

    // 删除路径不含 `/-/`，且必须带上可空的身份票据头（缺头时平台拒绝删除）。
    // 平台目前尚未放开 API 删除，但请求形态按官方约定保留，放开即生效。
    #[tokio::test]
    async fn delete_repo_uses_plain_repo_path() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/jetsung/demo")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_header("Accept", ACCEPT_HEADER)
            .match_header(IDENTITY_TICKET_HEADER, "")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;

        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .delete_repo("jetsung", "demo")
            .await
            .expect("删除应成功");
        del.assert_async().await;
    }

    // 实测：令牌 scope 不足时 CNB 回 401 + JSON 详情，提示需覆盖 401 且原样透传平台文案。
    #[tokio::test]
    async fn delete_repo_401_names_scope_and_keeps_platform_text() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/jetsung/demo")
            .with_status(401)
            .with_body(
                "{\"detail\":\"Authentication error: Access denied. Not enough scope. \
                 Required permissions: repository:rw\",\"status\":401}",
            )
            .expect(1)
            .create_async()
            .await;

        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .delete_repo("jetsung", "demo")
            .await
            .expect_err("401 应上抛")
            .to_string();
        assert!(text.contains("HTTP 401"), "{text}");
        assert!(
            text.contains("Not enough scope"),
            "平台原文须透传，便于用户重新生成令牌：{text}"
        );
        assert!(text.contains("repo-delete"), "应提示所需 scope：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        del.assert_async().await;
    }

    // 平台以身份核验为由拒绝时，原文照抄 + 说明本应用无法自助取票据。
    #[tokio::test]
    async fn delete_repo_403_names_scope_and_keeps_platform_text() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/jetsung/demo")
            .with_status(403)
            .with_body("需要完成微信身份验证（x-cnb-identity-ticket）")
            .expect(1)
            .create_async()
            .await;

        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .delete_repo("jetsung", "demo")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("repo-delete"), "应提示所需 scope：{text}");
        assert!(
            text.contains("微信身份验证"),
            "平台原文须透传，便于用户按提示操作：{text}"
        );
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        del.assert_async().await;
    }

    // 迁移仓库：POST /{owner}/{repo}/-/transfer，载荷 {"source": ..., "target": ...}。
    #[tokio::test]
    async fn transfer_repo_sends_source_and_target_body() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/jetsung/demo/-/transfer")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_header("Accept", ACCEPT_HEADER)
            .match_body(mockito::Matcher::PartialJson(json!({
                "source": "jetsung/demo",
                "target": "acme",
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .transfer_repo("jetsung", "demo", "acme")
            .await
            .expect("2xx 应判为迁移成功");
        mock.assert_async().await;
    }

    // 非法目标在 provider 内零请求拒绝（与任务入口双重校验一致）。
    #[tokio::test]
    async fn transfer_repo_rejects_invalid_target_without_requests() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/jetsung/demo/-/transfer")
            .expect(0)
            .create_async()
            .await;
        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        for target in ["", "   ", "jetsung", "JETSUNG", "/acme", "a b"] {
            assert!(
                provider
                    .transfer_repo("jetsung", "demo", target)
                    .await
                    .is_err(),
                "目标 {target:?} 应被拒绝"
            );
        }
        mock.assert_async().await;
    }

    // 迁移失败：401 scope 不足时透传平台详情 + 点名所需 scope，且不含裸令牌。
    #[tokio::test]
    async fn transfer_repo_401_names_scope_and_keeps_platform_text() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/jetsung/demo/-/transfer")
            .with_status(401)
            .with_body(
                "{\"detail\":\"Authentication error: Access denied. Not enough scope. \
                 Required permissions: repo-manage:rw,repo-code:rw\",\"status\":401}",
            )
            .expect(1)
            .create_async()
            .await;
        let provider = CnbProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .transfer_repo("jetsung", "demo", "acme")
            .await
            .expect_err("401 应上抛")
            .to_string();
        assert!(text.contains("HTTP 401"), "{text}");
        assert!(text.contains("Not enough scope"), "平台原文须透传：{text}");
        assert!(text.contains("repo-manage:rw"), "应提示所需 scope：{text}");
        assert!(text.contains("repo-code:rw"), "应提示所需 scope：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        mock.assert_async().await;
    }

    // 归属解析：path 是完整归属路径（支持多级），owner 字段仅作兜底（对齐 AtomGit 修复）。
    #[test]
    fn owner_follows_path_not_stale_owner() {
        let repo: CnbRepo = serde_json::from_str(
            r#"{"name":"repo1","path":"org2/repo1","owner":{"login":"creator"}}"#,
        )
        .expect("json");
        assert_eq!(repo.owner_login(), "org2");
        let repo: CnbRepo =
            serde_json::from_str(r#"{"name":"repo1","path":"org/sub/repo1"}"#).expect("json");
        assert_eq!(repo.owner_login(), "org/sub", "多级归属路径不截断");
    }

    #[test]
    fn owner_falls_back_to_owner_when_path_single_segment() {
        let repo: CnbRepo =
            serde_json::from_str(r#"{"name":"repo1","path":"repo1","owner":{"login":"jetsung"}}"#)
                .expect("json");
        assert_eq!(repo.owner_login(), "jetsung");
        let repo: CnbRepo = serde_json::from_str(r#"{"name":"repo1"}"#).expect("json");
        assert_eq!(repo.owner_login(), "");
    }
}
