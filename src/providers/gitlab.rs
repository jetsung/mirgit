//! GitLab v4 API 的 `GitProvider` 实现（端点索引见 `docs/API.md`）。
//!
//! - 鉴权：`PRIVATE-TOKEN: <token>`
//! - 列表：`GET /api/v4/projects?membership=true&min_access_level=40`（服务端过滤 Maintainer+，
//!   对应其他平台的管理权限语义），`page`/`per_page` 分页直到空页
//! - 详情 / 存在性：`GET /api/v4/projects/{url-encoded path}`（404 = 不存在）
//! - 更新：`PUT /api/v4/projects/{url-encoded path}`，载荷 `{description, visibility}`
//! - 建仓：`POST /api/v4/projects`，载荷 `{name, path, description, visibility, namespace_id?}`；
//!   owner 为配置用户名时省略 `namespace_id`（个人命名空间），否则经
//!   `GET /api/v4/namespaces?search=` 按 `full_path` 匹配（支持子群组多级路径）

use std::fmt;

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;

use super::GitProvider;
use crate::models::{PushMirrorInfo, RepoDetails, RepoMetadataUpdate, RepoSummary, mask_token};

/// 鉴权头名称。
const AUTH_HEADER: &str = "PRIVATE-TOKEN";
/// Maintainer 访问级别（管理权限语义，对齐其他平台的 admin 过滤）。
const MIN_ACCESS_LEVEL: u32 = 40;
/// 默认分页大小（GitLab 上限 100）。
const DEFAULT_PAGE_LIMIT: u32 = 50;

/// 内部反序列化用：GitLab 项目对象（宽松）。
#[derive(Debug, Deserialize)]
struct GitLabProject {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    path_with_namespace: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    web_url: Option<String>,
    #[serde(default)]
    last_activity_at: Option<String>,
}

impl GitLabProject {
    fn is_private(&self) -> bool {
        self.visibility.as_deref() != Some("public")
    }

    /// 归属路径：`path_with_namespace` 去掉末段仓库名（支持子群组多级路径）。
    fn owner_path(&self) -> String {
        let full = if self.path_with_namespace.is_empty() {
            &self.path
        } else {
            &self.path_with_namespace
        };
        match full.rsplit_once('/') {
            Some((owner, _)) => owner.to_string(),
            None => String::new(),
        }
    }
}

impl From<GitLabProject> for RepoSummary {
    fn from(r: GitLabProject) -> Self {
        let (private, web_url) = (r.is_private(), r.web_url.clone());
        Self {
            owner: r.owner_path(),
            name: r.name.clone(),
            path: String::new(),
            full_name: if r.path_with_namespace.is_empty() {
                r.name
            } else {
                r.path_with_namespace
            },
            description: r.description,
            website: None,
            private,
            web_url,
            push_mirrors: Vec::new(),
            updated_at: r.last_activity_at,
        }
    }
}

/// 内部反序列化用：当前用户信息。
#[derive(Debug, Deserialize)]
struct GitLabUser {
    username: String,
}

/// 内部反序列化用：命名空间条目（群组或用户）。
#[derive(Debug, Deserialize)]
struct GitLabNamespaceItem {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    full_path: Option<String>,
}

/// 内部反序列化用：GitLab 远程镜像记录（`/projects/{path}/remote_mirrors`）。
#[derive(Debug, Deserialize)]
struct GitLabRemoteMirror {
    /// 删除用的数字 id（DELETE 路径用字符串形式，响应中为整数）。
    #[serde(default)]
    id: i64,
    /// 目标地址（可带凭据）。
    #[serde(default)]
    url: String,
    /// 是否启用（UI 的「强制」列语义）。
    #[serde(default)]
    enabled: bool,
    /// 上次同步错误（非空计一次失败）。
    #[serde(default)]
    last_error: Option<String>,
    /// 上次同步时间。
    #[serde(default)]
    last_update_at: Option<String>,
}

impl From<GitLabRemoteMirror> for PushMirrorInfo {
    fn from(m: GitLabRemoteMirror) -> Self {
        let failures = i64::from(
            m.last_error
                .as_deref()
                .map(|e| !e.is_empty())
                .unwrap_or(false),
        );
        Self {
            id: m.id,
            url: m.url,
            force: m.enabled,
            is_private: false,
            number_of_failures: failures,
            created_at: None,
            last_update_at: m.last_update_at,
            remote_name: None,
        }
    }
}

/// GitLab 平台 provider。
pub struct GitLabProvider {
    client: super::ApiClient,
    /// 归一化后的 API 根，形如 `https://gitlab.com/api/v4`。
    api_root: String,
    token: String,
    /// 平台配置的用户名（建仓命名空间判定；为空则运行期查询）。
    username: String,
    page_limit: u32,
}

impl fmt::Debug for GitLabProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitLabProvider")
            .field("api_root", &self.api_root)
            .field("token", &mask_token(&self.token))
            .finish()
    }
}

impl GitLabProvider {
    /// 创建 provider；`base_url` 可为 `https://gitlab.com` 或自建站点（含/不含 `/api/v4`）。
    pub fn new(base_url: &str, token: &str, username: &str) -> Self {
        Self::with_page_limit(base_url, token, username, DEFAULT_PAGE_LIMIT)
    }

    /// 同 [`GitLabProvider::new`]，但允许自定义分页大小（测试用）。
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
            .header(AUTH_HEADER, self.token.clone())
    }

    /// 建仓命名空间判定使用的用户名：优先配置的用户名，否则运行期查询。
    async fn effective_username(&self) -> anyhow::Result<String> {
        if !self.username.is_empty() {
            return Ok(self.username.clone());
        }
        let user: GitLabUser = self
            .get("/user")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(user.username)
    }

    /// 经 namespaces 端点按 `full_path` 匹配 owner（子群组多级路径）的命名空间 id。
    async fn namespace_id_for(&self, owner: &str) -> anyhow::Result<Option<i64>> {
        let list: Vec<GitLabNamespaceItem> = self
            .get(&format!("/namespaces?search={owner}"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let owner_lower = owner.to_lowercase();
        Ok(list
            .into_iter()
            .find(|ns| {
                ns.full_path
                    .as_deref()
                    .map(|p| p.to_lowercase() == owner_lower)
                    .unwrap_or(false)
            })
            .and_then(|ns| ns.id))
    }
}

/// 归一化 GitLab API 根：去尾斜杠、去掉已有 `/api/v4` 后缀后统一补回。
fn normalize_api_root(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/api/v4").unwrap_or(trimmed);
    format!("{trimmed}/api/v4")
}

/// GitLab 项目 id 参数：URL 编码的 `owner/repo` 路径（`/` → `%2F`）。
fn project_path_id(owner: &str, name: &str) -> String {
    format!("{owner}/{name}").replace('/', "%2F")
}

#[async_trait]
impl GitProvider for GitLabProvider {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>> {
        let mut all = Vec::new();
        let mut page = 1u32;
        loop {
            let items: Vec<GitLabProject> = self
                .get(&format!(
                    "/projects?membership=true&min_access_level={MIN_ACCESS_LEVEL}&page={page}&per_page={}",
                    self.page_limit
                ))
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
            "已拉取 GitLab 全部仓库"
        );
        Ok(all)
    }

    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails> {
        let project: GitLabProject = self
            .get(&format!("/projects/{}", project_path_id(owner, name)))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let (private, web_url) = (project.is_private(), project.web_url.clone());
        Ok(RepoDetails {
            owner: project.owner_path(),
            name: project.name,
            full_name: project.path_with_namespace,
            description: project.description,
            website: None,
            private,
            default_branch: None,
            html_url: web_url.clone(),
            updated_at: project.last_activity_at,
        })
    }

    async fn update_repo_metadata(
        &self,
        owner: &str,
        name: &str,
        meta: RepoMetadataUpdate,
    ) -> anyhow::Result<()> {
        let resp = self
            .client
            .put(format!(
                "{}/projects/{}",
                self.api_root,
                project_path_id(owner, name)
            ))
            .header(AUTH_HEADER, self.token.clone())
            .json(&json!({
                "description": meta.description,
                "visibility": if meta.private { "private" } else { "public" },
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(super::status_err(
                &format!("更新 GitLab 仓库 {owner}/{name} 元数据"),
                resp.status(),
            ));
        }
        Ok(())
    }

    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool> {
        let resp = self
            .get(&format!("/projects/{}", project_path_id(owner, name)))
            .send()
            .await?;
        match resp.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => Err(anyhow::anyhow!(
                "查询 GitLab 仓库 {owner}/{name} 失败：HTTP {status}"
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
        let mut payload = json!({
            "name": name,
            "path": name,
            "description": description,
            "visibility": if private { "private" } else { "public" },
        });
        // owner 非配置用户名（或含子群组路径）时需定位命名空间。
        if owner != username {
            if let Some(namespace_id) = self.namespace_id_for(owner).await? {
                payload["namespace_id"] = json!(namespace_id);
            } else {
                anyhow::bail!("GitLab 未找到命名空间 {owner}");
            }
        }
        let resp = self
            .client
            .post(format!("{}/projects", self.api_root))
            .header(AUTH_HEADER, self.token.clone())
            .json(&payload)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("创建 GitLab 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "GitLab 创建仓库需令牌具备 api 写权限（只读 scope 会回 403）；个人命名空间还可能受「用户项目数上限」或新用户限制",
            ));
        }
        tracing::info!(owner, name, private, "已在 GitLab 创建仓库");
        Ok(())
    }

    /// 删除项目：`DELETE /projects/{id}`，`{id}` 复用 `%2F` 编码的归属路径。
    /// 平台返回 202（异步入回收站），故只按 2xx 判成功。
    /// 403 常见原因是令牌缺 `api` scope 或当前用户不是 Owner。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()> {
        let resp = self
            .client
            .delete(format!(
                "{}/projects/{}",
                self.api_root,
                project_path_id(owner, name)
            ))
            .header(AUTH_HEADER, self.token.clone())
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("删除 GitLab 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "GitLab 删除仓库需令牌具备 api 权限且当前用户为项目 Owner（删除后进入回收站）",
            ));
        }
        tracing::info!(owner, name, "已删除 GitLab 仓库");
        Ok(())
    }

    /// 迁移项目：`PUT /projects/{id}/transfer`，载荷 `{"namespace": "<目标路径>"}`。
    ///
    /// `{id}` 复用 `%2F` 编码的归属路径；`namespace` 直接传目标用户/群组路径字符串
    /// （官方支持路径或数字 id，多段子群组路径原样透传）。2xx 视为成功。
    /// 403 常见原因是令牌缺 `api` scope，或当前用户对项目/目标命名空间无足够权限。
    async fn transfer_repo(&self, owner: &str, name: &str, new_owner: &str) -> anyhow::Result<()> {
        let target = super::validate_transfer_target(owner, new_owner)?;
        let resp = self
            .client
            .put(format!(
                "{}/projects/{}/transfer",
                self.api_root,
                project_path_id(owner, name)
            ))
            .header(AUTH_HEADER, self.token.clone())
            .json(&json!({ "namespace": target }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("迁移 GitLab 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "GitLab 迁移仓库需令牌具备 api 权限，且当前用户对项目与目标命名空间均有足够权限（通常为 Owner）",
            ));
        }
        tracing::info!(owner, name, new_owner = %target, "已迁移 GitLab 仓库");
        Ok(())
    }

    async fn list_push_mirrors(
        &self,
        owner: &str,
        repo: &str,
    ) -> anyhow::Result<Vec<PushMirrorInfo>> {
        let list: Vec<GitLabRemoteMirror> = self
            .get(&format!(
                "/projects/{}/remote_mirrors",
                project_path_id(owner, repo)
            ))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(list.into_iter().map(PushMirrorInfo::from).collect())
    }

    /// 创建远程镜像：GitLab 直接接受带凭据的完整 URL（`url` 字段）；
    /// `force` 映射为 `enabled`（启用镜像）。
    async fn add_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_url: &str,
        force: bool,
    ) -> anyhow::Result<()> {
        self.client
            .post(format!(
                "{}/projects/{}/remote_mirrors",
                self.api_root,
                project_path_id(owner, repo)
            ))
            .header(AUTH_HEADER, self.token.clone())
            .json(&json!({ "url": mirror_url, "enabled": force }))
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("创建推送镜像 {owner}/{repo} 失败：{e}"))?;
        tracing::info!(owner, repo, enabled = force, "已在 GitLab 创建推送镜像");
        Ok(())
    }

    /// 删除远程镜像：`mirror_ref` 为数字 id 的字符串形式（直接进 URL 路径）。
    async fn delete_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_ref: &str,
    ) -> anyhow::Result<()> {
        let resp = self
            .client
            .delete(format!(
                "{}/projects/{}/remote_mirrors/{mirror_ref}",
                self.api_root,
                project_path_id(owner, repo)
            ))
            .header(AUTH_HEADER, self.token.clone())
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err(
                &format!("删除推送镜像 {owner}/{repo}/{mirror_ref}"),
                status,
            ));
        }
        tracing::info!(owner, repo, mirror_ref, "已删除 GitLab 推送镜像");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::GitProvider;

    fn project_json(name: &str) -> String {
        format!(
            r#"{{"name":"{name}","path":"{name}","path_with_namespace":"grp/sub/{name}","description":"{name} 描述","visibility":"private","web_url":"https://gitlab.com/grp/sub/{name}","last_activity_at":"2026-01-02T03:04:05Z"}}"#
        )
    }

    #[tokio::test]
    async fn fetch_repos_paginates_until_empty_page() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v4/projects")
            .match_query(mockito::Matcher::Regex(
                "^membership=true&min_access_level=40&page=1&per_page=1$".into(),
            ))
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", project_json("alpha")))
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v4/projects")
            .match_query(mockito::Matcher::Regex(
                "^membership=true&min_access_level=40&page=2&per_page=1$".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", project_json("beta")))
            .expect(1)
            .create_async()
            .await;
        let page3 = server
            .mock("GET", "/api/v4/projects")
            .match_query(mockito::Matcher::Regex(
                "^membership=true&min_access_level=40&page=3&per_page=1$".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::with_page_limit(&server.url(), "abcdefgh1234", "jetsung", 1);
        let repos = provider.fetch_repos().await.expect("分页拉取应成功");

        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "alpha");
        assert_eq!(repos[0].owner, "grp/sub", "归属应为去掉末段的完整群组路径");
        assert_eq!(repos[0].full_name, "grp/sub/alpha");
        assert!(repos[0].private);
        assert_eq!(repos[1].name, "beta");
        page1.assert_async().await;
        page2.assert_async().await;
        page3.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_personal_omits_namespace() {
        let mut server = mockito::Server::new_async().await;
        let create = server
            .mock("POST", "/api/v4/projects")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "path": "demo",
                "visibility": "private",
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(project_json("demo"))
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .create_repo("jetsung", "demo", true, "源仓库描述")
            .await
            .expect("建仓应成功");
        create.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_resolves_namespace_for_group() {
        let mut server = mockito::Server::new_async().await;
        let namespaces = server
            .mock("GET", "/api/v4/namespaces")
            .match_query(mockito::Matcher::UrlEncoded(
                "search".into(),
                "grp/sub".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"[{"id": 7, "full_path": "grp/sub", "kind": "group"}]"#)
            .expect(1)
            .create_async()
            .await;
        let create = server
            .mock("POST", "/api/v4/projects")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "namespace_id": 7,
                "visibility": "public",
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(project_json("demo"))
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .create_repo("grp/sub", "demo", false, "源仓库描述")
            .await
            .expect("建仓应成功");
        namespaces.assert_async().await;
        create.assert_async().await;
    }

    // 推送镜像列表：GET /api/v4/projects/{url-encoded path}/remote_mirrors。
    #[tokio::test]
    async fn list_remote_mirrors_maps_gitlab_response() {
        let mut server = mockito::Server::new_async().await;
        let get = server
            .mock("GET", "/api/v4/projects/grp%2Fsub%2Fdemo/remote_mirrors")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[
                    {"id":1014864,"url":"https://user:token@example.com/gitlab/example.git","enabled":true,"last_error":"boom","last_update_at":"2026-01-02T03:04:05Z"},
                    {"id":2,"url":"https://example.com/gitlab/other.git","enabled":false,"last_error":null,"last_update_at":null}
                ]"#,
            )
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let mirrors = provider
            .list_push_mirrors("grp/sub", "demo")
            .await
            .expect("列表应成功");
        assert_eq!(mirrors.len(), 2);
        assert_eq!(mirrors[0].id, 1014864);
        assert_eq!(
            mirrors[0].url,
            "https://user:token@example.com/gitlab/example.git"
        );
        assert!(mirrors[0].force);
        assert_eq!(mirrors[0].number_of_failures, 1);
        assert_eq!(
            mirrors[0].last_update_at.as_deref(),
            Some("2026-01-02T03:04:05Z")
        );
        assert!(!mirrors[1].force);
        assert_eq!(mirrors[1].number_of_failures, 0);
        get.assert_async().await;
    }

    // 创建远程镜像：POST /api/v4/projects/{url-encoded path}/remote_mirrors，
    // 载荷 `{url: 带凭据目标地址, enabled: 强制标志}`。
    #[tokio::test]
    async fn add_remote_mirror_posts_url_and_enabled() {
        let mut server = mockito::Server::new_async().await;
        let post = server
            .mock("POST", "/api/v4/projects/alice%2Fdemo/remote_mirrors")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "url": "https://jetsung:TARGETTOK@host/owner/repo.git",
                "enabled": true,
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"id":42,"url":"https://jetsung:TARGETTOK@host/owner/repo.git","enabled":true}"#,
            )
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .add_push_mirror(
                "alice",
                "demo",
                "https://jetsung:TARGETTOK@host/owner/repo.git",
                true,
            )
            .await
            .expect("创建镜像应成功");
        post.assert_async().await;
    }

    // 删除远程镜像：DELETE /api/v4/projects/{url-encoded path}/remote_mirrors/{mirror_id}。
    #[tokio::test]
    async fn delete_remote_mirror_by_numeric_ref() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock(
                "DELETE",
                "/api/v4/projects/alice%2Fdemo/remote_mirrors/1014864",
            )
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .with_status(204)
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .delete_push_mirror("alice", "demo", "1014864")
            .await
            .expect("删除应成功");
        del.assert_async().await;
    }

    #[tokio::test]
    async fn update_sends_put_with_visibility() {
        let mut server = mockito::Server::new_async().await;
        let put = server
            .mock("PUT", "/api/v4/projects/grp%2Fsub%2Fdemo")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "description": "新描述",
                "visibility": "private",
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(project_json("demo"))
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .update_repo_metadata(
                "grp/sub",
                "demo",
                RepoMetadataUpdate {
                    description: Some("新描述".into()),
                    website: None,
                    private: true,
                },
            )
            .await
            .expect("更新应成功");
        put.assert_async().await;
    }

    #[tokio::test]
    async fn repo_exists_handles_404_and_200() {
        let mut server = mockito::Server::new_async().await;
        let hit = server
            .mock("GET", "/api/v4/projects/grp%2Fsub%2Fpresent")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(project_json("present"))
            .expect(1)
            .create_async()
            .await;
        let miss = server
            .mock("GET", "/api/v4/projects/grp%2Fsub%2Fmissing")
            .with_status(404)
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        assert!(
            provider
                .repo_exists("grp/sub", "present")
                .await
                .expect("200 应为存在")
        );
        assert!(
            !provider
                .repo_exists("grp/sub", "missing")
                .await
                .expect("404 应为不存在")
        );
        hit.assert_async().await;
        miss.assert_async().await;
    }

    // 删除用 `%2F` 编码的项目路径；202 视为成功；403 需点名 api scope 与 Owner。
    #[tokio::test]
    async fn delete_repo_encodes_nested_group_path() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v4/projects/grp%2Fsub%2Fdemo")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .with_status(202)
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .delete_repo("grp/sub", "demo")
            .await
            .expect("202 应视为删除成功");
        del.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_403_names_scope_and_owner() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v4/projects/alice%2Fdemo")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"403 Forbidden"}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .delete_repo("alice", "demo")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("alice/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("api"), "应提示令牌 scope：{text}");
        assert!(text.contains("Owner"), "应提示需 Owner 角色：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        del.assert_async().await;
    }

    // 迁移项目：PUT /projects/{id}/transfer，载荷 {"namespace": ...}；多段目标路径原样透传。
    #[tokio::test]
    async fn transfer_repo_encodes_project_path_and_namespace_body() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("PUT", "/api/v4/projects/grp%2Fsub%2Fdemo/transfer")
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "namespace": "group2/sub2",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(r#"{"name":"demo","path_with_namespace":"group2/sub2/demo"}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        provider
            .transfer_repo("grp/sub", "demo", "group2/sub2")
            .await
            .expect("2xx 应判为迁移成功");
        mock.assert_async().await;
    }

    // 非法目标在 provider 内零请求拒绝（与任务入口双重校验一致）。
    #[tokio::test]
    async fn transfer_repo_rejects_invalid_target_without_requests() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("PUT", "/api/v4/projects/alice%2Fdemo/transfer")
            .expect(0)
            .create_async()
            .await;
        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        for target in ["", "   ", "alice", "ALICE", "/grp", "a b"] {
            assert!(
                provider
                    .transfer_repo("alice", "demo", target)
                    .await
                    .is_err(),
                "目标 {target:?} 应被拒绝"
            );
        }
        mock.assert_async().await;
    }

    // 迁移失败：透传平台原文 + 追加 api 权限提示，且不含裸令牌。
    #[tokio::test]
    async fn transfer_repo_reports_platform_reason_and_masks_token() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("PUT", "/api/v4/projects/alice%2Fdemo/transfer")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"403 Forbidden"}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .transfer_repo("alice", "demo", "acme")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("迁移 GitLab 仓库 alice/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("api 权限"), "应提示令牌 scope：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        mock.assert_async().await;
    }

    // 建仓失败须透传 GitLab 响应体原文（如缺 api scope / 项目数上限）并追加权限提示。
    #[tokio::test]
    async fn create_repo_403_passes_through_body_with_scope_hint() {
        let mut server = mockito::Server::new_async().await;
        let create = server
            .mock("POST", "/api/v4/projects")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"message":"403 Forbidden - Your account has reached its project limit"}"#,
            )
            .expect(1)
            .create_async()
            .await;

        let provider = GitLabProvider::new(&server.url(), "abcdefgh1234", "jetsung");
        let text = provider
            .create_repo("jetsung", "demo", false, "描述")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("jetsung/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("project limit"), "应透传平台原文原因：{text}");
        assert!(text.contains("api"), "应提示令牌 scope：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        create.assert_async().await;
    }

    #[test]
    fn normalize_api_root_accepts_both_forms() {
        assert_eq!(
            normalize_api_root("https://gitlab.com"),
            "https://gitlab.com/api/v4"
        );
        assert_eq!(
            normalize_api_root("https://gitlab.com/api/v4"),
            "https://gitlab.com/api/v4"
        );
        assert_eq!(
            normalize_api_root("https://g.example.com/"),
            "https://g.example.com/api/v4"
        );
    }

    #[test]
    fn project_path_id_encodes_slash() {
        assert_eq!(project_path_id("grp/sub", "demo"), "grp%2Fsub%2Fdemo");
        assert_eq!(project_path_id("alice", "demo"), "alice%2Fdemo");
    }

    #[test]
    fn debug_never_contains_raw_token() {
        let provider = GitLabProvider::new("https://gitlab.com", "abcdefgh1234", "jetsung");
        assert!(!format!("{provider:?}").contains("abcdefgh1234"));
        assert!(format!("{provider:?}").contains("****1234"));
    }
}
