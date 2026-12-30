//! AtomGit v5 API 的 `GitProvider` 实现。
//!
//! 依据参考实现与开放平台惯例：
//! - 鉴权：`Authorization: Bearer <token>`
//! - 建仓：`POST /api/v5/user/repos`（owner 为配置用户名）或 `POST /api/v5/orgs/{owner}/repos`
//!   载荷 `{name, path, public, auto_init, default_branch, description}`，`public` 为数字（1=公开）
//! - 列表：`GET /api/v5/user/repos?page=&per_page=` 翻页直到空页

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;

use super::GitProvider;
use crate::models::{PushMirrorInfo, RepoDetails, RepoMetadataUpdate, RepoSummary, mask_token};

/// AtomGit 对**创建推送镜像**的速率限制：滑动一分钟内最多 5 次。
/// 客户端主动排队（而非撞上限后被拒），连续创建时自动等待。
const MIRROR_WRITE_LIMIT: usize = 5;
/// AtomGit 对**单个仓库**推送镜像的总量限制：最多同时存在 5 条。
/// 公开供 UI 侧据此禁用「添加」并在请求前拦截（超额创建会被平台拒绝）。
pub const MIRROR_TOTAL_LIMIT: usize = 5;
/// 镜像写入的滑动窗口长度。
const MIRROR_WRITE_WINDOW: Duration = Duration::from_secs(60);

/// 全进程共享的「创建推送镜像」调用时刻。provider 每次派发都会新建实例，
/// 窗口状态必须放在实例之外，跨仓库的连续批量保存才能一起排队。
static MIRROR_WRITES: Mutex<Vec<Instant>> = Mutex::new(Vec::new());

/// 滑动窗口限流判定：`ages` 为各次调用距今的时长（窗口外的过期项会被剔除）。
/// 返回 `None` 表示额度未用完、可立即发起；返回 `Some(d)` 表示需等待 `d`（最早一次
/// 移出窗口的时间）后重试。
fn mirror_write_wait(ages: &[Duration], limit: usize, window: Duration) -> Option<Duration> {
    let fresh: Vec<Duration> = ages.iter().copied().filter(|age| *age < window).collect();
    if fresh.len() < limit {
        return None;
    }
    let oldest = *fresh.iter().max()?;
    // 下限 200ms：避免刚过期时窗口剩余时间趋近 0 造成空转。
    Some((window.saturating_sub(oldest)).max(Duration::from_millis(200)))
}

/// 占用一个创建额度：窗口内未满上限则记录当前时刻并返回 `None`（立即放行）；
/// 已满则返回需等待时长（不记录，调用方等待后重试）。
fn take_mirror_write_slot() -> Option<Duration> {
    let mut calls = MIRROR_WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    calls.retain(|t| t.elapsed() < MIRROR_WRITE_WINDOW);
    let ages: Vec<Duration> = calls.iter().map(Instant::elapsed).collect();
    match mirror_write_wait(&ages, MIRROR_WRITE_LIMIT, MIRROR_WRITE_WINDOW) {
        Some(wait) => Some(wait),
        None => {
            calls.push(Instant::now());
            None
        }
    }
}

/// 达到每分钟上限时主动等待（锁不在持有期间跨越 `await`）。
async fn acquire_mirror_write_slot() {
    while let Some(wait) = take_mirror_write_slot() {
        tracing::info!(
            wait_secs = wait.as_secs(),
            "AtomGit 创建推送镜像已达每分钟 {MIRROR_WRITE_LIMIT} 次上限，排队等待"
        );
        tokio::time::sleep(wait).await;
    }
}

/// 鉴权头名称。
const AUTH_HEADER: &str = "Authorization";

/// AtomGit 平台 provider。
/// 默认分页大小。
const DEFAULT_PAGE_LIMIT: u32 = 50;

/// 内部反序列化用：AtomGit 仓库对象（真实响应中可见性为 `private` 布尔；未知字段一律忽略）。
#[derive(Debug, Deserialize)]
struct AtomGitRepo {
    /// 平台内部数字 id（网页端内部 API 用它寻址项目，路径形式会被 WAF 拦截）。
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    name: String,
    /// 仓库 URL 路径段（可与 `name` 不同，如 `UniDNS` vs `unidns`）。
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    owner: Option<AtomGitOwner>,
    #[serde(default)]
    namespace: Option<AtomGitNamespace>,
    #[serde(default)]
    permission: Option<AtomGitPermissions>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    website: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    private: Option<bool>,
    #[serde(default)]
    html_url: Option<String>,
    /// 仓库网页地址（真实响应字段 `web_url`）。
    #[serde(default)]
    web_url: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

/// 内部反序列化用：归属者信息。
#[derive(Debug, Deserialize)]
struct AtomGitOwner {
    login: Option<String>,
    username: Option<String>,
    path: Option<String>,
}

/// 内部反序列化用：命名空间（多级归属路径）。
#[derive(Debug, Deserialize)]
struct AtomGitNamespace {
    #[serde(default)]
    path: Option<String>,
}

/// 内部反序列化用：当前用户信息。
#[derive(Debug, Deserialize)]
struct AtomGitUser {
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    username: Option<String>,
}

/// 内部反序列化用：当前令牌对仓库的权限（单数字段 `permission`：admin/push/pull）。
#[derive(Debug, Deserialize)]
struct AtomGitPermissions {
    #[serde(default)]
    admin: Option<bool>,
}

/// 旧缓存归一化：历史版本把创建者写进了 `owner`、把显示名写进了 `name`。
/// 启动后（刷新之前）也要能正确寻址：`owner` 按 `full_name` 归属修正，
/// `name` 按 `path`（API 寻址段）修正，避免用创建者/显示名命中 404 或同名旧项目。
#[allow(dead_code)]
pub fn normalize_cached_repos(repos: &mut [RepoSummary]) {
    for repo in repos {
        if !repo.path.is_empty() && repo.name != repo.path {
            repo.name = repo.path.clone();
        }
        if let Some(owner) = super::owner_from_full_name(&repo.full_name)
            && repo.owner != owner
        {
            repo.owner = owner;
        }
    }
}

impl AtomGitRepo {
    /// 当前令牌是否具有管理权限；权限字段缺失时保守保留。
    fn can_admin(&self) -> bool {
        self.permission
            .as_ref()
            .and_then(|p| p.admin)
            .unwrap_or(true)
    }

    /// 仓库归属：优先命名空间路径（仓库真实归属），其次 `full_name` 去掉末段，
    /// 最后才回退 `owner`。AtomGit 的 `owner` 是仓库创建者，仓库转移到其他用户/组织后
    /// 它不会变化，因此不能用来寻址或生成镜像目标路径。
    fn owner_login(&self) -> String {
        if let Some(ns) = &self.namespace
            && let Some(path) = &ns.path
        {
            let path = path.trim().trim_matches('/');
            if !path.is_empty() {
                return path.to_string();
            }
        }
        if let Some(owner) = super::owner_from_full_name(&self.full_name) {
            return owner;
        }
        if let Some(owner) = &self.owner
            && let Some(login) = owner
                .login
                .as_deref()
                .or(owner.username.as_deref())
                .or(owner.path.as_deref())
            && !login.is_empty()
        {
            return login.to_string();
        }
        String::new()
    }

    fn is_private(&self) -> bool {
        self.private.unwrap_or(false)
    }

    fn website(&self) -> Option<String> {
        self.website.clone().or_else(|| self.homepage.clone())
    }
}

impl From<AtomGitRepo> for RepoSummary {
    fn from(r: AtomGitRepo) -> Self {
        let (website, private, owner, web_url) =
            (r.website(), r.is_private(), r.owner_login(), r.web_url);
        // 镜像场景按 URL 路径寻址；响应缺失/为空时回退显示名。
        let path = r
            .path
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| r.name.clone());
        Self {
            owner,
            // AtomGit 的 `name` 是显示名（如 `FlowAnvil`），`path` 才是 API 寻址段
            // （如 `.github`）。`RepoSummary.name` 在全应用里被当作寻址段使用
            // （详情/更新/删除/建仓），因此这里必须取 `path`，显示走 `full_name`。
            name: path.clone(),
            path,
            full_name: r.full_name,
            description: r.description,
            website,
            private,
            web_url,
            push_mirrors: Vec::new(),
            updated_at: r.updated_at,
        }
    }
}

impl From<AtomGitRepo> for RepoDetails {
    fn from(r: AtomGitRepo) -> Self {
        let (website, private, owner) = (r.website(), r.is_private(), r.owner_login());
        // 与 `RepoSummary` 一致：`name` 用 API 寻址段（`path`），不用显示名。
        let path = r
            .path
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| r.name.clone());
        Self {
            owner,
            name: path,
            full_name: r.full_name,
            description: r.description,
            website,
            private,
            default_branch: None,
            html_url: r.html_url,
            updated_at: r.updated_at,
        }
    }
}

/// AtomGit 平台 provider。
pub struct AtomGitProvider {
    client: super::ApiClient,
    /// 归一化后的 API 根，形如 `https://api.atomgit.com/api/v5`。
    api_root: String,
    /// 网页端内部 API 根（镜像创建等网页能力；默认 `https://web-api.atomgit.com`）。
    web_api_base: String,
    token: String,
    /// 网页令牌（网页端内部 API 的登录态 Bearer，用于镜像创建/删除；API token 不同）。
    web_token: String,
    /// 平台配置的用户名（建仓时用于区分 user/orgs 端点；为空则运行期查询）。
    username: String,
    page_limit: u32,
}

impl fmt::Debug for AtomGitProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomGitProvider")
            .field("api_root", &self.api_root)
            .field("token", &mask_token(&self.token))
            .finish()
    }
}

impl AtomGitProvider {
    /// 创建 provider；`base_url` 可为 API 根（`https://api.atomgit.com` 或带 `/api/v5`），内部统一归一化。
    /// `web_token` 为网页端内部 API 的登录态（镜像创建/删除用，API token 不同）。
    pub fn new(base_url: &str, token: &str, username: &str, web_token: &str) -> Self {
        Self::with_page_limit(base_url, token, username, web_token, DEFAULT_PAGE_LIMIT)
    }

    /// 同 [`AtomGitProvider::new`]，但允许自定义分页大小（测试用）。
    pub fn with_page_limit(
        base_url: &str,
        token: &str,
        username: &str,
        web_token: &str,
        page_limit: u32,
    ) -> Self {
        let client = super::build_client();
        Self {
            client,
            api_root: normalize_api_root(base_url),
            web_api_base: "https://web-api.atomgit.com".to_string(),
            token: token.to_string(),
            web_token: web_token.to_string(),
            username: username.to_string(),
            page_limit,
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.api_root))
            .header(AUTH_HEADER, format!("Bearer {}", self.token))
    }

    /// 获取当前令牌所属用户登录名（建仓端点判定用）。
    async fn current_login(&self) -> anyhow::Result<String> {
        let user: AtomGitUser = self
            .get("/user")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let login = user.login.or(user.username).unwrap_or_default();
        if login.is_empty() {
            anyhow::bail!("AtomGit 未返回当前用户登录名");
        }
        Ok(login)
    }

    /// 建仓端点判定使用的用户名：优先配置的用户名，否则运行期查询。
    async fn effective_username(&self) -> anyhow::Result<String> {
        if !self.username.is_empty() {
            return Ok(self.username.clone());
        }
        self.current_login().await
    }

    /// 取仓库的平台内部数字 id。网页端内部 API（推送镜像增删）用数字 id 寻址，
    /// 用 `owner%2Frepo` 路径时，仓库名含点（如 `.github`）会被 CloudWAF 直接拦成
    /// 418 teapot，数字 id 不受该规则影响。
    async fn web_project_id(&self, owner: &str, repo: &str) -> anyhow::Result<u64> {
        let info: AtomGitRepo = self
            .get(&format!("/repos/{owner}/{repo}"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        info.id
            .ok_or_else(|| anyhow::anyhow!("AtomGit 未返回仓库 {owner}/{repo} 的数字 id"))
    }
}

/// 归一化 AtomGit API 根：去尾斜杠、去掉已有 `/api/v5` 后缀后统一补回。
fn normalize_api_root(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/api/v5").unwrap_or(trimmed);
    format!("{trimmed}/api/v5")
}

#[async_trait]
impl GitProvider for AtomGitProvider {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>> {
        let mut all = Vec::new();
        let mut page = 1u32;
        loop {
            let items: Vec<AtomGitRepo> = self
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
            "已拉取 AtomGit 全部仓库"
        );
        Ok(all)
    }

    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails> {
        let repo: AtomGitRepo = self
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
        // `name` 参数是 API 寻址段（`path`）。载荷里的 `name` 是仓库显示名，二者可不同
        // （如 `FlowAnvil` 与 `.github`）；先取一次详情，避免编辑描述时把显示名改掉。
        // 详情取不到时退回寻址段——最坏情况只是显示名变成路径段，不影响寻址。
        let display_name = match self.get(&format!("/repos/{owner}/{name}")).send().await {
            Ok(resp) if resp.status().is_success() => resp
                .json::<AtomGitRepo>()
                .await
                .ok()
                .map(|r| r.name)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| name.to_string()),
            _ => name.to_string(),
        };
        // 载荷依据上游 AtomGit OpenAPI「更新仓库设置」（索引见 docs/API.md）：name 必填、private 为布尔、主页为 homepage。
        self.client
            .patch(format!("{}/repos/{owner}/{name}", self.api_root))
            .header(AUTH_HEADER, format!("Bearer {}", self.token))
            .json(&json!({
                "name": display_name,
                "description": meta.description,
                "homepage": meta.website,
                "private": meta.private,
            }))
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("更新 AtomGit 仓库 {owner}/{name} 元数据失败：{e}"))?;
        Ok(())
    }

    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool> {
        let resp = self.get(&format!("/repos/{owner}/{name}")).send().await?;
        match resp.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => Err(anyhow::anyhow!(
                "查询 AtomGit 仓库 {owner}/{name} 失败：HTTP {status}"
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
        let (url, payload) = if owner == username {
            (
                format!("{}/user/repos", self.api_root),
                json!({
                    "name": name,
                    "path": name,
                    "public": if private { 0 } else { 1 },
                    "auto_init": false,
                    "default_branch": "main",
                    "description": description,
                }),
            )
        } else {
            (
                format!("{}/orgs/{}/repos", self.api_root, owner),
                json!({
                    "name": name,
                    "path": name,
                    "public": if private { 0 } else { 1 },
                    "auto_init": false,
                    "default_branch": "main",
                    "description": description,
                }),
            )
        };
        self.client
            .post(url)
            .header(AUTH_HEADER, format!("Bearer {}", self.token))
            .json(&payload)
            .send()
            .await?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("创建 AtomGit 仓库 {owner}/{name} 失败：{e}"))?;
        tracing::info!(owner, name, private, "已在 AtomGit 创建仓库");
        Ok(())
    }

    /// 删除仓库：`DELETE /api/v5/repos/{owner}/{repo}`（成功返回 200 + `{}`）。
    /// 端点形态与 v5 建仓/详情同族，**未经真实实例验证**。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()> {
        let resp = self
            .client
            .delete(format!(
                "{}/repos/{}",
                self.api_root,
                super::encode_repo_path(owner, name)
            ))
            .header(AUTH_HEADER, format!("Bearer {}", self.token))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err_with_body(
                &format!("删除 AtomGit 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await);
        }
        tracing::info!(owner, name, "已删除 AtomGit 仓库");
        Ok(())
    }

    /// 迁移仓库：`POST /repos/{owner}/{repo}/transfer`，载荷 `{"new_owner": ...}`。
    ///
    /// `name` 参数沿用本平台寻址约定：必须是 API 寻址段 `path`（显示名会 404）。
    /// 文档另有 query `access_token` 形态，与既有 `/repos` 系列一致先沿用 Bearer 头。
    async fn transfer_repo(&self, owner: &str, name: &str, new_owner: &str) -> anyhow::Result<()> {
        let target = super::validate_transfer_target(owner, new_owner)?;
        let resp = self
            .client
            .post(format!(
                "{}/repos/{}/transfer",
                self.api_root,
                super::encode_repo_path(owner, name)
            ))
            .header(AUTH_HEADER, format!("Bearer {}", self.token))
            .json(&json!({ "new_owner": target }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err = super::status_err_with_body(
                &format!("迁移 AtomGit 仓库 {owner}/{name}"),
                resp,
                &[self.token.as_str()],
            )
            .await;
            return Err(super::scope_hint(
                err,
                status,
                "AtomGit 迁移仓库需当前用户对仓库有管理权限，且目标用户/组织需存在并有接收权限",
            ));
        }
        tracing::info!(owner, name, new_owner = %target, "已迁移 AtomGit 仓库");
        Ok(())
    }

    async fn list_push_mirrors(
        &self,
        owner: &str,
        repo: &str,
    ) -> anyhow::Result<Vec<PushMirrorInfo>> {
        let list: Vec<PushMirrorInfo> = self
            .get(&format!("/repos/{owner}/{repo}/push_remote_mirrors"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(list)
    }

    /// 创建推送镜像（走网页端内部 API web-api/api/v2，需网页令牌；镜像 URL base64 编码）。
    ///
    /// `mirror_url` 为带凭据的目标地址：`https://{user}:{pass}@{host}/{owner}/{repo}.git`。
    /// 网页令牌从构造时传入的 `web_token` 字段获取（不进 trait 签名）。
    async fn add_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_url: &str,
        force: bool,
    ) -> anyhow::Result<()> {
        use base64::Engine as _;
        if self.web_token.is_empty() {
            anyhow::bail!(
                "未配置网页令牌：请在编辑平台中填写（浏览器 F12 → Network → 复制 web-api 请求的 Authorization 值）"
            );
        }
        acquire_mirror_write_slot().await;
        // 网页端内部 API 用**数字 project id** 寻址：路径形式（`owner%2Frepo`）在仓库名含点
        // （如 `.github`）时会被 CloudWAF 直接拦成 418，数字 id 不受影响。
        let project_id = self.web_project_id(owner, repo).await?;
        let url_b64 = base64::engine::general_purpose::STANDARD.encode(mirror_url.as_bytes());
        // 网页端内部 API：需浏览器 UA 与 Referer/Origin 才能通过 CloudWAF。
        let resp = self
            .client
            .post(format!(
                "{}/api/v2/projects/{project_id}/push_remote_mirrors",
                self.web_api_base
            ))
            .header(AUTH_HEADER, format!("Bearer {}", self.web_token))
            .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36")
            .header("Referer", "https://atomgit.com/")
            .header("Origin", "https://atomgit.com")
            .json(&json!({
                "project_id": project_id,
                "url": url_b64,
                "force": force,
            }))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            // WAF 拦截（418/403 HTML）与业务错误分别提示。
            let body = resp.text().await.unwrap_or_default();
            let brief = body.chars().take(160).collect::<String>();
            return Err(anyhow::anyhow!(
                "创建推送镜像失败：HTTP {status}——{}（响应片段：{brief}）",
                if status.as_u16() == 418 || status == StatusCode::FORBIDDEN {
                    "可能被 WAF 拦截或网页令牌失效，请重新复制网页令牌"
                } else {
                    "请检查参数"
                }
            ));
        }
        tracing::info!(owner, repo, force, "已在 AtomGit 创建推送镜像");
        Ok(())
    }

    /// 删除推送镜像（走网页端内部 API，需网页令牌）。
    /// `mirror_ref` 为镜像 id 的字符串形式（AtomGit 的删除端点使用数字 id）。
    async fn delete_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_ref: &str,
    ) -> anyhow::Result<()> {
        if self.web_token.is_empty() {
            anyhow::bail!("未配置网页令牌");
        }
        let project_id = self.web_project_id(owner, repo).await?;
        let resp = self
            .client
            .delete(format!(
                "{}/api/v2/projects/{project_id}/push_remote_mirrors/{mirror_ref}",
                self.web_api_base
            ))
            .header(AUTH_HEADER, format!("Bearer {}", self.web_token))
            .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36")
            .header("Referer", "https://atomgit.com/")
            .header("Origin", "https://atomgit.com")
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(super::status_err(
                &format!("删除 AtomGit 推送镜像 {mirror_ref}"),
                status,
            ));
        }
        tracing::info!(owner, repo, mirror_ref, "已删除 AtomGit 推送镜像");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::providers::GitProvider;

    fn with_web_api(
        base_url: &str,
        web_api: &str,
        token: &str,
        username: &str,
        web_token: &str,
        page_limit: u32,
    ) -> AtomGitProvider {
        let client = crate::providers::build_client();
        AtomGitProvider {
            client,
            api_root: normalize_api_root(base_url),
            web_api_base: web_api.to_string(),
            token: token.to_string(),
            web_token: web_token.to_string(),
            username: username.to_string(),
            page_limit,
        }
    }

    fn repo_json(name: &str, admin: bool) -> String {
        // 与真实响应一致：可见性为 `private` 布尔字段，归属信息在 `namespace`，权限在单数 `permission`。
        format!(
            r#"{{"name":"{name}","path":"{name}","full_name":"jetsung/{name}","namespace":{{"path":"jetsung"}},"permission":{{"admin":{admin},"push":true,"pull":true}},"description":"{name} 描述","private":false,"homepage":"https://atomgit.com/jetsung/{name}","updated_at":"2026-01-02T03:04:05Z"}}"#
        )
    }

    #[tokio::test]
    async fn fetch_repos_paginates_until_empty_page() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v5/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&per_page=1$".into()))
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("alpha", true)))
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v5/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&per_page=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!("[{}]", repo_json("beta", true)))
            .expect(1)
            .create_async()
            .await;
        let page3 = server
            .mock("GET", "/api/v5/user/repos")
            .match_query(mockito::Matcher::Regex("^page=3&per_page=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider =
            AtomGitProvider::with_page_limit(&server.url(), "abcdefgh1234", "jetsung", "", 1);
        let repos = provider.fetch_repos().await.expect("分页拉取应成功");

        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "alpha");
        assert_eq!(repos[0].owner, "jetsung");
        assert!(!repos[0].private, "public=1 应解析为非私有");
        assert_eq!(repos[1].name, "beta");
        page1.assert_async().await;
        page2.assert_async().await;
        page3.assert_async().await;
    }

    #[tokio::test]
    async fn fetch_repos_exposes_repo_path_with_name_fallback() {
        let mut server = mockito::Server::new_async().await;
        let page1 = server
            .mock("GET", "/api/v5/user/repos")
            .match_query(mockito::Matcher::Regex("^page=1&per_page=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[
                    {"name":"UniDNS","path":"unidns","full_name":"jetsung/UniDNS","namespace":{"path":"jetsung"},"permission":{"admin":true}},
                    {"name":"legacy","full_name":"jetsung/legacy","namespace":{"path":"jetsung"},"permission":{"admin":true}}
                ]"#,
            )
            .expect(1)
            .create_async()
            .await;
        let page2 = server
            .mock("GET", "/api/v5/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&per_page=1$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider =
            AtomGitProvider::with_page_limit(&server.url(), "abcdefgh1234", "jetsung", "", 1);
        let repos = provider.fetch_repos().await.expect("分页拉取应成功");

        assert_eq!(repos.len(), 2);
        // AtomGit 的 `name` 是显示名（`UniDNS`），`path` 才是 API 寻址段（`unidns`）；
        // `RepoSummary.name` 全应用当寻址段用，必须取 path。
        assert_eq!(repos[0].name, "unidns", "寻址段取响应 path");
        assert_eq!(repos[0].path, "unidns", "URL 路径取响应 path");
        assert_eq!(repos[1].name, "legacy");
        assert_eq!(repos[1].path, "legacy", "缺 path 时回退 name");
        page1.assert_async().await;
        page2.assert_async().await;
    }

    #[tokio::test]
    async fn get_repo_details_addresses_path_not_display_name() {
        // 真实响应：`name` 是显示名 `FlowAnvil`，`path` 才是 `/.github`；
        // 详情必须按 path 寻址，否则 404（用户实测报障）。
        let mut server = mockito::Server::new_async().await;
        let detail = server
            .mock("GET", "/api/v5/repos/flowanvil/.github")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"name":"FlowAnvil","path":".github","full_name":"flowanvil/.github","namespace":{"path":"flowanvil"},"permission":{"admin":true}}"#,
            )
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        let details = provider
            .get_repo_details("flowanvil", ".github")
            .await
            .expect("按 path 寻址应成功");
        assert_eq!(details.name, ".github", "详情 name 取寻址段");
        assert_eq!(details.full_name, "flowanvil/.github");
        detail.assert_async().await;
    }

    #[test]
    fn summary_name_uses_path_when_display_name_differs() {
        let body = r#"[{"name":"FlowAnvil","path":".github","full_name":"flowanvil/.github","namespace":{"path":"flowanvil"},"permission":{"admin":true}}]"#;
        let repos: Vec<AtomGitRepo> = serde_json::from_str(body).expect("应可反序列化");
        let summary = RepoSummary::from(repos.into_iter().next().expect("非空"));
        assert_eq!(summary.name, ".github", "name 是寻址段");
        assert_eq!(summary.path, ".github");
        assert_eq!(summary.full_name, "flowanvil/.github", "展示仍用完整路径");
        assert_eq!(summary.owner, "flowanvil");
    }

    #[tokio::test]
    async fn create_repo_uses_user_endpoint_for_own_namespace() {
        let mut server = mockito::Server::new_async().await;
        let create = server
            .mock("POST", "/api/v5/user/repos")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "path": "demo",
                "public": 0,
                "auto_init": false,
                "default_branch": "main",
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        provider
            .create_repo("jetsung", "demo", true, "源仓库描述")
            .await
            .expect("建仓应成功");
        create.assert_async().await;
    }

    #[tokio::test]
    async fn create_repo_uses_org_endpoint_for_other_owner() {
        let mut server = mockito::Server::new_async().await;
        let create = server
            .mock("POST", "/api/v5/orgs/my-org/repos")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "demo",
                "public": 1,
                "description": "源仓库描述",
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(repo_json("demo", true))
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        provider
            .create_repo("my-org", "demo", false, "源仓库描述")
            .await
            .expect("建仓应成功");
        create.assert_async().await;
    }

    #[tokio::test]
    async fn fetch_repos_keeps_only_admin_repos() {
        let mut server = mockito::Server::new_async().await;
        let page = server
            .mock("GET", "/api/v5/user/repos")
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
            .mock("GET", "/api/v5/user/repos")
            .match_query(mockito::Matcher::Regex("^page=2&per_page=50$".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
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
            .mock("GET", "/api/v5/repos/jetsung/present")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("present", true))
            .expect(1)
            .create_async()
            .await;
        let miss = server
            .mock("GET", "/api/v5/repos/jetsung/missing")
            .with_status(404)
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        assert!(
            provider
                .repo_exists("jetsung", "present")
                .await
                .expect("200 应为存在")
        );
        assert!(
            !provider
                .repo_exists("jetsung", "missing")
                .await
                .expect("404 应为不存在")
        );
        hit.assert_async().await;
        miss.assert_async().await;
    }

    // 删除走 v5 的 repos 路径 + Bearer 头；非 2xx 上抛时须带路径与状态码、且不含裸令牌。
    #[tokio::test]
    async fn delete_repo_uses_v5_path_with_bearer_header() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v5/repos/jetsung/demo")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        provider
            .delete_repo("jetsung", "demo")
            .await
            .expect("删除应成功");
        del.assert_async().await;
    }

    #[tokio::test]
    async fn delete_repo_reports_platform_error() {
        let mut server = mockito::Server::new_async().await;
        let del = server
            .mock("DELETE", "/api/v5/repos/jetsung/demo")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"permission denied"}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        let text = provider
            .delete_repo("jetsung", "demo")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("jetsung/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("permission denied"), "{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        del.assert_async().await;
    }

    // 迁移仓库：POST /repos/{owner}/{repo}/transfer，载荷 {"new_owner": ...}；寻址段用 path。
    #[tokio::test]
    async fn transfer_repo_sends_new_owner_payload() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v5/repos/jetsung/unidns/transfer")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "new_owner": "acme",
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;
        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        provider
            .transfer_repo("jetsung", "unidns", "acme")
            .await
            .expect("2xx 应判为迁移成功");
        mock.assert_async().await;
    }

    // 非法目标在 provider 内零请求拒绝（与任务入口双重校验一致）。
    #[tokio::test]
    async fn transfer_repo_rejects_invalid_target_without_requests() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v5/repos/jetsung/demo/transfer")
            .expect(0)
            .create_async()
            .await;
        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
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
            .mock("POST", "/api/v5/repos/jetsung/demo/transfer")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"message":"permission denied"}"#)
            .expect(1)
            .create_async()
            .await;
        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        let text = provider
            .transfer_repo("jetsung", "demo", "acme")
            .await
            .expect_err("403 应上抛")
            .to_string();
        assert!(text.contains("迁移 AtomGit 仓库 jetsung/demo"), "{text}");
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("permission denied"), "{text}");
        assert!(text.contains("管理权限"), "应追加权限提示：{text}");
        assert!(!text.contains("abcdefgh1234"), "不得泄露裸令牌：{text}");
        mock.assert_async().await;
    }

    #[test]
    fn deserializes_real_response_shape() {
        // 真实响应样本片段：namespace 承载归属，homepage 为仓库页，private 布尔。
        let body = r#"[{
            "id": 11200081,
            "full_name": "jetsung/unidns",
            "namespace": {"id": 708393, "type": "user", "name": "jetsung", "path": "jetsung"},
            "path": "unidns",
            "name": "unidns",
            "description": "多平台 DNS 记录统一管理系统",
            "homepage": "https://atomgit.com/jetsung/unidns",
            "private": false,
            "updated_at": "2026-10-30T23:39:20.594+08:00"
        }]"#;
        let repos: Vec<AtomGitRepo> = serde_json::from_str(body).expect("真实响应应可反序列化");
        assert_eq!(repos.len(), 1);
        let summary = RepoSummary::from(repos.into_iter().next().expect("非空"));
        assert_eq!(summary.owner, "jetsung");
        assert_eq!(summary.name, "unidns");
        assert_eq!(summary.full_name, "jetsung/unidns");
        assert!(!summary.private);
        assert_eq!(
            summary.website.as_deref(),
            Some("https://atomgit.com/jetsung/unidns")
        );
    }

    #[test]
    fn owner_follows_namespace_not_creator() {
        // 真实响应里 `owner` 是创建者：仓库转移到组织后它不变，归属要看 `namespace.path`。
        let body = r#"[{
            "name": "repo1",
            "path": "repo1",
            "full_name": "org2/repo1",
            "owner": {"login": "creator"},
            "namespace": {"path": "org2", "name": "Org2"},
            "permission": {"admin": true}
        }]"#;
        let repos: Vec<AtomGitRepo> = serde_json::from_str(body).expect("应可反序列化");
        let summary = RepoSummary::from(repos.into_iter().next().expect("非空"));
        assert_eq!(summary.owner, "org2", "归属取命名空间，不取创建者");
        assert_eq!(summary.full_name, "org2/repo1");
    }

    #[test]
    fn nested_namespace_owner_keeps_all_segments() {
        let body = r#"[{
            "name": "repo1",
            "path": "repo1",
            "full_name": "group/sub/repo1",
            "namespace": {"path": "group/sub"},
            "permission": {"admin": true}
        }]"#;
        let repos: Vec<AtomGitRepo> = serde_json::from_str(body).expect("应可反序列化");
        let summary = RepoSummary::from(repos.into_iter().next().expect("非空"));
        assert_eq!(summary.owner, "group/sub", "多级命名空间不得截断为首段");
    }

    #[test]
    fn missing_namespace_falls_back_to_full_name() {
        let body = r#"[{
            "name": "repo1",
            "path": "repo1",
            "full_name": "org2/repo1",
            "owner": {"login": "creator"},
            "permission": {"admin": true}
        }]"#;
        let repos: Vec<AtomGitRepo> = serde_json::from_str(body).expect("应可反序列化");
        let summary = RepoSummary::from(repos.into_iter().next().expect("非空"));
        assert_eq!(summary.owner, "org2", "缺命名空间时按 full_name 归属");
    }

    #[test]
    fn personal_namespace_owner_unchanged() {
        let body = r#"[{
            "name": "unidns",
            "path": "unidns",
            "full_name": "jetsung/unidns",
            "owner": {"login": "jetsung"},
            "namespace": {"path": "jetsung"},
            "permission": {"admin": true}
        }]"#;
        let repos: Vec<AtomGitRepo> = serde_json::from_str(body).expect("应可反序列化");
        let summary = RepoSummary::from(repos.into_iter().next().expect("非空"));
        assert_eq!(summary.owner, "jetsung");
    }

    fn summary(owner: &str, full_name: &str) -> RepoSummary {
        RepoSummary {
            owner: owner.to_string(),
            name: full_name
                .rsplit('/')
                .next()
                .unwrap_or(full_name)
                .to_string(),
            path: String::new(),
            full_name: full_name.to_string(),
            description: None,
            website: None,
            private: false,
            web_url: None,
            push_mirrors: Vec::new(),
            updated_at: None,
        }
    }

    #[test]
    fn normalize_cached_repos_fixes_owner_and_addressing_name() {
        let mut repos = vec![
            summary("creator", "org2/repo1"),
            summary("creator", "group/sub/repo1"),
            summary("jetsung", "jetsung/UniDNS"),
            summary("creator", "single"),
            summary("creator", ""),
        ];
        // 旧缓存把显示名写进 name；path 才是寻址段。
        repos[0].name = "Repo One".into();
        repos[0].path = "repo1".into();
        normalize_cached_repos(&mut repos);
        assert_eq!(repos[0].name, "repo1", "寻址段按 path 修正");
        assert_eq!(repos[0].owner, "org2", "旧缓存按 full_name 归属修正");
        assert_eq!(repos[1].owner, "group/sub", "多级归属完整保留");
        assert_eq!(repos[2].owner, "jetsung", "已一致时不变");
        assert_eq!(
            repos[3].owner, "creator",
            "单段 full_name 无法推导，保持原值"
        );
        assert_eq!(repos[4].owner, "creator", "空 full_name 保持原值");
    }

    #[tokio::test]
    async fn update_repo_metadata_sends_spec_payload() {
        // 依据上游 AtomGit OpenAPI（索引见 docs/API.md）：name 必填、private 布尔、主页为 homepage。
        let mut server = mockito::Server::new_async().await;
        // 更新前会先取详情拿显示名（载荷 name 是显示名，不是寻址段）。
        let detail = server
            .mock("GET", "/api/v5/repos/jetsung/unidns")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("unidns", true))
            .expect(1)
            .create_async()
            .await;
        let patch = server
            .mock("PATCH", "/api/v5/repos/jetsung/unidns")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "unidns",
                "description": "新描述",
                "homepage": "https://example.com",
                "private": true,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(repo_json("unidns", true))
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        provider
            .update_repo_metadata(
                "jetsung",
                "unidns",
                RepoMetadataUpdate {
                    description: Some("新描述".into()),
                    website: Some("https://example.com".into()),
                    private: true,
                },
            )
            .await
            .expect("更新应成功");
        detail.assert_async().await;
        patch.assert_async().await;
    }

    #[tokio::test]
    async fn update_repo_metadata_uses_display_name_in_payload() {
        // `name` 是显示名（FlowAnvil），`path` 是寻址段（.github）：
        // URL 必须用 path，载荷必须用显示名，否则会改掉仓库显示名。
        let mut server = mockito::Server::new_async().await;
        let detail = server
            .mock("GET", "/api/v5/repos/flowanvil/.github")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"name":"FlowAnvil","path":".github","full_name":"flowanvil/.github","namespace":{"path":"flowanvil"}}"#,
            )
            .expect(1)
            .create_async()
            .await;
        let patch = server
            .mock("PATCH", "/api/v5/repos/flowanvil/.github")
            .match_body(mockito::Matcher::PartialJson(json!({
                "name": "FlowAnvil",
                "description": "新描述",
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        provider
            .update_repo_metadata(
                "flowanvil",
                ".github",
                RepoMetadataUpdate {
                    description: Some("新描述".into()),
                    website: None,
                    private: false,
                },
            )
            .await
            .expect("更新应成功");
        detail.assert_async().await;
        patch.assert_async().await;
    }

    #[tokio::test]
    async fn add_push_mirror_posts_base64_url_with_browser_headers() {
        use base64::Engine as _;
        let mut server = mockito::Server::new_async().await;
        let mirror_url = "https://jetsung:TOKEN@codeup.aliyun.com/jetsung/jetsung/unidns.git";
        let b64 = base64::engine::general_purpose::STANDARD.encode(mirror_url.as_bytes());
        // 网页端内部 API 用数字 project id 寻址（路径形式会被 WAF 拦）。
        let detail = server
            .mock("GET", "/api/v5/repos/jetsung/unidns")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"id":12345,"name":"unidns","path":"unidns","full_name":"jetsung/unidns","namespace":{"path":"jetsung"},"permission":{"admin":true}}"#,
            )
            .expect(1)
            .create_async()
            .await;
        let post = server
            .mock("POST", "/api/v2/projects/12345/push_remote_mirrors")
            .match_header(AUTH_HEADER, "Bearer WEBTOKEN123")
            .match_header("Referer", "https://atomgit.com/")
            .match_header("Origin", "https://atomgit.com")
            .match_body(mockito::Matcher::PartialJson(json!({
                "project_id": 12345,
                "url": b64,
                "force": true,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"success": true}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = with_web_api(
            &server.url(),
            &server.url(),
            "abcdefgh1234",
            "jetsung",
            "WEBTOKEN123",
            DEFAULT_PAGE_LIMIT,
        );
        provider
            .add_push_mirror("jetsung", "unidns", mirror_url, true)
            .await
            .expect("创建镜像应成功");
        detail.assert_async().await;
        post.assert_async().await;
    }

    #[tokio::test]
    async fn delete_push_mirror_uses_web_endpoint_with_ref() {
        let mut server = mockito::Server::new_async().await;
        let detail = server
            .mock("GET", "/api/v5/repos/jetsung/unidns")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"id":12345,"name":"unidns","path":"unidns","full_name":"jetsung/unidns","namespace":{"path":"jetsung"},"permission":{"admin":true}}"#,
            )
            .expect(1)
            .create_async()
            .await;
        let del = server
            .mock("DELETE", "/api/v2/projects/12345/push_remote_mirrors/5059")
            .match_header(AUTH_HEADER, "Bearer WEBTOKEN123")
            .match_header("Referer", "https://atomgit.com/")
            .match_header("Origin", "https://atomgit.com")
            .with_status(200)
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;

        let provider = with_web_api(
            &server.url(),
            &server.url(),
            "abcdefgh1234",
            "jetsung",
            "WEBTOKEN123",
            DEFAULT_PAGE_LIMIT,
        );
        provider
            .delete_push_mirror("jetsung", "unidns", "5059")
            .await
            .expect("删除应成功");
        detail.assert_async().await;
        del.assert_async().await;
    }

    #[tokio::test]
    async fn add_push_mirror_uses_numeric_project_id_for_dotted_repo() {
        // 仓库名含点（`.github`）时，路径形式的 web-api 地址会被 CloudWAF 拦成 418；
        // 必须改用数字 project id 寻址。
        use base64::Engine as _;
        let mut server = mockito::Server::new_async().await;
        let mirror_url = "https://jetsung:TOKEN@github.com/flowanvil/.github.git";
        let b64 = base64::engine::general_purpose::STANDARD.encode(mirror_url.as_bytes());
        let detail = server
            .mock("GET", "/api/v5/repos/flowanvil/.github")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"id":11305867,"name":"FlowAnvil","path":".github","full_name":"flowanvil/.github","namespace":{"path":"flowanvil"},"permission":{"admin":true}}"#,
            )
            .expect(1)
            .create_async()
            .await;
        let post = server
            .mock("POST", "/api/v2/projects/11305867/push_remote_mirrors")
            .match_body(mockito::Matcher::PartialJson(json!({
                "project_id": 11305867,
                "url": b64,
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"success": true}"#)
            .expect(1)
            .create_async()
            .await;

        let provider = with_web_api(
            &server.url(),
            &server.url(),
            "abcdefgh1234",
            "jetsung",
            "WEBTOKEN123",
            DEFAULT_PAGE_LIMIT,
        );
        provider
            .add_push_mirror("flowanvil", ".github", mirror_url, false)
            .await
            .expect("点号仓库名也应能创建镜像");
        detail.assert_async().await;
        post.assert_async().await;
    }

    #[tokio::test]
    async fn list_push_mirrors_parses_response() {
        // 实测响应结构：url 明文、force/is_private 布尔、失败次数与时间戳。
        let body = r#"[{"id":5059,"project_id":11200081,"last_update_at":"","url":"https://codeup.aliyun.com/jetsung/jetsung/unidns.git","number_of_failures":0,"is_private":true,"force":true,"created_at":"2026-11-01T13:51:52+08:00"}]"#;
        let mut server = mockito::Server::new_async().await;
        let get = server
            .mock("GET", "/api/v5/repos/jetsung/unidns/push_remote_mirrors")
            .match_header(AUTH_HEADER, "Bearer abcdefgh1234")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body)
            .expect(1)
            .create_async()
            .await;

        let provider = AtomGitProvider::new(&server.url(), "abcdefgh1234", "jetsung", "");
        let mirrors = provider
            .list_push_mirrors("jetsung", "unidns")
            .await
            .expect("列表应成功");
        assert_eq!(mirrors.len(), 1);
        assert_eq!(mirrors[0].id, 5059);
        assert_eq!(
            mirrors[0].url,
            "https://codeup.aliyun.com/jetsung/jetsung/unidns.git"
        );
        assert!(mirrors[0].force);
        assert_eq!(mirrors[0].number_of_failures, 0);
        get.assert_async().await;
    }

    #[test]
    fn normalize_api_root_accepts_both_forms() {
        assert_eq!(
            normalize_api_root("https://api.atomgit.com"),
            "https://api.atomgit.com/api/v5"
        );
        assert_eq!(
            normalize_api_root("https://api.atomgit.com/api/v5"),
            "https://api.atomgit.com/api/v5"
        );
        assert_eq!(
            normalize_api_root("https://api.atomgit.com/"),
            "https://api.atomgit.com/api/v5"
        );
    }

    #[test]
    fn debug_never_contains_raw_token() {
        let provider =
            AtomGitProvider::new("https://api.atomgit.com", "abcdefgh1234", "jetsung", "");
        assert!(!format!("{provider:?}").contains("abcdefgh1234"));
        assert!(format!("{provider:?}").contains("****1234"));
    }

    #[test]
    fn mirror_write_window_allows_five_calls_per_minute() {
        let window = Duration::from_secs(60);
        // 未满上限：立即放行。
        let ages: Vec<Duration> = (0..4u64).map(Duration::from_secs).collect();
        assert_eq!(mirror_write_wait(&ages, 5, window), None);
        // 窗口外的过期调用不计入。
        let stale: Vec<Duration> = (0..6u64).map(|i| window + Duration::from_secs(i)).collect();
        assert_eq!(mirror_write_wait(&stale, 5, window), None);
        // 满 5 次：需等到最早一次（age 最大 = 14 秒前）移出窗口。
        let full: Vec<Duration> = (0..5u64).map(|i| Duration::from_secs(10 + i)).collect();
        assert_eq!(
            mirror_write_wait(&full, 5, window),
            Some(Duration::from_secs(46))
        );
        // 临界过期时留出下限，避免空转。
        let edge: Vec<Duration> = (0..5u64)
            .map(|i| Duration::from_millis(59_990 + i))
            .collect();
        assert_eq!(
            mirror_write_wait(&edge, 5, window),
            Some(Duration::from_millis(200))
        );
    }
}
