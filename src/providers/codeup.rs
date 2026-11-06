//! 云效 Codeup OpenAPI 的 `GitProvider` 实现。
//!
//! 依据参考实现：
//! - 鉴权：`x-yunxiao-token: <token>`，且请求必须带 `Referer`/`Origin: https://codeup.aliyun.com`
//! - 组织列表：`GET {domain}/oapi/v1/platform/organizations?perPage=100`
//! - 群组列表：`GET {domain}/oapi/v1/codeup/organizations/{orgId}/namespaces`
//! - 建仓：`POST {domain}/oapi/v1/codeup/organizations/{orgId}/repositories`
//!   （ownerPath 首段匹配组织名，完整 ownerPath 匹配群组；参考代码在创建载荷处截断，
//!   载荷按云效 OpenAPI 风格推导 `{name, path, namespace_id, visibility_level, description}`，
//!   **未经真实实例验证**，参见项目根 AGENTS.md）
//! - 列表：`GET /oapi/v1/codeup/organizations/{orgId}/repositories?page=&pageSize=` 合并全部组织

use std::fmt;

use async_trait::async_trait;
use reqwest::{Client, Method};
use serde::Deserialize;
use serde_json::json;

use super::GitProvider;
use crate::models::{RepoDetails, RepoMetadataUpdate, RepoSummary, mask_token};

/// 鉴权头名称。
const AUTH_HEADER: &str = "x-yunxiao-token";
/// 云效 API 必需的站点来源头。
const SITE_URL: &str = "https://codeup.aliyun.com";
/// 默认分页大小。
const DEFAULT_PAGE_LIMIT: u32 = 100;

/// 内部反序列化用：云效组织（实测 `id` 为 ObjectId 风格字符串）。
#[derive(Debug, Deserialize)]
struct CodeupOrg {
    id: String,
    name: String,
}

/// 内部反序列化用：云效群组。
#[derive(Debug, Deserialize)]
struct CodeupNamespace {
    #[serde(default)]
    id: Option<i64>,
    /// 相对路径（如 "sub"；当前匹配仅用全路径，保留以记录实测结构）。
    #[serde(default)]
    #[allow(dead_code)]
    path: Option<String>,
    /// 全路径（实测 `pathWithNamespace`/`fullPath`）。
    #[serde(default, alias = "fullPath")]
    path_with_namespace: Option<String>,
    #[serde(default, alias = "webUrl")]
    web_url: Option<String>,
}

/// 内部反序列化用：云效仓库对象（按实测响应校准：`visibility` 为字符串、无 `webUrl`
/// 而有 `httpUrlToRepo`、归属在 `pathWithNamespace`，未知字段忽略）。
#[derive(Debug, Deserialize)]
struct CodeupRepo {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    name: String,
    /// 相对路径（如 "atomgit-docs-scraper"）。
    #[serde(default)]
    path: String,
    /// 全路径（实测字段名为驼峰 `pathWithNamespace`；兼容 `fullPath`）——不能与 `path`
    /// 互为别名，实测响应两者并存，别名会触发 serde duplicate field 错误。
    #[serde(default, alias = "pathWithNamespace", alias = "fullPath")]
    path_with_namespace: String,
    #[serde(default)]
    description: Option<String>,
    /// 可见性：实测为字符串 `"private"` 等；兼容数字级别（0 私有 / 10 企业内 / 20 开源）。
    #[serde(default, alias = "visibilityLevel")]
    visibility: Option<serde_json::Value>,
    #[serde(default, alias = "webUrl")]
    web_url: Option<String>,
    #[serde(default, alias = "httpUrlToRepo")]
    http_url_to_repo: Option<String>,
    /// 实测响应 `lastActivityAt` 与 `updatedAt` 并存——不能共用同一字段（serde duplicate field）。
    #[serde(default, alias = "lastActivityAt")]
    last_activity_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

impl CodeupRepo {
    fn is_private(&self) -> bool {
        match &self.visibility {
            Some(serde_json::Value::String(v)) => v != "public",
            Some(serde_json::Value::Number(n)) => n.as_i64().map(|v| v < 20).unwrap_or(true),
            _ => true,
        }
    }

    fn web_page(&self) -> Option<String> {
        if let Some(url) = &self.web_url {
            return Some(url.clone());
        }
        // 实测无 webUrl：由 httpUrlToRepo 去掉 `.git` 得到网页地址。
        self.http_url_to_repo
            .as_deref()
            .map(|u| u.trim_end_matches(".git").to_string())
    }

    /// 归属路径（owner）：`pathWithNamespace` 去掉末段仓库名（如 `jetsung/jetsung`）。
    fn owner_path(&self) -> Option<String> {
        let full = if self.path_with_namespace.is_empty() {
            &self.path
        } else {
            &self.path_with_namespace
        };
        full.rsplit_once('/').map(|(owner, _)| owner.to_string())
    }
}

impl From<CodeupRepo> for RepoSummary {
    fn from(r: CodeupRepo) -> Self {
        let (private, web_url, owner) = (r.is_private(), r.web_page(), r.owner_path());
        let updated_at = r.updated_at.or(r.last_activity_at);
        Self {
            owner: owner.unwrap_or_default(),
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
            updated_at,
        }
    }
}

/// 云效平台 provider。
pub struct CodeupProvider {
    client: Client,
    /// API 域名（默认 `https://openapi-rdc.aliyuncs.com`）。
    domain: String,
    token: String,
    page_limit: u32,
}

impl fmt::Debug for CodeupProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeupProvider")
            .field("domain", &self.domain)
            .field("token", &mask_token(&self.token))
            .finish()
    }
}

/// 云效列表响应：兼容直接数组与 `{result: [...]}` 包装两种风格。
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MaybeList<T> {
    Direct(Vec<T>),
    Wrapped { result: Vec<T> },
}

impl<T> MaybeList<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            MaybeList::Direct(v) => v,
            MaybeList::Wrapped { result } => result,
        }
    }
}

impl CodeupProvider {
    /// 创建 provider；`base_url` 归一化去尾斜杠。
    pub fn new(base_url: &str, token: &str, proxy_url: Option<&str>) -> Self {
        Self::with_page_limit(base_url, token, proxy_url, DEFAULT_PAGE_LIMIT)
    }

    /// 同 [`CodeupProvider::new`]，但允许自定义分页大小（测试用）。
    pub fn with_page_limit(
        base_url: &str,
        token: &str,
        proxy_url: Option<&str>,
        page_limit: u32,
    ) -> Self {
        let client = super::build_client(proxy_url);
        Self {
            client,
            domain: normalize_domain(base_url),
            token: token.to_string(),
            page_limit,
        }
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        // Content-Type 由 `.json()` 设置，避免重复头。
        self.client
            .request(method, format!("{}{path}", self.domain))
            .header(AUTH_HEADER, self.token.clone())
            .header("Referer", SITE_URL)
            .header("Origin", SITE_URL)
    }

    /// 拉取组织列表。
    async fn organizations(&self) -> anyhow::Result<Vec<CodeupOrg>> {
        let list: MaybeList<CodeupOrg> = self
            .request(Method::GET, "/oapi/v1/platform/organizations?perPage=100")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(list.into_vec())
    }

    /// 拉取某组织的仓库（翻页）。
    async fn org_repos(&self, org_id: &str) -> anyhow::Result<Vec<CodeupRepo>> {
        let mut all = Vec::new();
        let mut page = 1u32;
        loop {
            let list: MaybeList<CodeupRepo> = self
                .request(
                    Method::GET,
                    &format!(
                        "/oapi/v1/codeup/organizations/{org_id}/repositories?page={page}&pageSize={}",
                        self.page_limit
                    ),
                )
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let items = list.into_vec();
            let empty = items.is_empty();
            all.extend(items);
            if empty {
                break;
            }
            page += 1;
        }
        Ok(all)
    }

    /// owner 匹配组织：ownerPath 首段与组织名不区分大小写比较。
    async fn find_org(&self, owner: &str) -> anyhow::Result<CodeupOrg> {
        let first = owner.split('/').next().unwrap_or_default().to_lowercase();
        let orgs = self.organizations().await?;
        orgs.into_iter()
            .find(|o| o.name.to_lowercase() == first)
            .ok_or_else(|| anyhow::anyhow!("Codeup 未找到组织 {first}"))
    }

    /// owner 匹配群组 id（完整 ownerPath 匹配；owner 为单段时无需群组）。
    async fn namespace_id_for(&self, org_id: &str, owner: &str) -> anyhow::Result<Option<i64>> {
        if !owner.contains('/') {
            return Ok(None);
        }
        let list: MaybeList<CodeupNamespace> = self
            .request(
                Method::GET,
                &format!("/oapi/v1/codeup/organizations/{org_id}/namespaces"),
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let owner_lower = owner.to_lowercase();
        Ok(list
            .into_vec()
            .into_iter()
            .find(|ns| {
                let full = ns
                    .path_with_namespace
                    .as_deref()
                    .map(|p| p.to_lowercase())
                    .unwrap_or_default();
                full == owner_lower
                    || ns
                        .web_url
                        .as_deref()
                        .map(|w| w.to_lowercase().contains(&owner_lower))
                        .unwrap_or(false)
            })
            .and_then(|ns| ns.id))
    }
}

/// 显示路径剥离组织前缀（大小写不敏感）：`jetsung/jetsung/demo` + 组织 `jetsung`
/// → `jetsung/demo`；不匹配时原样返回。仅用于展示，数据层保留完整路径。
fn strip_org_prefix(full: &str, org_name: &str) -> String {
    let prefix = format!("{}/", org_name.to_lowercase());
    if full.to_lowercase().starts_with(&prefix) {
        full[prefix.len()..].to_string()
    } else {
        full.to_string()
    }
}

/// 归一化 Codeup API 域名：去尾斜杠。
fn normalize_domain(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_string()
}

#[async_trait]
impl GitProvider for CodeupProvider {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>> {
        let orgs = self.organizations().await?;
        let mut all = Vec::new();
        for org in orgs {
            for repo in self.org_repos(&org.id).await? {
                let mut summary = RepoSummary::from(repo);
                if summary.owner.is_empty() {
                    summary.owner = org.name.clone();
                }
                // 展示路径去掉组织前缀（组织名与内部群组常同名，显示冗余）；
                // owner 保留完整路径，供详情/更新等 API 按 URL 编码路径定位。
                summary.full_name = strip_org_prefix(&summary.full_name, &org.name);
                all.push(summary);
            }
        }
        tracing::info!(
            total = all.len(),
            token = %mask_token(&self.token),
            "已拉取 Codeup 全部仓库"
        );
        Ok(all)
    }

    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails> {
        let org = self.find_org(owner).await?;
        let repo = self
            .org_repos(&org.id)
            .await?
            .into_iter()
            .find(|r| r.path == name || r.name == name)
            .ok_or_else(|| anyhow::anyhow!("Codeup 组织 {} 下未找到仓库 {name}", org.name))?;
        let (private, web_url) = (repo.is_private(), repo.web_page());
        Ok(RepoDetails {
            owner: repo.owner_path().unwrap_or_else(|| owner.to_string()),
            name: repo.name,
            full_name: if repo.path_with_namespace.is_empty() {
                owner.to_string()
            } else {
                repo.path_with_namespace
            },
            description: repo.description,
            website: None,
            private,
            default_branch: None,
            html_url: web_url,
            updated_at: repo.updated_at.or(repo.last_activity_at),
        })
    }

    async fn update_repo_metadata(
        &self,
        owner: &str,
        name: &str,
        meta: RepoMetadataUpdate,
    ) -> anyhow::Result<()> {
        // 云效更新接口按 OpenAPI 风格推导（参考代码未提供），待真实实例验证。
        let org = self.find_org(owner).await?;
        let repo = self
            .org_repos(&org.id)
            .await?
            .into_iter()
            .find(|r| r.path == name || r.name == name)
            .ok_or_else(|| anyhow::anyhow!("Codeup 组织 {} 下未找到仓库 {name}", org.name))?;
        let repo_id = repo
            .id
            .ok_or_else(|| anyhow::anyhow!("仓库 {name} 缺少 id"))?;
        let resp = self
            .request(
                Method::PUT,
                &format!(
                    "/oapi/v1/codeup/organizations/{}/repositories/{repo_id}",
                    org.id
                ),
            )
            .json(&json!({
                "description": meta.description,
                "visibility_level": if meta.private { 0 } else { 20 },
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(super::status_err(
                &format!("更新 Codeup 仓库 {owner}/{name} 元数据"),
                resp.status(),
            ));
        }
        Ok(())
    }

    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool> {
        let org = self.find_org(owner).await?;
        let exists = self.org_repos(&org.id).await?.into_iter().any(|r| {
            (r.path == name || r.name == name) && r.owner_path().map(|o| o == owner).unwrap_or(true)
        });
        Ok(exists)
    }

    async fn create_repo(
        &self,
        owner: &str,
        name: &str,
        private: bool,
        description: &str,
    ) -> anyhow::Result<()> {
        let org = self.find_org(owner).await?;
        let namespace_id = self.namespace_id_for(&org.id, owner).await?;
        // 多段 owner 必须落到对应群组：查不到群组时若照样发请求（namespace_id 为空），
        // 仓库会静默建到组织根，路径与镜像目标地址不符——宁可失败也不建错位置。
        if owner.contains('/') && namespace_id.is_none() {
            anyhow::bail!("Codeup 未找到群组 {owner}，请检查镜像目标路径的团队前缀");
        }
        self.request(
            Method::POST,
            &format!("/oapi/v1/codeup/organizations/{}/repositories", org.id),
        )
        .json(&json!({
            "name": name,
            "path": name,
            "namespace_id": namespace_id,
            "visibility_level": if private { 0 } else { 20 },
            "description": description,
        }))
        .send()
        .await?
        .error_for_status()
        .map_err(|e| anyhow::anyhow!("创建 Codeup 仓库 {owner}/{name} 失败：{e}"))?;
        tracing::info!(owner, name, private, "已在 Codeup 创建仓库");
        Ok(())
    }

    /// 删除仓库：`DELETE /oapi/v1/codeup/organizations/{orgId}/repositories/{repositoryId}`，
    /// 其中 `repositoryId` 是内部数字 id（非路径），故先定位组织与仓库再发请求。
    /// 归属匹配沿用 `repo_exists` 的判据（仓库名 + 完整 owner 路径）：Codeup 允许不同群组
    /// 下同名仓库，只按名字匹配会删错仓库。未命中时直接报错，**一个 DELETE 都不发**。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()> {
        let org = self.find_org(owner).await?;
        let repo = self
            .org_repos(&org.id)
            .await?
            .into_iter()
            .find(|r| {
                (r.path == name || r.name == name)
                    && r.owner_path().map(|o| o == owner).unwrap_or(true)
            })
            .ok_or_else(|| anyhow::anyhow!("Codeup 未找到仓库 {owner}/{name}，未发起删除"))?;
        let repo_id = repo
            .id
            .ok_or_else(|| anyhow::anyhow!("Codeup 仓库 {owner}/{name} 缺少内部 id，无法删除"))?;
        let resp = self
            .request(
                Method::DELETE,
                &format!(
                    "/oapi/v1/codeup/organizations/{}/repositories/{repo_id}",
                    org.id
                ),
            )
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err_with_body(
                &format!("删除 Codeup 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await);
        }
        // 2xx 还要求 `result == true`：云效写操作会在权限不足时回 200 + `{"result":false}`，
        // 只看状态码会误报成功并把列表里的行连同缓存一起抹掉。
        let body = resp.text().await.unwrap_or_default();
        let value: serde_json::Value =
            serde_json::from_str(body.trim()).unwrap_or(serde_json::Value::Null);
        if value.get("result").and_then(serde_json::Value::as_bool) != Some(true) {
            let reason = ["errorMessage", "message", "errorCode"]
                .iter()
                .find_map(|key| value.get(*key).and_then(serde_json::Value::as_str))
                .map(|m| super::redact_secrets(m.to_string(), &[self.token.as_str()]))
                .unwrap_or_else(|| "平台未返回 result=true".to_string());
            anyhow::bail!("删除 Codeup 仓库 {owner}/{name} 未生效：{reason}");
        }
        tracing::info!(owner, name, repo_id = %repo_id, "已删除 Codeup 仓库");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orgs_json() -> String {
        r#"[{"id": "6815d57c0bd1e62a78d8f275", "name": "JetsungOrg"}]"#.to_string()
    }

    fn repo_json(name: &str) -> String {
        format!(
            r#"{{"id": 9{i}, "name": "{name}", "path": "{name}", "description": "{name} 描述", "visibility": "private", "httpUrlToRepo": "https://codeup.aliyun.com/jetsung-org/{name}.git", "pathWithNamespace": "JetsungOrg/jetsung/{name}", "lastActivityAt": "2026-01-01T00:00:00+08:00", "updatedAt": "2026-01-02T03:04:05+08:00"}}"#,
            i = name.len()
        )
    }

    fn repos_body() -> String {
        format!("[{}, {}]", repo_json("alpha"), repo_json("beta"))
    }

    /// 「定位可删除仓库」前置的两级列表：组织 + 仓库第一页（内容由调用方给）+ 空第二页。
    async fn mock_org_and_repos(server: &mut mockito::Server, repos: &str) {
        server
            .mock("GET", "/oapi/v1/platform/organizations")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(orgs_json())
            .create_async()
            .await;
        for page in ["1", "2"] {
            let body = if page == "1" {
                repos.to_string()
            } else {
                "[]".to_string()
            };
            server
                .mock(
                    "GET",
                    "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories",
                )
                .match_query(mockito::Matcher::Regex(format!(
                    "^page={page}&pageSize=50$"
                )))
                .with_status(200)
                .with_header("content-type", "application/json")
                .with_body(body)
                .create_async()
                .await;
        }
    }

    /// 内部 id 为 123、归属 `JetsungOrg/hello` 的仓库（删除用例的数据源）。
    const ONE_WORLD_REPO: &str = r#"[{"id": 123, "name": "world", "path": "world", "pathWithNamespace": "JetsungOrg/hello/world", "visibility": "private"}]"#;

    #[tokio::test]
    async fn fetch_repos_merges_org_repositories() {
        let mut server = mockito::Server::new_async().await;
        let orgs = server
            .mock("GET", "/oapi/v1/platform/organizations")
            .match_query(mockito::Matcher::UrlEncoded("perPage".into(), "100".into()))
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_header("Referer", SITE_URL)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(orgs_json())
            .expect_at_least(1)
            .create_async()
            .await;
        let repos = server
            .mock(
                "GET",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories",
            )
            .match_query(mockito::Matcher::Regex("^page=1&pageSize=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repos_body())
            .expect(1)
            .create_async()
            .await;
        let empty = server
            .mock(
                "GET",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories",
            )
            .match_query(mockito::Matcher::Regex("^page=2&pageSize=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"result": []}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = CodeupProvider::with_page_limit(&server.url(), "abcdefgh1234", None, 50);
        let list = provider.fetch_repos().await.expect("拉取应成功");
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0].owner, "JetsungOrg/jetsung",
            "owner 保留完整归属路径"
        );
        assert_eq!(list[0].full_name, "jetsung/alpha", "显示路径应剥离组织前缀");
        assert_eq!(
            list[0].web_url.as_deref(),
            Some("https://codeup.aliyun.com/jetsung-org/alpha")
        );
        assert!(list[0].private, "visibility=private 应为私有");
        orgs.assert_async().await;
        repos.assert_async().await;
        empty.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_uses_org_and_namespace() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/oapi/v1/platform/organizations")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(orgs_json())
            .create_async()
            .await;
        server
            .mock("GET", "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/namespaces")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"[{"id": 88, "kind": "group", "path": "sub", "pathWithNamespace": "JetsungOrg/sub", "fullPath": "JetsungOrg/sub", "webUrl": "https://codeup.aliyun.com/JetsungOrg/sub"}]"#)
            .create_async()
            .await;
        let create = server
            .mock(
                "POST",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories",
            )
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "path": "demo",
                "namespace_id": 88,
                "visibility_level": 20,
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo"))
            .expect(1)
            .create_async()
            .await;

        let provider = CodeupProvider::new(&server.url(), "abcdefgh1234", None);
        provider
            .create_repo("JetsungOrg/sub", "demo", false, "源仓库描述")
            .await
            .expect("建仓应成功");
        create.assert_async().await;
    }

    #[test]
    fn debug_namespace_deserialization() {
        let body = r#"[{"id": 88, "kind": "group", "path": "sub", "pathWithNamespace": "JetsungOrg/sub", "fullPath": "JetsungOrg/sub", "webUrl": "https://codeup.aliyun.com/JetsungOrg/sub"}]"#;
        let v: serde_json::Value = serde_json::from_str(body).expect("json");
        eprintln!("=== value ok: {v:?}");
        let direct: Result<Vec<CodeupNamespace>, _> = serde_json::from_str(body);
        eprintln!("=== direct: {direct:?}");
        let list: Result<MaybeList<CodeupNamespace>, _> = serde_json::from_str(body);
        eprintln!("=== maybe: {list:?}");
        assert!(list.is_ok());
    }

    #[tokio::test]
    async fn create_repo_without_matching_group_fails_and_posts_nothing() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/oapi/v1/platform/organizations")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(orgs_json())
            .create_async()
            .await;
        server
            .mock("GET", "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/namespaces")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"[{"id": 88, "kind": "group", "path": "sub", "pathWithNamespace": "JetsungOrg/sub", "fullPath": "JetsungOrg/sub"}]"#)
            .create_async()
            .await;
        let create = server
            .mock("POST", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;

        let provider = CodeupProvider::new(&server.url(), "abcdefgh1234", None);
        let err = provider
            .create_repo("JetsungOrg/absent", "demo", false, "d")
            .await
            .expect_err("群组未命中应报错，不得静默建到组织根");
        assert!(
            err.to_string().contains("JetsungOrg/absent"),
            "错误需点名 owner 路径：{err}"
        );
        create.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_single_segment_owner_omits_namespace() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/oapi/v1/platform/organizations")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(orgs_json())
            .create_async()
            .await;
        let namespaces = server
            .mock("GET", mockito::Matcher::Regex(r".*namespaces.*".into()))
            .expect(0)
            .create_async()
            .await;
        let create = server
            .mock(
                "POST",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories",
            )
            .match_body(mockito::Matcher::PartialJsonString(
                r#"{"name":"demo","path":"demo","namespace_id":null}"#.to_string(),
            ))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo"))
            .expect(1)
            .create_async()
            .await;

        let provider = CodeupProvider::new(&server.url(), "abcdefgh1234", None);
        provider
            .create_repo("JetsungOrg", "demo", true, "d")
            .await
            .expect("单段 owner 应可建仓");
        namespaces.assert_async().await;
        create.assert_async().await;
    }

    #[tokio::test]
    async fn repo_exists_compares_full_owner_path() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("GET", "/oapi/v1/platform/organizations")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(orgs_json())
            .create_async()
            .await;
        server
            .mock("GET", "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories")
            .match_query(mockito::Matcher::Regex("^page=1&pageSize=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[{"id": 7, "name": "world", "path": "world", "pathWithNamespace": "JetsungOrg/hello/world", "visibility": "private", "httpUrlToRepo": "https://codeup.aliyun.com/JetsungOrg/hello/world.git"}]"#,
            )
            .create_async()
            .await;
        // 分页拉取到空页才停：第二页必须给空数组。
        server
            .mock(
                "GET",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories",
            )
            .match_query(mockito::Matcher::Regex("^page=2&pageSize=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .create_async()
            .await;

        let provider = CodeupProvider::with_page_limit(&server.url(), "abcdefgh1234", None, 50);
        assert!(
            provider
                .repo_exists("JetsungOrg/hello", "world")
                .await
                .expect("查询"),
            "完整归属路径下应判定存在"
        );
        assert!(
            !provider
                .repo_exists("JetsungOrg/other", "world")
                .await
                .expect("查询"),
            "归属路径不同不得误判为存在"
        );
    }

    #[tokio::test]
    async fn push_mirror_ops_are_rejected_without_network() {
        let mut server = mockito::Server::new_async().await;
        // 任何一条请求都不该发出：一个 mock 都不设，用 expect(0) 兜住全部路径。
        let any = server
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let any_post = server
            .mock("POST", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let provider = CodeupProvider::new(&server.url(), "abcdefgh1234", None);
        let listed = provider.list_push_mirrors("jetsung", "world").await;
        let added = provider
            .add_push_mirror(
                "jetsung",
                "world",
                "https://u:t@host/jetsung/hello/world.git",
                false,
            )
            .await;
        let deleted = provider.delete_push_mirror("jetsung", "world", "1").await;
        for result in [listed.map(|_| ()), added, deleted] {
            let err = result.expect_err("Codeup 不支持推送镜像");
            assert!(
                err.to_string().contains("不支持推送镜像"),
                "错误文案应统一：{err}"
            );
        }
        any.assert_async().await;
        any_post.assert_async().await;
    }

    // Codeup 删除要用内部数字 id：先查组织与仓库列表定位，归属不符时一个 DELETE 都不发。
    #[tokio::test]
    async fn delete_repo_resolves_internal_id_before_delete() {
        let mut server = mockito::Server::new_async().await;
        mock_org_and_repos(&mut server, ONE_WORLD_REPO).await;
        let del = server
            .mock(
                "DELETE",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories/123",
            )
            .match_header(AUTH_HEADER, "abcdefgh1234")
            .match_header("Referer", SITE_URL)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"result":true}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = CodeupProvider::with_page_limit(&server.url(), "abcdefgh1234", None, 50);
        provider
            .delete_repo("JetsungOrg/hello", "world")
            .await
            .expect("删除应成功");
        del.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_missing_target_sends_no_delete() {
        let mut server = mockito::Server::new_async().await;
        mock_org_and_repos(&mut server, ONE_WORLD_REPO).await;
        let any_delete = server
            .mock("DELETE", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;

        // 同名但归属不同：不得误删他人仓库。
        let provider = CodeupProvider::with_page_limit(&server.url(), "abcdefgh1234", None, 50);
        let err = provider
            .delete_repo("JetsungOrg/other", "world")
            .await
            .expect_err("归属不符应报错且不发删除");
        assert!(err.to_string().contains("未发起删除"), "{err}");
        any_delete.assert_async().await;
    }

    // 200 + `result:false` 不是成功：只看状态码会误报并抹掉列表行。
    #[tokio::test]
    async fn delete_repo_rejects_200_with_false_result() {
        let mut server = mockito::Server::new_async().await;
        mock_org_and_repos(&mut server, ONE_WORLD_REPO).await;
        let del = server
            .mock(
                "DELETE",
                "/oapi/v1/codeup/organizations/6815d57c0bd1e62a78d8f275/repositories/123",
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"result":false,"errorMessage":"operator has no permission"}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = CodeupProvider::with_page_limit(&server.url(), "abcdefgh1234", None, 50);
        let err = provider
            .delete_repo("JetsungOrg/hello", "world")
            .await
            .expect_err("result=false 应上抛");
        let text = err.to_string();
        assert!(text.contains("未生效"), "{text}");
        assert!(text.contains("operator has no permission"), "{text}");
        del.assert_async().await;
    }

    #[test]
    fn debug_never_contains_raw_token() {
        let provider =
            CodeupProvider::new("https://openapi-rdc.aliyuncs.com", "abcdefgh1234", None);
        assert!(!format!("{provider:?}").contains("abcdefgh1234"));
        assert!(format!("{provider:?}").contains("****1234"));
    }
}
