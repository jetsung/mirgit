//! 远程 Git 托管平台的统一异步抽象与 provider 工厂。

pub mod atomgit;
pub mod cnb;
pub mod codeup;
pub mod forgejo;
pub mod gitea;
pub mod github;
pub mod gitlab;

use async_trait::async_trait;

use crate::models::{
    PlatformEntry, PlatformType, ProxyEntry, PushMirrorInfo, RepoDetails, RepoMetadataUpdate,
    RepoSummary,
};

/// 带状态码语义提示的错误构造（403 → 令牌权限/scope 提示）。
pub(crate) fn status_err(context: &str, status: reqwest::StatusCode) -> anyhow::Error {
    let hint = if status == reqwest::StatusCode::FORBIDDEN {
        "——令牌权限不足或 scope 缺失，请检查令牌权限"
    } else if status == reqwest::StatusCode::NOT_FOUND {
        "——资源不存在或端点不可用"
    } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        "——请求过于频繁（平台速率限制）"
    } else {
        ""
    };
    anyhow::anyhow!("{context}：HTTP {status}{hint}")
}

/// 平台原因文案进入 UI 前的长度上限（字符），防止整页错误文本塞满提示。
const MAX_BODY_REASON_CHARS: usize = 200;

/// [`status_err`] 的加强版：失败时读取响应体，把平台自己给出的原因一并带上
/// （Gitea/Forgejo 的错误体形如 `{"message":"invalid interval: …","errors":[…]}`）。
///
/// 无有效原因（空体、HTML 错误页、JSON 里无可读文案）时退回 [`status_err`]，
/// 因此 403/404/429 的既有提示不变。`secrets` 为本次请求携带的令牌，平台可能回显请求字段，
/// 故文案在截断前先脱敏（核心约束：令牌不得出现在 UI 或日志里）。
pub(crate) async fn status_err_with_body(
    context: &str,
    resp: reqwest::Response,
    secrets: &[&str],
) -> anyhow::Error {
    let status = resp.status();
    let reason = match resp.text().await {
        Ok(body) => body_reason(&body),
        Err(e) => Some(format!("读取响应失败：{e}")),
    };
    match reason {
        Some(reason) => anyhow::anyhow!(
            "{context}：HTTP {status}——{}",
            truncate_reason(redact_secrets(reason, secrets))
        ),
        None => status_err(context, status),
    }
}

/// 权限不足（401/403）时在既有错误文本后补一句「该操作需要什么权限」。
///
/// 401 也算：CNB 令牌 scope 不够时回的是 401「Not enough scope」而非 403。
///
/// 用字符串拼接而非 `anyhow::Context`：UI 展示的是 `to_string()`（只有最外层消息），
/// 挂链式上下文会把平台给出的原因吞掉，用户只剩一句权限提示。
pub(crate) fn scope_hint(
    err: anyhow::Error,
    status: reqwest::StatusCode,
    hint: &str,
) -> anyhow::Error {
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::UNAUTHORIZED {
        anyhow::anyhow!("{}——{hint}", err)
    } else {
        err
    }
}

/// 从错误响应体提取可读原因；`None` 表示没有可用文案。
fn body_reason(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.starts_with('<') {
        return None;
    }
    let json_reason = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .map(|value| {
            let mut parts: Vec<String> = Vec::new();
            // CNB 的失败详情放在 `detail`（实测 401：`{"detail":"…","status":401}`）。
            for key in ["message", "detail", "error", "error_message"] {
                if let Some(text) = value.get(key).and_then(|m| m.as_str()) {
                    let text = text.trim();
                    if !text.is_empty() {
                        parts.push(text.to_string());
                    }
                }
            }
            if let Some(errors) = value.get("errors").and_then(|e| e.as_array()) {
                parts.extend(
                    errors
                        .iter()
                        .filter_map(|e| e.as_str())
                        .map(|s| s.trim().to_string()),
                );
            }
            parts.retain(|p| !p.is_empty());
            parts.join("；")
        })
        .filter(|reason| !reason.is_empty());
    Some(json_reason.unwrap_or_else(|| trimmed.to_string()))
}

fn truncate_reason(reason: String) -> String {
    if reason.chars().count() <= MAX_BODY_REASON_CHARS {
        return reason;
    }
    let mut truncated: String = reason.chars().take(MAX_BODY_REASON_CHARS).collect();
    truncated.push('…');
    truncated
}

pub(crate) fn redact_secrets(mut text: String, secrets: &[&str]) -> String {
    for secret in secrets {
        if secret.len() >= 4 && text.contains(secret) {
            text = text.replace(secret, &mask_token(secret));
        }
    }
    text
}

/// 拆解带凭据的镜像 URL（Gitea/Forgejo 建镜像载荷需分离式字段）：
/// `https://user:pass@host/path.git` → (`https://host/path.git`, `user`, `pass`)。
///
/// 无 `@` 时凭据为空串、URL 原样；凭据用户部分含 `:` 同样按首个 `:` 分割
/// （`mirror_url` 的凭据格式为 `{username}:{token}`，密码段的 token 可能再含 `:`）。
pub(crate) fn split_credential_url(url: &str) -> (String, String, String) {
    let Some((scheme_auth, rest)) = url.split_once("://") else {
        return (url.to_string(), String::new(), String::new());
    };
    let (authority, path) = match rest.split_once('/') {
        Some((auth, path)) => (auth, format!("/{path}")),
        None => (rest, String::new()),
    };
    match authority.split_once('@') {
        Some((creds, host)) => {
            let (user, pass) = creds
                .split_once(':')
                .map(|(u, p)| (u.to_string(), p.to_string()))
                .unwrap_or_else(|| (creds.to_string(), String::new()));
            (format!("{scheme_auth}://{host}{path}"), user, pass)
        }
        None => (url.to_string(), String::new(), String::new()),
    }
}

/// 仓库归属路径：`full_name` 去掉最后一段（仓库名），保留完整的多级命名空间。
/// 单段或空串返回 `None`，调用侧据此回退其他来源。
///
/// 各平台通用：仓库转移后 `full_name`（或平台的完整归属路径字段）反映的是当前真实归属，
/// 而 `owner` 字段在部分平台（AtomGit/CNB）可能是仓库创建者、不会随转移变化，
/// 因此归属解析一律先按归属路径推导，`owner` 字段仅作兜底。
pub(crate) fn owner_from_full_name(full_name: &str) -> Option<String> {
    let (owner, _) = full_name.rsplit_once('/')?;
    let owner = owner.trim().trim_matches('/');
    if owner.is_empty() {
        None
    } else {
        Some(owner.to_string())
    }
}

/// 仓库归属路径的百分号编码：`owner` 可能是多段（`org/sub`），逐段编码后以 `/` 拼回，
/// 再尾接仓库名。用于把归属直接拼进 REST 路径段的端点（Gitea/Forgejo/GitHub/AtomGit/CNB）。
///
/// 正常名称（字母数字与 `-._~`）逐字符保留，故对既有请求形态无影响；只兜住空格、`#`、`%`
/// 这类会破坏路径边界的字符（非 ASCII 按 UTF-8 逐字节转义）。GitLab 不在此列——它要求整条路径的
/// `/` 也编码（`grp%2Fsub%2Fdemo`），由该 provider 自己的 `project_path_id` 负责。
pub(crate) fn encode_repo_path(owner: &str, name: &str) -> String {
    fn encode_segment(segment: &str) -> String {
        let mut out = String::with_capacity(segment.len());
        for byte in segment.as_bytes() {
            let ch = *byte as char;
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~') {
                out.push(ch);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }

    let segments = owner.split('/').map(encode_segment);
    segments
        .chain(std::iter::once(encode_segment(name)))
        .collect::<Vec<_>>()
        .join("/")
}

/// 全局请求超时秒数（模块级状态，模式同 AtomGit 镜像节流的 MIRROR_WRITES）：
/// 「全局设置」调整后，之后构建的所有 provider 客户端都使用新值。
static REQUEST_TIMEOUT_SECS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(30);

/// 启动时/设置变更时更新全局请求超时秒数。
pub fn set_request_timeout_secs(secs: u64) {
    REQUEST_TIMEOUT_SECS.store(secs, std::sync::atomic::Ordering::Relaxed);
}

/// 统一 HTTP 客户端：包装 `reqwest::Client` 并在每个请求上注入**总超时**
/// （`ClientBuilder::timeout` 只是 connect/read/write 的空闲超时——服务端持续慢速吐数据时
/// 永不触发；总超时必须设在 `RequestBuilder::timeout` 上，从发起到响应体读完全覆盖）。
pub(crate) struct ApiClient {
    inner: reqwest::Client,
    timeout: std::time::Duration,
}

impl ApiClient {
    fn request(&self, method: reqwest::Method, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.inner
            .request(method, url)
            .timeout(self.timeout)
    }

    pub fn get(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::GET, url)
    }

    pub fn post(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::POST, url)
    }

    pub fn put(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::PUT, url)
    }

    pub fn patch(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::PATCH, url)
    }

    pub fn delete(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::DELETE, url)
    }

    pub fn head(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::HEAD, url)
    }
}

/// 统一构造 HTTP 客户端：全局可配置**总超时**（默认 30 秒）、UA 标识、可选代理（URL 含协议：socks5://、http://、https://）。
pub(crate) fn build_client(proxy_url: Option<&str>) -> ApiClient {
    let timeout_secs = REQUEST_TIMEOUT_SECS.load(std::sync::atomic::Ordering::Relaxed);
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("mirrord/", env!("CARGO_PKG_VERSION")));
    if let Some(url) = proxy_url {
        match reqwest::Proxy::all(url) {
            Ok(proxy) => builder = builder.proxy(proxy),
            Err(e) => tracing::warn!(proxy = %url, error = %e, "代理地址无效，将直连"),
        }
    }
    ApiClient {
        inner: builder.build().unwrap_or_default(),
        timeout: std::time::Duration::from_secs(timeout_secs),
    }
}

/// 命中速率限制后自动重试的总时长上限（平台普遍按 RPM 限流）。
const RATE_LIMIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);

/// 首次限流后的等待时长（其后每次翻倍）。
const RATE_LIMIT_FIRST_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// 单次等待上限。
const RATE_LIMIT_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// 判断错误是否为请求频率限制。
/// 平台的 429 多数已被 `status_err`/`with_context` 压成字符串而丢失类型，故同时按消息文本兜底。
pub(crate) fn is_rate_limited(err: &anyhow::Error) -> bool {
    let by_status = err
        .downcast_ref::<reqwest::Error>()
        .and_then(|e| e.status())
        == Some(reqwest::StatusCode::TOO_MANY_REQUESTS);
    if by_status {
        return true;
    }
    let text = err.to_string().to_lowercase();
    [
        "rate limit",
        "ratelimit",
        "rate_limit",
        "too many requests",
        "429",
        "频繁",
    ]
    .iter()
    .any(|keyword| text.contains(keyword))
}

/// 执行 `op`；命中速率限制时退避等待后重跑，累计等待不超过 [`RATE_LIMIT_WINDOW`]。
/// 每次等待前调用 `on_wait(等待时长)` 供 UI 提示。非限流错误、或剩余窗口不足以完成本次
/// 等待时直接返回原错误。必须在 tokio 任务内调用（`sleep` 不阻塞 UI 线程）。
pub(crate) async fn retry_on_rate_limit<T, Fut, O, W>(
    mut op: O,
    mut on_wait: W,
) -> anyhow::Result<T>
where
    Fut: std::future::Future<Output = anyhow::Result<T>>,
    O: FnMut() -> Fut,
    W: FnMut(std::time::Duration),
{
    let started = std::time::Instant::now();
    let mut wait = RATE_LIMIT_FIRST_WAIT;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) => {
                let left = RATE_LIMIT_WINDOW.saturating_sub(started.elapsed());
                if !is_rate_limited(&err) || left < wait {
                    return Err(err);
                }
                tracing::warn!(wait_secs = wait.as_secs(), error = %err, "命中速率限制，稍后重试");
                on_wait(wait);
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(RATE_LIMIT_MAX_WAIT);
            }
        }
    }
}

pub use crate::models::mask_token;

/// 可跨线程派发的 provider 对象。
pub type BoxedProvider = Box<dyn GitProvider + Send + Sync>;

/// 远程 Git 托管平台的统一异步抽象。
#[async_trait]
pub trait GitProvider: Send + Sync {
    /// 拉取当前令牌可访问的全部仓库（自动翻页直到结束）。
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>>;

    /// 获取单个仓库的详细信息。
    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails>;

    /// 更新仓库元数据（描述、主页、可见性）。
    async fn update_repo_metadata(
        &self,
        owner: &str,
        name: &str,
        meta: RepoMetadataUpdate,
    ) -> anyhow::Result<()>;

    /// 检查目标仓库是否已存在。
    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool>;

    /// 创建仓库（用于目标平台自动建仓）；`description` 为源仓库描述，须写入建仓载荷。
    async fn create_repo(
        &self,
        owner: &str,
        name: &str,
        private: bool,
        description: &str,
    ) -> anyhow::Result<()>;

    /// 删除仓库（不可逆）。必选而非默认拒绝：删除是仓库管理的基本操作，
    /// 每个平台都必须各自表态（端点形态见各 provider 实现与本模块 [`encode_repo_path`]）。
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()>;

    /// 列出仓库的推送镜像。不支持推送镜像的平台返回错误。
    async fn list_push_mirrors(
        &self,
        owner: &str,
        repo: &str,
    ) -> anyhow::Result<Vec<PushMirrorInfo>> {
        let _ = (owner, repo);
        anyhow::bail!("该平台不支持推送镜像配置")
    }

    /// 创建推送镜像。`mirror_url` 为带凭据的目标地址 `https://user:token@host/path.git`；
    /// `force` 控制是否强制/主动同步——只对 AtomGit/GitLab 有意义，Gitea/Forgejo 恒按提交同步。
    /// 不支持推送镜像的平台返回错误。
    async fn add_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_url: &str,
        force: bool,
    ) -> anyhow::Result<()> {
        let _ = (owner, repo, mirror_url, force);
        anyhow::bail!("该平台不支持推送镜像配置")
    }

    /// 删除推送镜像。`mirror_ref` 为镜像标识——AtomGit/GitLab 为数字 id 字符串，
    /// Gitea/Forgejo 为 remote_name。不支持推送镜像的平台返回错误。
    async fn delete_push_mirror(
        &self,
        owner: &str,
        repo: &str,
        mirror_ref: &str,
    ) -> anyhow::Result<()> {
        let _ = (owner, repo, mirror_ref);
        anyhow::bail!("该平台不支持推送镜像配置")
    }
}

/// 该平台类型是否支持**在自己的仓库上**配置推送镜像（AtomGit、Gitea、Forgejo、GitLab 支持；
/// GitHub、CNB、Codeup 不支持）。此能力只约束镜像的**载体（源仓库）**，不约束镜像目标——
/// 不支持的平台仍可被别的平台推镜像，写入请求由源平台发出。
pub fn supports_push_mirrors(pt: PlatformType) -> bool {
    matches!(
        pt,
        PlatformType::AtomGit | PlatformType::Gitea | PlatformType::Forgejo | PlatformType::GitLab
    )
}

/// 根据平台条目构造对应的 provider；不支持的平台类型返回命名错误。
/// 平台绑定的代理（`proxy_id`）在 `proxies` 中查找并传入。
pub fn for_entry(entry: &PlatformEntry, proxies: &[ProxyEntry]) -> anyhow::Result<BoxedProvider> {
    let proxy_url: Option<String> = entry
        .proxy_id
        .as_deref()
        .and_then(|id| proxies.iter().find(|p| p.id == id))
        .map(|p| p.url.clone());
    match entry.platform_type {
        // Gitea 与 Forgejo 已硬分叉，各自独立实现以便接口/字段差异演进。
        PlatformType::Gitea => Ok(Box::new(gitea::GiteaProvider::new(
            &entry.base_url,
            &entry.token,
            proxy_url.as_deref(),
        ))),
        PlatformType::Forgejo => Ok(Box::new(forgejo::ForgejoProvider::new(
            &entry.base_url,
            &entry.token,
            proxy_url.as_deref(),
        ))),
        PlatformType::GitHub => Ok(Box::new(github::GitHubProvider::new(
            &entry.base_url,
            &entry.token,
            &entry.username,
            proxy_url.as_deref(),
        ))),
        PlatformType::AtomGit => Ok(Box::new(atomgit::AtomGitProvider::new(
            &entry.base_url,
            &entry.token,
            &entry.username,
            &entry.web_token,
            proxy_url.as_deref(),
        ))),
        PlatformType::Cnb => Ok(Box::new(cnb::CnbProvider::new(
            &entry.base_url,
            &entry.token,
            &entry.username,
            proxy_url.as_deref(),
        ))),
        PlatformType::GitLab => Ok(Box::new(gitlab::GitLabProvider::new(
            &entry.base_url,
            &entry.token,
            &entry.username,
            proxy_url.as_deref(),
        ))),
        // 云效仓库全部归属组织，无需个人用户名判定。
        PlatformType::Codeup => Ok(Box::new(codeup::CodeupProvider::new(
            &entry.base_url,
            &entry.token,
            proxy_url.as_deref(),
        ))),
        // 防御未来新增枚举值在实现前兜底报错（spec: unknown platform type 场景）。
        #[allow(unreachable_patterns)]
        other => Err(anyhow::anyhow!(
            "暂不支持的平台类型：{}（平台 \"{}\"）",
            other.display_name(),
            entry.name
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实证总超时真实生效：设 1 秒超时打 3 秒慢端点——`send()` 拿到响应头后
    /// 读响应体应在约 1 秒超时失败；且请求超时不得被误判为限流（否则退避重试看起来"永不失败"）。
    #[tokio::test]
    async fn build_client_applies_global_request_timeout() {
        set_request_timeout_secs(1);
        let client = build_client(None);
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/slow")
            .with_status(200)
            .with_chunked_body(|writer| {
                // 响应体拖 3 秒才写出，模拟挂起的服务端。
                std::thread::sleep(std::time::Duration::from_millis(3000));
                writer.write_all(b"ok")
            })
            .create_async()
            .await;
        let started = std::time::Instant::now();
        // 请求级总超时覆盖「发起到响应体读完」的全程。
        let result = client
            .get(format!("{}/slow", server.url()))
            .send()
            .await
            .expect("响应头应在超时前到达")
            .text()
            .await;
        let elapsed = started.elapsed();
        mock.assert();
        set_request_timeout_secs(crate::models::DEFAULT_REQUEST_TIMEOUT_SECS);
        let err = result.expect_err("3 秒慢响应体应在 1 秒总超时下失败");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "应在约 1 秒超时失败，实际耗时 {elapsed:?}"
        );
        assert!(
            !is_rate_limited(&anyhow::anyhow!(err)),
            "请求超时不得被误判为限流（否则退避重试看起来永不失败）"
        );
    }

    #[test]
    fn rate_limited_matches_429_variants_only() {
        for message in [
            "创建镜像失败：HTTP 429 Too Many Requests",
            "API rate limit exceeded for user",
            "请求过于频繁，请稍后再试",
        ] {
            assert!(
                is_rate_limited(&anyhow::anyhow!(message)),
                "{message} 应判为限流"
            );
        }
        for message in [
            "HTTP 403 Forbidden——令牌权限不足",
            "HTTP 404 Not Found——资源不存在",
            "连接超时",
        ] {
            assert!(
                !is_rate_limited(&anyhow::anyhow!(message)),
                "{message} 不应判为限流"
            );
        }
    }

    /// 起一个返回固定状态的端点，把响应交给 `status_err_with_body`，取回错误文本。
    async fn platform_err_text(status: u16, body: &str, secrets: &[&str]) -> String {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/boom")
            .with_status(status.into())
            .with_body(body)
            .create_async()
            .await;
        let resp = reqwest::Client::new()
            .get(format!("{}/boom", server.url()))
            .send()
            .await
            .expect("请求应发出");
        mock.assert_async().await;
        super::status_err_with_body("创建推送镜像 alice/demo", resp, secrets)
            .await
            .to_string()
    }

    #[tokio::test]
    async fn status_err_with_body_uses_message_and_errors() {
        let text = platform_err_text(
            422,
            r#"{"message":"RemoteAddress is required","errors":["interval is too short"]}"#,
            &[],
        )
        .await;
        assert!(text.contains("RemoteAddress is required"), "{text}");
        assert!(text.contains("interval is too short"), "{text}");
        assert!(text.contains("HTTP 422"), "{text}");
    }

    #[tokio::test]
    async fn status_err_with_body_truncates_long_plain_text() {
        let text = platform_err_text(400, &"x".repeat(400), &[]).await;
        assert!(
            !text.contains(&"x".repeat(201)),
            "超长响应体应被截断：{text}"
        );
    }

    #[tokio::test]
    async fn status_err_with_body_skips_html_and_falls_back() {
        let text = platform_err_text(
            500,
            &format!("<html><body>{}</body></html>", "y".repeat(300)),
            &[],
        )
        .await;
        assert!(!text.contains("</html>"), "HTML 错误页不得进文案：{text}");
        assert!(text.contains("HTTP 500"), "{text}");

        // 空体同样退回状态码文案（保留既有 403 提示）。
        let text = platform_err_text(403, "", &[]).await;
        assert!(text.contains("HTTP 403"), "{text}");
        assert!(text.contains("令牌权限不足"), "{text}");
    }

    #[tokio::test]
    async fn status_err_with_body_redacts_known_secrets() {
        let text = platform_err_text(
            400,
            r#"{"message":"bad credential SECRETTOKEN for user"}"#,
            &["SECRETTOKEN"],
        )
        .await;
        assert!(
            !text.contains("SECRETTOKEN"),
            "裸令牌不得出现在错误文本：{text}"
        );
        assert!(text.contains("bad credential"), "{text}");
    }

    // 401/403 权限补充说明必须与平台原因拼成**同一条**消息：UI 只展示 `to_string()`，
    // 挂 anyhow 链式上下文会吞掉平台文案。
    #[test]
    fn scope_hint_merges_into_single_message() {
        let base = anyhow::anyhow!("删除 GitHub 仓库 a/b：HTTP 403——Must have admin rights");
        let text = super::scope_hint(
            base,
            reqwest::StatusCode::FORBIDDEN,
            "需要 delete_repo scope",
        )
        .to_string();
        assert!(text.contains("Must have admin rights"), "{text}");
        assert!(text.contains("delete_repo"), "{text}");

        // CNB 实测：scope 不足回 401「Not enough scope」而非 403，同样要追加提示。
        let unauthorized = super::scope_hint(
            anyhow::anyhow!(
                "删除 CNB 仓库 a/b：HTTP 401——Authentication error: Access denied. Not enough scope."
            ),
            reqwest::StatusCode::UNAUTHORIZED,
            "需要 repo-delete:rw",
        )
        .to_string();
        assert!(unauthorized.contains("Not enough scope"), "{unauthorized}");
        assert!(unauthorized.contains("repo-delete"), "{unauthorized}");

        let other = super::scope_hint(
            anyhow::anyhow!("删除 GitHub 仓库 a/b：HTTP 500——boom"),
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            "不该追加",
        )
        .to_string();
        assert_eq!(other, "删除 GitHub 仓库 a/b：HTTP 500——boom");
    }

    #[test]
    fn supports_push_mirrors_covers_all_platform_types() {
        for pt in [
            PlatformType::AtomGit,
            PlatformType::Gitea,
            PlatformType::Forgejo,
            PlatformType::GitLab,
        ] {
            assert!(supports_push_mirrors(pt), "{pt:?} 应支持推送镜像");
        }
        for pt in [
            PlatformType::GitHub,
            PlatformType::Cnb,
            PlatformType::Codeup,
        ] {
            assert!(!supports_push_mirrors(pt), "{pt:?} 不应支持推送镜像");
        }
    }

    #[test]
    fn split_credential_url_extracts_user_and_pass() {
        let (url, user, pass) =
            split_credential_url("https://jetsung:TARGETTOK@host/owner/repo.git");
        assert_eq!(url, "https://host/owner/repo.git");
        assert_eq!(user, "jetsung");
        assert_eq!(pass, "TARGETTOK");

        // 无凭据：URL 原样、凭据为空。
        let (url, user, pass) = split_credential_url("https://host/owner/repo.git");
        assert_eq!(url, "https://host/owner/repo.git");
        assert_eq!((user, pass), (String::new(), String::new()));

        // token 内含 `:`：按首个 `:` 分割。
        let (url, user, pass) = split_credential_url("https://u:a:b@host/p.git");
        assert_eq!(url, "https://host/p.git");
        assert_eq!(user, "u");
        assert_eq!(pass, "a:b");

        // 非标准形式（无 scheme）：原样返回。
        let (url, user, pass) = split_credential_url("git@example.com:owner/repo.git");
        assert_eq!(url, "git@example.com:owner/repo.git");
        assert_eq!((user, pass), (String::new(), String::new()));
    }

    #[test]
    fn encode_repo_path_keeps_normal_names_and_escapes_segments() {
        // 常规名称逐字符保留（与既有请求形态一致）。
        assert_eq!(
            encode_repo_path("alice", "my-repo.git"),
            "alice/my-repo.git"
        );
        assert_eq!(encode_repo_path("org/sub", "demo"), "org/sub/demo");

        // 会破坏路径边界的字符逐字节转义，`/` 分隔保持。
        assert_eq!(encode_repo_path("a b", "c#d"), "a%20b/c%23d");
        assert_eq!(encode_repo_path("100%", "x"), "100%25/x");

        // 非 ASCII 按 UTF-8 逐字节转义。
        assert_eq!(encode_repo_path("团队", "demo"), "%E5%9B%A2%E9%98%9F/demo");
    }

    #[test]
    fn for_entry_maps_gitea_and_forgejo() {
        for platform_type in [PlatformType::Gitea, PlatformType::Forgejo] {
            let entry = PlatformEntry::new(
                "p",
                "alice",
                "https://git.example.com/api/v1",
                "https://git.example.com",
                "abcdefgh1234",
                platform_type,
            );
            // 具体类型不暴露，断言构造成功且不报错。
            let _provider = for_entry(&entry, &[]).expect("Gitea/Forgejo 应映射到各自 provider");
        }
    }

    #[test]
    fn for_entry_maps_github_and_atomgit() {
        for platform_type in [PlatformType::GitHub, PlatformType::AtomGit] {
            let entry = PlatformEntry::new(
                "p",
                "alice",
                "https://api.example.com",
                "",
                "abcdefgh1234",
                platform_type,
            );
            let _provider = for_entry(&entry, &[]).expect("GitHub/AtomGit 应映射到对应 provider");
        }
    }

    #[test]
    fn for_entry_maps_cnb_and_codeup() {
        for platform_type in [PlatformType::Cnb, PlatformType::Codeup] {
            let entry = PlatformEntry::new(
                "p",
                "alice",
                "https://api.example.com",
                "",
                "abcdefgh1234",
                platform_type,
            );
            let _provider = for_entry(&entry, &[]).expect("CNB/Codeup 应映射到对应 provider");
        }
    }

    #[test]
    fn for_entry_maps_gitlab() {
        let entry = PlatformEntry::new(
            "p",
            "alice",
            "https://gitlab.com",
            "https://gitlab.com",
            "abcdefgh1234",
            PlatformType::GitLab,
        );
        let _provider = for_entry(&entry, &[]).expect("GitLab 应映射到 GitLabProvider");
    }

    // 临时真实集成测试：全平台第一个仓库，回传原值推送 → 拉取详情核对（跑一次后删除）。
    #[tokio::test]
    async fn debug_real_all_platforms_first_repo() {
        let home = std::env::var("HOME").expect("HOME");
        let cfg: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{home}/.config/mirrord/config.json"))
                .expect("读配置"),
        )
        .expect("解析配置");
        let caches_dir = format!("{home}/.cache/mirrord");
        let proxies: Vec<crate::models::ProxyEntry> = cfg["proxies"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|px| crate::models::ProxyEntry {
                        id: px["id"].as_str().unwrap_or("").into(),
                        name: px["name"].as_str().unwrap_or("").into(),
                        url: px["url"].as_str().unwrap_or("").into(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        for p in cfg["platforms"].as_array().expect("平台数组") {
            let name = p["name"].as_str().unwrap_or("").to_string();
            let ptype: crate::models::PlatformType =
                serde_json::from_value(p["platform_type"].clone()).expect("类型");
            let entry = crate::models::PlatformEntry::new(
                name.clone(),
                p["username"].as_str().unwrap_or("").to_string(),
                p["base_url"].as_str().unwrap_or("").to_string(),
                p["web_url"].as_str().unwrap_or("").to_string(),
                p["token"].as_str().unwrap_or("").to_string(),
                ptype,
            );
            let mut entry = entry;
            if let Some(pid) = p.get("proxy_id").and_then(|v| v.as_str()) {
                entry.proxy_id = Some(pid.to_string());
            }
            let cache_path = format!("{caches_dir}/{name}.json");
            let Ok(cache_text) = std::fs::read_to_string(&cache_path) else {
                eprintln!("== [{name}] 无缓存，跳过");
                continue;
            };
            let cache: serde_json::Value = serde_json::from_str(&cache_text).expect("解析缓存");
            let Some(first) = cache["repos"].as_array().and_then(|a| a.first()) else {
                eprintln!("== [{name}] 缓存为空，跳过");
                continue;
            };
            let owner = first["owner"].as_str().unwrap_or("").to_string();
            let repo = first["name"].as_str().unwrap_or("").to_string();
            let desc = first["description"].as_str().unwrap_or("").to_string();
            let website = first["website"].as_str().unwrap_or("").to_string();
            let private = first["private"].as_bool().unwrap_or(false);
            eprintln!("== [{name} / {ptype:?}] 第一个仓库 {owner}/{repo}");

            let provider = match for_entry(&entry, &proxies) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("   ❌ provider 构造失败：{e}");
                    continue;
                }
            };
            let meta = crate::models::RepoMetadataUpdate {
                description: Some(desc.clone()),
                website: if website.is_empty() {
                    None
                } else {
                    Some(website.clone())
                },
                private,
            };
            if let Err(e) = provider.update_repo_metadata(&owner, &repo, meta).await {
                eprintln!("   ❌ 推送失败：{e:#}");
                continue;
            }
            match provider.get_repo_details(&owner, &repo).await {
                Ok(details) => {
                    let ok = details.description.as_deref() == Some(desc.as_str())
                        && details.private == private;
                    eprintln!(
                        "   {} 拉取成功：description={:?} private={}（期望 {:?}/{private}）",
                        if ok { "✅" } else { "⚠️ 不一致" },
                        details.description.as_deref().unwrap_or(""),
                        details.private,
                        desc
                    );
                }
                Err(e) => eprintln!("   ❌ 拉取详情失败：{e:#}"),
            }
        }
    }

    #[test]
    fn for_entry_supports_all_defined_types() {
        for platform_type in PlatformType::ALL {
            let entry = PlatformEntry::new(
                "p",
                "alice",
                "https://git.example.com",
                "https://git.example.com",
                "abcdefgh1234",
                platform_type,
            );
            let _provider = for_entry(&entry, &[]).expect("所有已定义平台类型都应有实现");
        }
    }

    #[test]
    fn for_entry_resolves_bound_proxy() {
        let entry = PlatformEntry::new(
            "p",
            "alice",
            "https://git.example.com",
            "",
            "abcdefgh1234",
            PlatformType::Gitea,
        );
        let mut entry = entry;
        let proxy = crate::models::ProxyEntry {
            id: "px-1".into(),
            name: "本地".into(),
            url: "socks5://127.0.0.1:1080".into(),
        };
        entry.proxy_id = Some(proxy.id.clone());
        // 代理存在与否不影响构造，仅影响内部 client 的连接方式。
        let _provider = for_entry(&entry, &[proxy]).expect("绑定代理的平台应能构造");
    }
}
