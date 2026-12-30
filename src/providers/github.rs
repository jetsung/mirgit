//! GitHub REST v3 API 的 `GitProvider` 实现。
//!
//! 依据参考实现：
//! - 鉴权：`Authorization: token <token>`，`Accept: application/vnd.github.v3+json`
//! - 建仓：`POST /user/repos`（owner 为配置用户名）或 `POST /orgs/{owner}/repos`
//! - 列表：`GET /user/repos?page=&per_page=` 翻页直到空页

use std::fmt;

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;

use super::GitProvider;
use crate::models::{RepoDetails, RepoMetadataUpdate, RepoSummary, mask_token};

/// 鉴权头名称。
const AUTH_HEADER: &str = "Authorization";
/// REST v3 内容协商头。
const ACCEPT_HEADER: &str = "application/vnd.github.v3+json";
/// 默认分页大小。
const DEFAULT_PAGE_LIMIT: u32 = 50;

/// 内部反序列化用：GitHub 仓库对象。
#[derive(Debug, Deserialize)]
struct GitHubRepo {
    #[serde(default)]
    name: String,
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    owner: Option<GitHubOwner>,
    #[serde(default)]
    permissions: Option<GitHubPermissions>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

/// 内部反序列化用：归属者信息。
#[derive(Debug, Deserialize)]
struct GitHubOwner {
    login: String,
}

/// 内部反序列化用：当前用户信息。
#[derive(Debug, Deserialize)]
struct GitHubUser {
    login: String,
}

/// 内部反序列化用：当前令牌对仓库的权限（admin/push/pull）。
#[derive(Debug, Deserialize)]
struct GitHubPermissions {
    #[serde(default)]
    admin: Option<bool>,
}

impl GitHubRepo {
    /// 当前令牌是否具有管理权限；权限字段缺失时保守保留。
    fn can_admin(&self) -> bool {
        self.permissions
            .as_ref()
            .and_then(|p| p.admin)
            .unwrap_or(true)
    }

    /// 归属者：仓库转移后 `full_name` 反映当前真实归属（`owner.login` 仅作兜底）。
    fn owner_login(&self) -> String {
        super::owner_from_full_name(&self.full_name).unwrap_or_else(|| {
            self.owner
                .as_ref()
                .map(|o| o.login.clone())
                .unwrap_or_default()
        })
    }
}

impl From<GitHubRepo> for RepoSummary {
    fn from(r: GitHubRepo) -> Self {
        Self {
            owner: r.owner_login(),
            name: r.name,
            path: String::new(),
            full_name: r.full_name,
            description: r.description,
            website: r.homepage,
            private: r.private,
            web_url: r.html_url,
            push_mirrors: Vec::new(),
            updated_at: r.updated_at,
        }
    }
}

impl From<GitHubRepo> for RepoDetails {
    fn from(r: GitHubRepo) -> Self {
        Self {
            owner: r.owner_login(),
            name: r.name,
            full_name: r.full_name,
            description: r.description,
            website: r.homepage,
            private: r.private,
            default_branch: r.default_branch,
            html_url: r.html_url,
            updated_at: r.updated_at,
        }
    }
}

/// GitHub 平台 provider。
pub struct GitHubProvider {
    client: super::ApiClient,
    /// 归一化后的 API 根：官方 `https://api.github.com`；GHE 为 `https://host/api/v3`。
    api_root: String,
    token: String,
    /// 平台配置的用户名（建仓时用于区分 user/orgs 端点；为空则运行期查询）。
    username: String,
    page_limit: u32,
}

impl fmt::Debug for GitHubProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubProvider")
            .field("api_root", &self.api_root)
            .field("token", &mask_token(&self.token))
            .finish()
    }
}

impl GitHubProvider {
    /// 创建 provider；`base_url` 可为官方 API（`https://api.github.com`）或 GHE（`https://host` 或 `/api/v3`）。
    pub fn new(base_url: &str, token: &str, username: &str) -> Self {
        Self::with_page_limit(base_url, token, username, DEFAULT_PAGE_LIMIT)
    }

    /// 同 [`GitHubProvider::new`]，但允许自定义分页大小（测试用）。
    pub fn with_page_limit(base_url: &str, token: &str, username: &str, page_limit: u32) -> Self {
        let client = super::build_client();
        Self {
            client,
            api_root: normalize_api_root(base_url),
            token: token.to_string(),
            username: username.to_string(),
            page_limit,
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.api_root))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .header("Accept", ACCEPT_HEADER)
    }

    /// 获取当前令牌所属用户登录名（建仓端点判定用）。
    async fn current_login(&self) -> anyhow::Result<String> {
        let user: GitHubUser = self
            .get("/user")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(user.login)
    }

    /// 建仓端点判定使用的用户名：优先配置的用户名，否则运行期查询。
    async fn effective_username(&self) -> anyhow::Result<String> {
        if !self.username.is_empty() {
            return Ok(self.username.clone());
        }
        self.current_login().await
    }
}

/// 归一化 GitHub API 根：去尾斜杠；官方主机不加版本后缀，其余（GHE）补 `/api/v3`。
fn normalize_api_root(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/api/v3").unwrap_or(trimmed);
    if trimmed.ends_with("api.github.com") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/api/v3")
    }
}

#[async_trait]
impl GitProvider for GitHubProvider {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>> {
        let mut all = Vec::new();
        let mut page = 1u32;
        loop {
            let items: Vec<GitHubRepo> = self
                .get(&format!(
                    "/user/repos?page={page}&per_page={}",
                    self.page_limit
                ))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let empty = items.is_empty();
            // 只保留有管理权限的仓库。
            all.extend(
                items
                    .into_iter()
                    .filter(|r| r.can_admin())
                    .map(RepoSummary::from),
            );
            if empty {
                break;
            }
            page += 1;
        }
        tracing::info!(
            total = all.len(),
            token = %mask_token(&self.token),
            "已拉取 GitHub 全部仓库"
        );
        Ok(all)
    }

    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails> {
        let repo: GitHubRepo = self
            .get(&format!("/repos/{owner}/{name}"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(repo.into())
    }

    async fn update_repo_metadata(
        &self,
        owner: &str,
        name: &str,
        meta: RepoMetadataUpdate,
    ) -> anyhow::Result<()> {
        self.client
            .patch(format!("{}/repos/{owner}/{name}", self.api_root))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .header("Accept", ACCEPT_HEADER)
            .json(&json!({
                "description": meta.description,
                "homepage": meta.website,
                "private": meta.private,
            }))
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("更新 GitHub 仓库 {owner}/{name} 元数据失败：{e}"))?;
        Ok(())
    }

    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool> {
        let resp = self.get(&format!("/repos/{owner}/{name}")).send().await?;
        match resp.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => Err(anyhow::anyhow!(
                "查询 GitHub 仓库 {owner}/{name} 失败：HTTP {status}"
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
        let username = self.effective_username().await?;
        let payload = json!({
            "name": name,
            "private": private,
            "auto_init": false,
            "description": description,
        });
        let url = if owner == username {
            format!("{}/user/repos", self.api_root)
        } else {
            format!("{}/orgs/{owner}/repos", self.api_root)
        };
        self.client
            .post(url)
            .header(AUTH_HEADER, format!("token {}", self.token))
            .header("Accept", ACCEPT_HEADER)
            .json(&payload)
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("创建 GitHub 仓库 {owner}/{name} 失败：{e}"))?;
        tracing::info!(owner, name, private, "已在 GitHub 创建仓库");
        Ok(())
    }

    /// 删除仓库：`DELETE /repos/{owner}/{repo}`，成功为 204。
    ///
    /// 删除是 GitHub 的独立令牌权限（经典令牌的 `delete_repo` scope / 细粒度令牌的
    /// Administration: write），只有 `repo` 范围的旧令牌会收到 403，故在该分支补一句权限名，
    /// 否则用户看到的只是「权限不足」而无从下手。仓库改名或转移后平台返回 307 重定向到新路径，
    /// reqwest 对 307 保留方法，跟随即可。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()> {
        let resp = self
            .client
            .delete(format!(
                "{}/repos/{}",
                self.api_root,
                super::encode_repo_path(owner, name)
            ))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .header("Accept", ACCEPT_HEADER)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("删除 GitHub 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "GitHub 删除仓库需令牌具备删除权限（经典令牌 delete_repo scope，或细粒度令牌 Administration: write）",
            ));
        }
        tracing::info!(owner, name, "已删除 GitHub 仓库");
        Ok(())
    }

    /// 迁移仓库：`POST /repos/{owner}/{repo}/transfer`，载荷 `{"new_owner": ...}`。
    ///
    /// GitHub 以 202 Accepted 表示已受理（个人目标的转移可能还要对方接受才生效）。
    /// 仓库改名/转移后平台返回 307 重定向到新路径，reqwest 对 307 保留方法，跟随即可。
    /// 403 时补一句所需权限（经典令牌 `repo` scope 不含管理权，细粒度令牌需 Administration: write）。
    async fn transfer_repo(&self, owner: &str, name: &str, new_owner: &str) -> anyhow::Result<()> {
        let target = super::validate_transfer_target(owner, new_owner)?;
        let resp = self
            .client
            .post(format!(
                "{}/repos/{}/transfer",
                self.api_root,
                super::encode_repo_path(owner, name)
            ))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .header("Accept", ACCEPT_HEADER)
            .json(&json!({ "new_owner": target }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("迁移 GitHub 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "GitHub 迁移仓库需当前令牌具备仓库管理权限（经典令牌 repo scope，或细粒度令牌 Administration: write）；转移给个人账户时还需对方接受",
            ));
        }
        tracing::info!(owner, name, new_owner = %target, "已提交 GitHub 仓库迁移");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_json(name: &str, admin: bool) -> String {
        format!(
            r#"{{"name":"{name}","full_name":"jetsung/{name}","owner":{{"login":"jetsung"}},"permissions":{{"admin":{admin},"push":true,"pull":true}},"description":"{name} 描述","homepage":"https://example.com/{name}","private":false,"updated_at":"2026-01-02T03:04:05Z"}}"#
        )
    }

    #[tokio::test]
    async fn fetch_repos_paginates_until_empty_page() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v3/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&per_page=1$".into()))
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_header("Accept", ACCEPT_HEADER)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("alpha", true)))
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v3/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&per_page=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("beta", true)))
            .expect(1)
            .create_async()
            .await;
        let page3 = server
            .mock("GET", "/api/v3/user/repos")
            .match_query(mockito::Matcher::Regex("^page=3&per_page=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::with_page_limit(&server.url(), "abcdefgh1234", "jetsung", 1);
        let repos = provider.fetch_repos().await.expect("分页拉取应成功");

        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "alpha");
        assert_eq!(
            repos[0].website.as_deref(),
            Some("https://example.com/alpha")
        );
        assert_eq!(repos[1].name, "beta");
        page1.assert_async().await;
        page2.assert_async().await;
        page3.assert_async().await;
    }

    #[tokio::test]
    async fn fetch_repos_keeps_only_admin_repos() {
        let mut server = mockito::Server::new_async().await;
        let page = server
            .mock("GET", "/api/v3/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&per_page=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                "[{}, {}]",
                repo_json("mine", true),
                repo_json("theirs", false)
            ))
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v3/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&per_page=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let repos = provider.fetch_repos().await.expect("拉取应成功");
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].name, "mine");
        page.assert_async().await;
        page2.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_uses_user_and_org_endpoints() {
        let mut server = mockito::Server::new_async().await;
        let user_repo = server
            .mock("POST", "/api/v3/user/repos")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "private": true,
                "auto_init": false,
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;
        let org_repo = server
            .mock("POST", "/api/v3/orgs/my-org/repos")
            .match_body(mockito::Matcher::PartialJson(
                json!({ "name": "demo", "private": false }),
            ))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .create_repo("jetsung", "demo", true, "源仓库描述")
            .await
            .expect("建仓应成功");
        provider
            .create_repo("my-org", "demo", false, "源仓库描述")
            .await
            .expect("组织建仓应成功");
        user_repo.assert_async().await;
        org_repo.assert_async().await;
    }

    #[tokio::test]
    async fn update_repo_metadata_sends_homepage_and_private() {
        let mut server = mockito::Server::new_async().await;
        let patch = server
            .mock("PATCH", "/api/v3/repos/jetsung/demo")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "description": "新描述",
                "homepage": "https://example.com",
                "private": true,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .update_repo_metadata(
                "jetsung",
                "demo",
                RepoMetadataUpdate {
                    description: Some("新描述".into()),
                    website: Some("https://example.com".into()),
                    private: true,
                },
            )
            .await
            .expect("更新应成功");
        patch.assert_async().await;
    }

    // 删除走 `/repos/{owner}/{repo}`；403 必须点名所需的删除权限，
    // 且错误串要带上仓库路径、状态码，绝不泄露裸令牌。
    #[tokio::test]
    async fn delete_repo_hits_repos_path_and_accepts_204() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v3/repos/jetsung/demo")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .delete_repo("jetsung", "demo")
            .await
            .expect("删除应成功");
        del.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_403_names_required_token_scope() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v3/repos/jetsung/demo")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"Must have admin rights to Repository."}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .delete_repo("jetsung", "demo")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("jetsung/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("Must have admin rights"), "{text}");
        assert!(text.contains("delete_repo"), "应提示所需令牌权限：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        del.assert_async().await;
    }

    // 改名/转移后平台返回 307 指向新路径：reqwest 跟随重定向时保留 DELETE 方法，
    // 跟随成功即为删除成功；未跟随（回到非 2xx）时必须上抛且带原始仓库路径与状态码。
    #[tokio::test]
    async fn delete_repo_follows_307_renamed_path() {
        let mut server = mockito::Server::new_async().await;
        let redirect_to = format!("{}/api/v3/repos/jetsung/new", server.url());
        let moved = server
            .mock("DELETE", "/api/v3/repos/jetsung/old")
            .with_status(307)
            .with_header("location", redirect_to.as_str())
            .expect(1)
            .create_async()
            .await;
        let target = server
            .mock("DELETE", "/api/v3/repos/jetsung/new")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .delete_repo("jetsung", "old")
            .await
            .expect("跟随后应删除成功");
        moved.assert_async().await;
        target.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_404_reports_path_and_status_without_scope_hint() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v3/repos/jetsung/absent")
            .with_status(404)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"Not Found"}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .delete_repo("jetsung", "absent")
            .await
            .expect_err("404 应上抛")
            .to_string();
        assert!(text.contains("jetsung/absent"), "{text}");
        assert!(text.contains("HTTP 404"), "{text}");
        assert!(
            !text.contains("delete_repo"),
            "非 403 不应追加权限提示：{text}"
        );
        del.assert_async().await;
    }

    // 迁移仓库：POST /repos/{owner}/{repo}/transfer，载荷 {"new_owner": ...}，202 也算成功。
    #[tokio::test]
    async fn transfer_repo_sends_new_owner_payload() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v3/repos/jetsung/demo/transfer")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_header("Accept", ACCEPT_HEADER)
            .match_body(mockito::Matcher::PartialJson(json!({
                "new_owner": "acme",
            })))
            .with_status(202)
            .with_header("content-type", "application/json")
            .with_body(r#"{"name":"demo","full_name":"acme/demo"}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .transfer_repo("jetsung", "demo", "acme")
            .await
            .expect("202 应判为迁移受理成功");
        mock.assert_async().await;
    }

    // 307 重定向（仓库改名后旧路径 307）：跟随到新路径并保持 POST 载荷与鉴权头。
    #[tokio::test]
    async fn transfer_repo_follows_307_redirect() {
        let mut server = mockito::Server::new_async().await;
        let redirect = server
            .mock("POST", "/api/v3/repos/jetsung/demo/transfer")
            .with_status(307)
            .with_header("location", "/api/v3/repos/renamed/demo/transfer")
            .expect(1)
            .create_async()
            .await;
        let followed = server
            .mock("POST", "/api/v3/repos/renamed/demo/transfer")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "new_owner": "acme",
            })))
            .with_status(202)
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .transfer_repo("jetsung", "demo", "acme")
            .await
            .expect("307 跟随应成功");
        redirect.assert_async().await;
        followed.assert_async().await;
    }

    // 非法目标在 provider 内零请求拒绝（与任务入口双重校验一致）。
    #[tokio::test]
    async fn transfer_repo_rejects_invalid_target_without_requests() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v3/repos/jetsung/demo/transfer")
            .expect(0)
            .create_async()
            .await;
        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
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

    // 迁移失败：透传平台原文 + 追加权限提示，且不含裸令牌。
    #[tokio::test]
    async fn transfer_repo_reports_platform_reason_and_masks_token() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v3/repos/jetsung/demo/transfer")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"Must have admin rights to Repository."}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = GitHubProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .transfer_repo("jetsung", "demo", "acme")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("迁移 GitHub 仓库 jetsung/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("Must have admin rights"), "{text}");
        assert!(
            text.contains("Administration: write"),
            "应追加权限提示：{text}"
        );
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        mock.assert_async().await;
    }

    #[test]
    fn normalize_api_root_official_and_ghe() {
        assert_eq!(
            normalize_api_root("https://api.github.com"),
            "https://api.github.com"
        );
        assert_eq!(
            normalize_api_root("https://api.github.com/"),
            "https://api.github.com"
        );
        assert_eq!(
            normalize_api_root("https://ghe.example.com"),
            "https://ghe.example.com/api/v3"
        );
        assert_eq!(
            normalize_api_root("https://ghe.example.com/api/v3"),
            "https://ghe.example.com/api/v3"
        );
    }

    #[test]
    fn debug_never_contains_raw_token() {
        let provider = GitHubProvider::new("https://api.github.com", "abcdefgh1234", "jetsung");
        assert!(!format!("{provider:?}").contains("abcdefgh1234"));
        assert!(format!("{provider:?}").contains("****1234"));
    }

    // 归属解析：full_name 反映转移后的真实归属，owner 字段仅作兜底（对齐 AtomGit 修复）。
    #[test]
    fn owner_follows_full_name_not_stale_owner() {
        let repo: GitHubRepo = serde_json::from_str(
            r#"{"name":"repo1","full_name":"org2/repo1","owner":{"login":"creator"}}"#,
        )
        .expect("json");
        assert_eq!(repo.owner_login(), "org2");
    }

    #[test]
    fn owner_falls_back_to_owner_when_full_name_single_segment() {
        let repo: GitHubRepo = serde_json::from_str(
            r#"{"name":"repo1","full_name":"repo1","owner":{"login":"jetsung"}}"#,
        )
        .expect("json");
        assert_eq!(repo.owner_login(), "jetsung");
    }
}
