//! Gitea / Forgejo v1 API 的 `GitProvider` 实现（二者 API 兼容，同一实现服务）。

use std::fmt;

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;

use super::GitProvider;
use crate::models::{PushMirrorInfo, RepoDetails, RepoMetadataUpdate, RepoSummary, mask_token};

/// 鉴权头名称。
const AUTH_HEADER: &str = "Authorization";
/// 默认分页大小。
const DEFAULT_PAGE_LIMIT: u32 = 50;

/// 内部反序列化用：Gitea 仓库对象（只取关心字段，未知字段忽略）。
#[derive(Debug, Deserialize)]
struct GiteaRepo {
    name: String,
    full_name: String,
    #[serde(default)]
    owner: Option<GiteaOwner>,
    #[serde(default)]
    permissions: Option<GiteaPermissions>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    website: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

/// 内部反序列化用：归属者信息。
#[derive(Debug, Deserialize)]
struct GiteaOwner {
    login: String,
}

/// 内部反序列化用：当前令牌对仓库的权限（admin/push/pull）。
#[derive(Debug, Deserialize)]
struct GiteaPermissions {
    #[serde(default)]
    admin: Option<bool>,
}

/// 内部反序列化用：Gitea 推送镜像记录（`/repos/{owner}/{repo}/push_mirrors`）。
#[derive(Debug, Deserialize)]
struct GiteaPushMirror {
    /// 删除时的路径参数（响应必含，缺失时无法删除——保守置空）。
    #[serde(default)]
    remote_name: String,
    /// 目标仓库地址（无凭据）。
    #[serde(default)]
    remote_address: String,
    /// 每次提交即同步（UI 的「强制」列语义）。
    #[serde(default)]
    sync_on_commit: bool,
    /// 上次同步错误（非空计一次失败）。
    #[serde(default)]
    last_error: Option<String>,
    /// 创建时间。
    #[serde(default)]
    created: Option<String>,
}

impl From<GiteaPushMirror> for PushMirrorInfo {
    fn from(m: GiteaPushMirror) -> Self {
        let failures = i64::from(
            m.last_error
                .as_deref()
                .map(|e| !e.is_empty())
                .unwrap_or(false),
        );
        Self {
            id: 0,
            url: m.remote_address,
            force: m.sync_on_commit,
            is_private: false,
            number_of_failures: failures,
            created_at: m.created,
            last_update_at: None,
            remote_name: Some(m.remote_name),
        }
    }
}

impl GiteaRepo {
    /// 当前令牌是否具有管理权限；权限字段缺失时保守保留。
    fn can_admin(&self) -> bool {
        self.permissions
            .as_ref()
            .and_then(|p| p.admin)
            .unwrap_or(true)
    }

    /// 归属者：仓库转移后 `full_name` 反映当前真实归属（`owner.login` 仅作兜底，
    /// 与 AtomGit 同理——owner 字段不保证随转移更新）。
    fn owner_login(&self) -> String {
        super::owner_from_full_name(&self.full_name).unwrap_or_else(|| {
            self.owner
                .as_ref()
                .map(|o| o.login.clone())
                .unwrap_or_default()
        })
    }
}

impl From<GiteaRepo> for RepoSummary {
    fn from(r: GiteaRepo) -> Self {
        Self {
            owner: r.owner_login(),
            name: r.name,
            path: String::new(),
            full_name: r.full_name,
            description: r.description,
            website: r.website,
            private: r.private,
            web_url: r.html_url,
            push_mirrors: Vec::new(),
            updated_at: r.updated_at,
        }
    }
}

impl From<GiteaRepo> for RepoDetails {
    fn from(r: GiteaRepo) -> Self {
        Self {
            owner: r.owner_login(),
            name: r.name,
            full_name: r.full_name,
            description: r.description,
            website: r.website,
            private: r.private,
            default_branch: r.default_branch,
            html_url: r.html_url,
            updated_at: r.updated_at,
        }
    }
}

/// Gitea / Forgejo 平台 provider。
pub struct GiteaProvider {
    client: super::ApiClient,
    /// 归一化后的 API 根，形如 `https://git.example.com/api/v1`。
    api_root: String,
    token: String,
    page_limit: u32,
}

impl fmt::Debug for GiteaProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GiteaProvider")
            .field("api_root", &self.api_root)
            .field("token", &mask_token(&self.token))
            .finish()
    }
}

impl GiteaProvider {
    /// 创建 provider；`base_url` 可为站点根（`https://git.example.com`）或
    /// API 根（`https://git.example.com/api/v1`），内部统一归一化。
    pub fn new(base_url: &str, token: &str) -> Self {
        Self::with_page_limit(base_url, token, DEFAULT_PAGE_LIMIT)
    }

    /// 同 [`GiteaProvider::new`]，但允许自定义分页大小（测试用）。
    pub fn with_page_limit(base_url: &str, token: &str, page_limit: u32) -> Self {
        let client = super::build_client();
        Self {
            client,
            api_root: normalize_api_root(base_url),
            token: token.to_string(),
            page_limit,
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.api_root))
            .header(AUTH_HEADER, format!("token {}", self.token))
    }

    /// 获取当前令牌所属用户登录名。
    async fn current_login(&self) -> anyhow::Result<String> {
        let user: GiteaOwner = self
            .get("/user")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(user.login)
    }
}

/// 归一化 API 根：去尾斜杠，去掉已有的 `/api/v1` 后缀后统一补回。
fn normalize_api_root(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/api/v1").unwrap_or(trimmed);
    format!("{trimmed}/api/v1")
}

#[async_trait]
impl GitProvider for GiteaProvider {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>> {
        let mut all = Vec::new();
        let mut page = 1u32;
        loop {
            let items: Vec<GiteaRepo> = self
                .get(&format!(
                    "/user/repos?page={page}&limit={}",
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
            "已拉取全部仓库"
        );
        Ok(all)
    }

    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails> {
        let repo: GiteaRepo = self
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
            .json(&json!({
                "description": meta.description,
                "website": meta.website,
                "private": meta.private,
            }))
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("更新仓库 {owner}/{name} 元数据失败：{e}"))?;
        Ok(())
    }

    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool> {
        let resp = self.get(&format!("/repos/{owner}/{name}")).send().await?;
        match resp.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => Err(anyhow::anyhow!(
                "查询仓库 {owner}/{name} 失败：HTTP {status}"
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
        // owner 为令牌所属用户时走 `/user/repos`，否则视为组织仓库。
        let login = self.current_login().await.unwrap_or_default();
        let (url, payload) = if owner == login {
            (
                format!("{}/user/repos", self.api_root),
                json!({ "name": name, "private": private, "auto_init": false, "description": description }),
            )
        } else {
            (
                format!("{}/orgs/{owner}/repos", self.api_root),
                json!({ "name": name, "private": private, "auto_init": false, "description": description }),
            )
        };
        self.client
            .post(url)
            .header(AUTH_HEADER, format!("token {}", self.token))
            .json(&payload)
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("创建仓库 {owner}/{name} 失败：{e}"))?;
        tracing::info!(owner, name, private, "已在目标平台创建仓库");
        Ok(())
    }

    /// 删除仓库：`DELETE /repos/{owner}/{repo}`，成功为 204 空体。
    /// 平台侧的拒绝理由（令牌非该仓库管理员、组织策略）只出现在响应体，故走
    /// `status_err_with_body` 保留原文。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()> {
        let resp = self
            .client
            .delete(format!(
                "{}/repos/{}",
                self.api_root,
                super::encode_repo_path(owner, name)
            ))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err_with_body(
                &format!("删除 Gitea 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await);
        }
        tracing::info!(owner, name, token = %mask_token(&self.token), "已删除 Gitea 仓库");
        Ok(())
    }

    /// 迁移仓库：`POST /repos/{owner}/{repo}/transfer`，载荷 `{"new_owner": ...}`，
    /// 202 Accepted 也算成功。失败保留平台原文，401/403 追加权限提示。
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
            .json(&json!({ "new_owner": target }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::scope_hint(
                super::status_err_with_body(
                    &format!("迁移 Gitea 仓库 {owner}/{name}"),
                    resp,
                    &[self.token.as_str()],
                )
                .await,
                status,
                "需要仓库管理员权限，且目标用户/组织需存在",
            ));
        }
        tracing::info!(owner, name, new_owner = %target, "已迁移 Gitea 仓库");
        Ok(())
    }

    async fn list_push_mirrors(
        &self,
        owner: &str,
        repo: &str,
    ) -> anyhow::Result<Vec<PushMirrorInfo>> {
        let list: Vec<GiteaPushMirror> = self
            .get(&format!("/repos/{owner}/{repo}/push_mirrors"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(list.into_iter().map(PushMirrorInfo::from).collect())
    }

    /// 创建推送镜像：`mirror_url` 为带凭据的目标地址，拆解为
    /// `remote_address`（不含凭据）+ `remote_username` + `remote_password`。
    ///
    /// `interval` 必发且恒为 `"0"`：上游 `CreatePushMirror` 用 `time.ParseDuration` 校验该字段，
    /// 缺省（空串）直接 400；`0` 既能过掉实例下限（判定条件是 `interval != 0 && interval <
    /// Mirror.MinInterval`），又因周期队列条件 `interval != 0` 而不做周期重推。
    /// 同步完全交给 `sync_on_commit`，故其恒为 `true`：`force` 表达的是 AtomGit 的「强制推送」
    /// 标志（取自目标平台是否配置网页令牌），透传过来会得到既不周期推、也不按提交推的死镜像。
    async fn add_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_url: &str,
        _force: bool,
    ) -> anyhow::Result<()> {
        let (remote_address, remote_username, remote_password) =
            super::split_credential_url(mirror_url);
        let resp = self
            .client
            .post(format!(
                "{}/repos/{owner}/{repo}/push_mirrors",
                self.api_root
            ))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .json(&json!({
                "remote_address": remote_address,
                "remote_username": remote_username,
                "remote_password": remote_password,
                "interval": "0",
                "sync_on_commit": true,
            }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err_with_body(
                &format!("创建推送镜像 {owner}/{repo}"),
                resp,
                &[self.token.as_str(), remote_password.as_str()],
            )
            .await);
        }
        tracing::info!(owner, repo, "已在 Gitea 创建推送镜像");
        Ok(())
    }

    /// 删除推送镜像：`mirror_ref` 为列表响应中的 `remote_name`。
    async fn delete_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_ref: &str,
    ) -> anyhow::Result<()> {
        let resp = self
            .client
            .delete(format!(
                "{}/repos/{owner}/{repo}/push_mirrors/{mirror_ref}",
                self.api_root
            ))
            .header(AUTH_HEADER, format!("token {}", self.token))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err_with_body(
                &format!("删除推送镜像 {owner}/{repo}/{mirror_ref}"),
                resp,
                &[self.token.as_str()],
            )
            .await);
        }
        tracing::info!(owner, repo, mirror_ref, "已删除 Gitea 推送镜像");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::GitProvider;

    fn repo_json(name: &str, admin: bool) -> String {
        format!(
            r#"{{"name":"{name}","full_name":"alice/{name}","owner":{{"login":"alice"}},"permissions":{{"admin":{admin},"push":true,"pull":true}},"description":"{name} 描述","website":"https://example.com/{name}","private":false,"updated_at":"2026-01-02T03:04:05Z"}}"#
        )
    }

    #[tokio::test]
    async fn fetch_repos_paginates_until_empty_page() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&limit=1$".into()))
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("alpha", true)))
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&limit=1$".into()))
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("beta", true)))
            .expect(1)
            .create_async()
            .await;
        let page3 = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=3&limit=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::with_page_limit(&server.url(), "abcdefgh1234", 1);
        let repos = provider.fetch_repos().await.expect("分页拉取应成功");

        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "alpha");
        assert_eq!(repos[0].owner, "alice");
        assert_eq!(repos[1].name, "beta");
        page1.assert_async().await;
        page2.assert_async().await;
        page3.assert_async().await;
    }

    #[tokio::test]
    async fn fetch_repos_keeps_only_admin_repos() {
        let mut server = mockito::Server::new_async().await;
        let page = server
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&limit=50$".into()))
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
            .mock("GET", "/api/v1/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&limit=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        let repos = provider.fetch_repos().await.expect("拉取应成功");
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].name, "mine");
        page.assert_async().await;
        page2.assert_async().await;
    }

    #[tokio::test]
    async fn repo_exists_handles_404_and_200() {
        let mut server = mockito::Server::new_async().await;
        let hit = server
            .mock("GET", "/api/v1/repos/alice/present")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("present", true))
            .expect(1)
            .create_async()
            .await;
        let miss = server
            .mock("GET", "/api/v1/repos/alice/missing")
            .with_status(404)
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        assert!(
            provider
                .repo_exists("alice", "present")
                .await
                .expect("200 应为存在")
        );
        assert!(
            !provider
                .repo_exists("alice", "missing")
                .await
                .expect("404 应为不存在")
        );
        hit.assert_async().await;
        miss.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_uses_v1_path_with_token_header() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("DELETE", "/api/v1/repos/team/repo")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;
        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        provider
            .delete_repo("team", "repo")
            .await
            .expect("204 应判为删除成功");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_reports_platform_forbidden_reason() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("DELETE", "/api/v1/repos/team/repo")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"You are not allowed to delete this repository"}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        let err = provider
            .delete_repo("team", "repo")
            .await
            .expect_err("403 应上抛");
        let text = err.to_string();
        assert!(text.contains("team/repo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("not allowed to delete"), "{text}");
        assert!(!text.contains("abcdefgh1234"), "裸令牌不得进文案：{text}");
        mock.assert_async().await;
    }

    // 迁移仓库：POST /repos/{owner}/{repo}/transfer，载荷 {"new_owner": ...}，202 也算成功。
    #[tokio::test]
    async fn transfer_repo_sends_new_owner_payload() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/repos/team/repo/transfer")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "new_owner": "acme",
            })))
            .with_status(202)
            .with_header("content-type", "application/json")
            .with_body(repo_json("repo", true))
            .expect(1)
            .create_async()
            .await;
        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        provider
            .transfer_repo("team", "repo", "acme")
            .await
            .expect("202 应判为迁移成功");
        mock.assert_async().await;
    }

    // 非法目标在 provider 内零请求拒绝（与任务入口双重校验一致）。
    #[tokio::test]
    async fn transfer_repo_rejects_invalid_target_without_requests() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/repos/team/repo/transfer")
            .expect(0)
            .create_async()
            .await;
        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        for target in ["", "   ", "team", "TEAM", "/acme", "a b"] {
            assert!(
                provider
                    .transfer_repo("team", "repo", target)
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
            .mock("POST", "/api/v1/repos/team/repo/transfer")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"user does not exist [name: missing]"}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        let err = provider
            .transfer_repo("team", "repo", "missing")
            .await
            .expect_err("403 应上抛");
        let text = err.to_string();
        assert!(text.contains("迁移 Gitea 仓库 team/repo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(
            text.contains("user does not exist"),
            "应保留平台原文：{text}"
        );
        assert!(
            text.contains("需要仓库管理员权限"),
            "应追加权限提示：{text}"
        );
        assert!(!text.contains("abcdefgh1234"), "裸令牌不得进文案：{text}");
        mock.assert_async().await;
    }

    // 建仓载荷必须携带源仓库描述；owner 与令牌登录名一致时走 user 端点。
    #[tokio::test]
    async fn create_repo_carries_source_description() {
        let mut server = mockito::Server::new_async().await;
        let login = server
            .mock("GET", "/api/v1/user")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"login":"alice"}"#)
            .expect(1)
            .create_async()
            .await;
        let create = server
            .mock("POST", "/api/v1/user/repos")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "private": true,
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        provider
            .create_repo("alice", "demo", true, "源仓库描述")
            .await
            .expect("建仓应成功");
        login.assert_async().await;
        create.assert_async().await;
    }

    // 推送镜像列表：GET /repos/{owner}/{repo}/push_mirrors，响应映射到统一结构。
    #[tokio::test]
    async fn list_push_mirrors_maps_gitea_response() {
        let mut server = mockito::Server::new_async().await;
        let get = server
            .mock("GET", "/api/v1/repos/alice/demo/push_mirrors")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[
                    {"remote_name":"remote1","remote_address":"https://host/owner/repo.git","sync_on_commit":true,"last_error":"boom","created":"2026-01-02T03:04:05Z"},
                    {"remote_name":"remote2","remote_address":"https://host/owner/other.git","sync_on_commit":false,"last_error":"","created":"2026-01-03T03:04:05Z"}
                ]"#,
            )
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        let mirrors = provider
            .list_push_mirrors("alice", "demo")
            .await
            .expect("列表应成功");
        assert_eq!(mirrors.len(), 2);
        assert_eq!(mirrors[0].id, 0);
        assert_eq!(mirrors[0].url, "https://host/owner/repo.git");
        assert!(mirrors[0].force);
        assert_eq!(mirrors[0].number_of_failures, 1);
        assert_eq!(
            mirrors[0].created_at.as_deref(),
            Some("2026-01-02T03:04:05Z")
        );
        assert_eq!(mirrors[0].remote_name.as_deref(), Some("remote1"));
        assert!(!mirrors[1].force);
        assert_eq!(mirrors[1].number_of_failures, 0);
        assert_eq!(mirrors[1].remote_name.as_deref(), Some("remote2"));
        get.assert_async().await;
    }

    // 创建推送镜像：POST /repos/{owner}/{repo}/push_mirrors，
    // 对带凭据 URL 拆解出 remote_address（不含凭据）/remote_username/remote_password，
    // 并必带平台校验的 interval（"0" = 不做周期重推）与恒真的 sync_on_commit。
    #[tokio::test]
    async fn add_push_mirror_splits_credentials_and_syncs_on_commit() {
        let mut server = mockito::Server::new_async().await;
        let post = server
            .mock("POST", "/api/v1/repos/alice/demo/push_mirrors")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "remote_address": "https://host/owner/repo.git",
                "remote_username": "jetsung",
                "remote_password": "TARGETTOK",
                "interval": "0",
                "sync_on_commit": true,
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(r#"{"remote_name":"remote1","remote_address":"https://host/owner/repo.git","sync_on_commit":true}"#)
            .expect(1)
            .create_async()
            .await;
        // 目标平台配了网页令牌（force = false）：仍按提交同步，否则既不周期推也不提交推。
        let post_no_web_token = server
            .mock("POST", "/api/v1/repos/alice/other/push_mirrors")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "remote_address": "https://host/owner/other.git",
                "remote_username": "",
                "remote_password": "",
                "interval": "0",
                "sync_on_commit": true,
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        provider
            .add_push_mirror(
                "alice",
                "demo",
                "https://jetsung:TARGETTOK@host/owner/repo.git",
                true,
            )
            .await
            .expect("创建镜像应成功");
        provider
            .add_push_mirror("alice", "other", "https://host/owner/other.git", false)
            .await
            .expect("无凭据创建镜像应成功");
        post.assert_async().await;
        post_no_web_token.assert_async().await;
    }

    // 失败时把平台响应体的原因带回错误串（上游 400 只给状态码无法诊断）。
    #[tokio::test]
    async fn add_push_mirror_reports_platform_reason_and_masks_tokens() {
        let mut server = mockito::Server::new_async().await;
        let post = server
            .mock("POST", "/api/v1/repos/alice/demo/push_mirrors")
            .with_status(400)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"invalid interval: missing unit magnitude","errors":["interval is too short"]}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        let err = provider
            .add_push_mirror(
                "alice",
                "demo",
                "https://jetsung:TARGETTOK@host/owner/repo.git",
                true,
            )
            .await
            .expect_err("400 应上抛错误");
        let text = err.to_string();
        assert!(
            text.contains("invalid interval: missing unit magnitude"),
            "{text}"
        );
        assert!(text.contains("interval is too short"), "{text}");
        assert!(text.contains("HTTP 400"), "{text}");
        assert!(
            !text.contains("abcdefgh1234") && !text.contains("TARGETTOK"),
            "裸令牌不得出现在错误文本"
        );
        post.assert_async().await;
    }

    // 删除推送镜像：DELETE /repos/{owner}/{repo}/push_mirrors/{remote_name}。
    #[tokio::test]
    async fn delete_push_mirror_by_remote_name() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v1/repos/alice/demo/push_mirrors/remote1")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        provider
            .delete_push_mirror("alice", "demo", "remote1")
            .await
            .expect("删除应成功");
        del.assert_async().await;
    }

    #[tokio::test]
    async fn update_repo_metadata_sends_expected_payload() {
        let mut server = mockito::Server::new_async().await;
        let patch = server
            .mock("PATCH", "/api/v1/repos/alice/demo")
            .match_header(AUTH_HEADER, "token abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "description": "新描述",
                "website": "https://example.com",
                "private": true,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;

        let provider = GiteaProvider::new(&server.url(), "abcdefgh1234");
        provider
            .update_repo_metadata(
                "alice",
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

    #[test]
    fn normalize_api_root_accepts_both_forms() {
        assert_eq!(
            normalize_api_root("https://git.example.com"),
            "https://git.example.com/api/v1"
        );
        assert_eq!(
            normalize_api_root("https://git.example.com/api/v1"),
            "https://git.example.com/api/v1"
        );
        assert_eq!(
            normalize_api_root("https://git.example.com/"),
            "https://git.example.com/api/v1"
        );
        assert_eq!(
            normalize_api_root(" https://git.example.com/api/v1/ "),
            "https://git.example.com/api/v1"
        );
    }

    #[test]
    fn debug_never_contains_raw_token() {
        let provider = GiteaProvider::new("https://git.example.com", "abcdefgh1234");
        assert!(!format!("{provider:?}").contains("abcdefgh1234"));
        assert!(format!("{provider:?}").contains("****1234"));
    }

    // 归属解析：full_name 反映转移后的真实归属，owner 字段仅作兜底（对齐 AtomGit 修复）。
    #[test]
    fn owner_follows_full_name_not_stale_owner() {
        let repo: GiteaRepo = serde_json::from_str(
            r#"{"name":"repo1","full_name":"org2/repo1","owner":{"login":"creator"}}"#,
        )
        .expect("json");
        assert_eq!(repo.owner_login(), "org2");
    }

    #[test]
    fn owner_falls_back_to_owner_when_full_name_single_segment() {
        let repo: GiteaRepo = serde_json::from_str(
            r#"{"name":"repo1","full_name":"repo1","owner":{"login":"jetsung"}}"#,
        )
        .expect("json");
        assert_eq!(repo.owner_login(), "jetsung");
        let repo: GiteaRepo =
            serde_json::from_str(r#"{"name":"repo1","full_name":""}"#).expect("json");
        assert_eq!(
            repo.owner_login(),
            "",
            "两者皆缺时为空，由调用侧回退请求参数"
        );
    }
}
