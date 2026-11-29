//! 强类型数据模型：配置、平台条目、仓库摘要/详情、元数据更新与同步目标配置。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 将访问令牌脱敏为 `****1234` 形式；不足 4 位则全部以 `*` 覆盖。
///
/// 所有 UI 显示与日志字段必须经此函数（或 [`PlatformEntry::masked_token`]）过滤。
pub fn mask_token(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() < 4 {
        "*".repeat(chars.len())
    } else {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("****{tail}")
    }
}

/// 远程 Git 托管平台类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlatformType {
    #[default]
    Gitea,
    Forgejo,
    GitLab,
    GitHub,
    AtomGit,
    Cnb,
    Codeup,
}

impl PlatformType {
    /// 全部可选平台类型（UI 下拉用）。
    pub const ALL: [PlatformType; 7] = [
        PlatformType::Gitea,
        PlatformType::Forgejo,
        PlatformType::GitLab,
        PlatformType::GitHub,
        PlatformType::AtomGit,
        PlatformType::Cnb,
        PlatformType::Codeup,
    ];

    /// 人类可读名称。
    pub fn display_name(self) -> &'static str {
        match self {
            PlatformType::Gitea => "Gitea",
            PlatformType::Forgejo => "Forgejo",
            PlatformType::GitLab => "GitLab",
            PlatformType::GitHub => "GitHub",
            PlatformType::AtomGit => "AtomGit",
            PlatformType::Cnb => "CNB",
            PlatformType::Codeup => "Codeup",
        }
    }
}

/// 组织名映射规则：源平台的组织名在该目标平台上的对应名称
/// （如源组织 `idev` 在 GitHub 平台上为 `idevsig`）。目标路径推导时，
/// 源归属的组织段（首段）命中 `from` 则替换为 `to`；仅替换首段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrgMapRule {
    /// 源平台上的组织名（源归属首段）。
    pub from: String,
    /// 该目标平台上的实际组织名。
    pub to: String,
}

/// 一个已配置的远程平台条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformEntry {
    /// 唯一标识（UUID），用作仓库映射键的一部分。
    pub id: String,
    /// 显示名称，如 "Main Gitea"。
    pub name: String,
    /// 认证用户名（与令牌一起构成 `https://username:token@host/...` 凭据）。
    #[serde(default)]
    pub username: String,
    /// API 基址，如 `https://git.example.com/api/v1`。
    pub base_url: String,
    /// 平台访问地址（站点首页，如 `https://git.example.com`），供浏览器打开。
    #[serde(default)]
    pub web_url: String,
    /// 绑定的代理条目 id；`None` 表示直连。
    #[serde(default)]
    pub proxy_id: Option<String>,
    /// 网页令牌（AtomGit 专用：网页端内部 API 的登录态 Bearer，与 API token 不同；
    /// 由用户从浏览器 F12 的 web-api 请求头复制填入）。
    #[serde(default)]
    pub web_token: String,
    /// 团队前缀（Codeup 专用：仓库真实路径首段，如 `jetsung/hello/world` 的 `jetsung`）。
    /// 镜像目标路径与自动建仓以此补全平台要求的层级，留空时退回 `<用户名>/<仓库名>`。
    #[serde(default)]
    pub team_prefix: String,
    /// 组织名映射规则（该平台的源组织 → 目标组织；批量镜像目标路径推导用）。
    #[serde(default)]
    pub org_map: Vec<OrgMapRule>,
    /// 访问令牌（持久化于本地配置；展示与日志一律脱敏）。
    pub token: String,
    /// 平台类型。
    pub platform_type: PlatformType,
}

impl PlatformEntry {
    /// 返回脱敏后的令牌（仅末 4 位可见）。
    pub fn masked_token(&self) -> String {
        mask_token(&self.token)
    }

    /// 生成新的平台条目，自动分配 UUID。
    pub fn new(
        name: impl Into<String>,
        username: impl Into<String>,
        base_url: impl Into<String>,
        web_url: impl Into<String>,
        token: impl Into<String>,
        platform_type: PlatformType,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            username: username.into(),
            base_url: base_url.into(),
            web_url: web_url.into(),
            proxy_id: None,
            web_token: String::new(),
            team_prefix: String::new(),
            org_map: Vec::new(),
            token: token.into(),
            platform_type,
        }
    }

    /// 仓库网页地址：优先使用平台访问地址拼接 `owner/repo`。
    pub fn web_repo_url(&self, owner: &str, repo: &str) -> Option<String> {
        let base = self.web_url.trim().trim_end_matches('/');
        if base.is_empty() || owner.is_empty() || repo.is_empty() {
            return None;
        }
        Some(format!("{base}/{owner}/{repo}"))
    }

    /// 平台设置中的「组织管控」页（CNB 专有）：`{站点}/{组织}/-/settings/groupControl`。
    /// CNB 把「通过 Open API 删除组织下资源」列为**危险操作**，默认关闭，删除仓库会因此被拒；
    /// 组织取仓库 owner 路径的**首段**（CNB 的 `org/group` 多级归属下，开关挂在顶层组织）。
    /// 其他平台无此设置页，返回 `None`。
    pub fn group_control_url(&self, owner: &str) -> Option<String> {
        if self.platform_type != PlatformType::Cnb {
            return None;
        }
        let base = self.web_url.trim().trim_end_matches('/');
        let org = owner
            .trim()
            .trim_matches('/')
            .split('/')
            .next()
            .unwrap_or_default();
        if base.is_empty() || org.is_empty() {
            return None;
        }
        Some(format!("{base}/{org}/-/settings/groupControl"))
    }

    /// 组装带凭据的 HTTPS 克隆 URL：`https://username:token@host/owner/repo.git`，
    /// host 由 base_url 经 [`PlatformEntry::git_host`] 推导；
    /// 用户名或令牌缺失时退化为不带凭据的 URL。结果含明文令牌，仅供用户主动导出，不得写入日志。
    #[allow(dead_code)] // 供后续服务端镜像配置导出使用；当前 UI 不展示含明文令牌的 URL。
    pub fn authenticated_clone_url(&self, owner: &str, repo: &str) -> String {
        let host = self.git_host();
        if self.username.is_empty() || self.token.is_empty() {
            format!("https://{host}/{owner}/{repo}.git")
        } else {
            format!(
                "https://{}:{}@{host}/{owner}/{repo}.git",
                self.username, self.token
            )
        }
    }

    /// 从 base_url 推导 git 仓库主机：取 `scheme://host` 前缀（忽略 API 路径），
    /// 并把官方 API 主机映射为对应的 git 主机（如 `api.github.com` → `github.com`）；
    /// 自建实例的 API 主机与 git 主机一致，直接返回。
    pub fn git_host(&self) -> String {
        let base = self.base_url.trim();
        let rest = base.split_once("://").map(|(_, rest)| rest).unwrap_or(base);
        let host = rest
            .split('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches('/');
        match host {
            "api.github.com" => "github.com".to_string(),
            "api.atomgit.com" => "atomgit.com".to_string(),
            "api.cnb.cool" => "cnb.cool".to_string(),
            "openapi-rdc.aliyuncs.com" => "codeup.aliyun.com".to_string(),
            other => other.to_string(),
        }
    }
}

/// 推送镜像信息（AtomGit 的 `push_remote_mirrors`、Gitea/Forgejo 的 `push_mirrors`、
/// GitLab 的 `remote_mirrors` 响应统一映射）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushMirrorInfo {
    /// 镜像记录 id（AtomGit/GitLab 为数字 id；Gitea/Forgejo 无独立 id，此字段为 0）。
    #[allow(dead_code)]
    pub id: i64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub force: bool,
    /// 是否私有镜像（当前 UI 未展示，保留以记录实测结构）。
    #[serde(default)]
    #[allow(dead_code)]
    pub is_private: bool,
    #[serde(default)]
    pub number_of_failures: i64,
    #[serde(default)]
    pub created_at: Option<String>,
    /// 上次同步时间（实测可能为空串，当前 UI 未展示）。
    #[serde(default)]
    #[allow(dead_code)]
    pub last_update_at: Option<String>,
    /// Gitea/Forgejo 的 remote_name（删除镜像时的路径参数；其他平台为 None）。
    #[serde(default)]
    #[allow(dead_code)]
    pub remote_name: Option<String>,
}

impl PushMirrorInfo {
    /// 解析镜像 URL 的 (host, 归属路径)（去 `.git`；如 `codeup.aliyun.com` +
    /// `jetsung/jetsung/unidns`），用于与平台条目匹配。
    pub fn parse_target(&self) -> Option<(String, String)> {
        let rest = self.url.split_once("://").map(|(_, rest)| rest)?;
        let (authority, path) = rest.split_once('/')?;
        // 镜像 URL 带凭据（`https://user:token@host/path.git`）：比对只认主机名，
        // 否则带凭据的 host 段永不等于 `PlatformEntry::git_host()`，已有镜像会被判为缺失
        // 而重复创建（重复请求还会吃满平台的每分钟限额）。
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if host.is_empty() || path.is_empty() {
            return None;
        }
        Some((host.to_string(), path.to_string()))
    }
}

/// 仓库列表行（摘要信息）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoSummary {
    /// 归属者（用户或组织）登录名。
    pub owner: String,
    /// 仓库名（展示名）。
    pub name: String,
    /// 仓库 URL 路径段（AtomGit 的 `name` 与 `path` 可不同，如 `UniDNS` vs `unidns`）。
    /// 仅 AtomGit 填充（缺失时回退 `name`）；其他平台为空，消费侧回退 `name`。
    /// 旧缓存无此字段时反序列化为空串。
    #[serde(default)]
    pub path: String,
    /// `owner/name` 全名。
    pub full_name: String,
    /// 描述。
    pub description: Option<String>,
    /// 主页 URL。
    pub website: Option<String>,
    /// 是否私有。
    pub private: bool,
    /// 仓库网页地址（供浏览器打开；缺失时可用平台访问地址推导）。
    #[serde(default)]
    pub web_url: Option<String>,
    /// 推送镜像列表（AtomGit 实测快照；其他平台为空，不序列化空值）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub push_mirrors: Vec<PushMirrorInfo>,
    /// 最后更新时间（ISO 8601 字符串，原样展示）。
    pub updated_at: Option<String>,
}

/// 单个仓库的详细信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDetails {
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub description: Option<String>,
    pub website: Option<String>,
    pub private: bool,
    pub default_branch: Option<String>,
    pub html_url: Option<String>,
    pub updated_at: Option<String>,
}

impl From<&RepoDetails> for RepoSummary {
    /// 详情 → 列表行（编辑弹窗保存后的单条同步用；push_mirrors 由调用方保留）。
    fn from(d: &RepoDetails) -> Self {
        Self {
            owner: d.owner.clone(),
            name: d.name.clone(),
            path: String::new(),
            full_name: d.full_name.clone(),
            description: d.description.clone(),
            website: d.website.clone(),
            private: d.private,
            web_url: d.html_url.clone(),
            push_mirrors: Vec::new(),
            updated_at: d.updated_at.clone(),
        }
    }
}

/// 对源平台仓库元数据的更新载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoMetadataUpdate {
    pub description: Option<String>,
    pub website: Option<String>,
    pub private: bool,
}

/// 一个源仓库到镜像/同步目标的配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoSyncConfig {
    /// 目标平台条目 id（对应 [`PlatformEntry::id`]）。
    pub target_platform_id: String,
    /// 目标归属者（用户或组织）。
    pub target_owner: String,
    /// 目标仓库名。
    pub target_repo: String,
    /// 目标缺失时是否自动创建。
    pub auto_create: bool,
    /// 自动创建时是否设为私有。
    pub target_private: bool,
}

/// 一个网络代理条目：URL 内含协议，如 `socks5://127.0.0.1:1080`、`http://…`、`https://…`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyEntry {
    /// 唯一标识（UUID）。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 代理 URL（含协议）。
    pub url: String,
}

/// 单次 HTTP 请求的默认超时秒数（全局设置；可在「全局设置」弹窗调整）。
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;

/// 单次请求超时的合法范围（秒）。
pub const REQUEST_TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=600;

/// 校验超时秒数是否在合法范围内。
pub fn request_timeout_secs_error(secs: u64) -> Option<String> {
    if REQUEST_TIMEOUT_SECS_RANGE.contains(&secs) {
        None
    } else {
        Some(format!(
            "请求超时需在 {} 到 {} 秒之间",
            REQUEST_TIMEOUT_SECS_RANGE.start(),
            REQUEST_TIMEOUT_SECS_RANGE.end()
        ))
    }
}

/// 顶层本地配置文档（craft-settings 存储为 `config.toml`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    /// 已配置的平台列表。
    #[serde(default)]
    pub platforms: Vec<PlatformEntry>,
    /// 可选的网络代理列表。
    #[serde(default)]
    pub proxies: Vec<ProxyEntry>,
    /// 仓库同步映射，键为 `{source_platform_id}:{owner}/{repo}`。
    #[serde(default)]
    pub repo_mappings: HashMap<String, RepoSyncConfig>,
    /// 单次 HTTP 请求超时秒数（全局设置；旧配置缺省时取 30 秒）。
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,
}

fn default_request_timeout_secs() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_SECS
}

impl AppConfig {
    /// 生成映射键：`{source_platform_id}:{owner}/{repo}`。
    pub fn mapping_key(platform_id: &str, owner: &str, repo: &str) -> String {
        format!("{platform_id}:{owner}/{repo}")
    }

    /// 判断平台名称是否已被其他平台占用（编辑时排除自身）。
    pub fn is_name_taken(&self, name: &str, exclude_id: Option<&str>) -> bool {
        self.platforms
            .iter()
            .any(|p| p.name == name && Some(p.id.as_str()) != exclude_id)
    }

    /// 移除平台并清理其关联的仓库映射（作为源或作为目标的映射），返回是否发生变更。
    pub fn remove_platform(&mut self, platform_id: &str) -> bool {
        let before = self.platforms.len();
        self.platforms.retain(|p| p.id != platform_id);
        let removed = self.platforms.len() != before;
        let source_prefix = format!("{platform_id}:");
        self.repo_mappings.retain(|key, cfg| {
            !key.starts_with(&source_prefix) && cfg.target_platform_id != platform_id
        });
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_token_shows_last_four() {
        assert_eq!(mask_token("abcdefgh1234"), "****1234");
    }

    #[test]
    fn mask_token_short_fully_masked() {
        assert_eq!(mask_token("abc"), "***");
        assert_eq!(mask_token(""), "");
    }

    #[test]
    fn parse_target_strips_credentials_and_git_suffix() {
        let mirror = PushMirrorInfo {
            id: 7,
            url: "https://jetsung:SECRET@atomgit.com/jetsung/unidns.git".to_string(),
            force: true,
            is_private: false,
            number_of_failures: 0,
            created_at: None,
            last_update_at: None,
            remote_name: None,
        };
        assert_eq!(
            mirror.parse_target(),
            Some(("atomgit.com".to_string(), "jetsung/unidns".to_string()))
        );
        // 无凭据形态同样可用。
        let plain = PushMirrorInfo {
            url: "https://gitea.example.com/a/b".to_string(),
            ..mirror
        };
        assert_eq!(
            plain.parse_target(),
            Some(("gitea.example.com".to_string(), "a/b".to_string()))
        );
    }

    #[test]
    fn masked_token_method_uses_shared_masking() {
        let entry = PlatformEntry::new(
            "p",
            "alice",
            "https://git.example.com/api/v1",
            "https://git.example.com",
            "abcdefgh1234",
            PlatformType::Gitea,
        );
        assert_eq!(entry.masked_token(), "****1234");
    }

    #[test]
    fn authenticated_clone_url_composes_credentials() {
        let entry = PlatformEntry::new(
            "gh",
            "alice",
            "https://api.github.com",
            "",
            "abcdefgh1234",
            PlatformType::GitHub,
        );
        assert_eq!(
            entry.authenticated_clone_url("org", "repo"),
            "https://alice:abcdefgh1234@github.com/org/repo.git"
        );
    }

    #[test]
    fn retired_oauth_keys_load_and_are_not_written_back() {
        // 历史配置里残留的 OAuth 客户端字段：读取不报错（serde 忽略未知字段），
        // 写回时自然消失，其余字段（含新增的 team_prefix）保持不变。
        let legacy = r#"{
            "platforms": [{
                "id": "p1", "name": "codeup", "username": "jetsung",
                "base_url": "https://openapi-rdc.aliyuncs.com", "web_url": "",
                "token": "tk", "platform_type": "codeup",
                "oauth_client_id": "cid", "oauth_client_secret": "secret"
            }],
            "proxies": [], "repo_mappings": {}
        }"#;
        let cfg: AppConfig = serde_json::from_str(legacy).expect("旧配置应能加载");
        assert_eq!(cfg.platforms[0].team_prefix, "");
        let written = serde_json::to_string(&cfg).expect("序列化");
        assert!(!written.contains("oauth_client"));
        assert!(written.contains("\"team_prefix\":"));
    }

    #[test]
    fn team_prefix_round_trips_through_config() {
        let mut entry = PlatformEntry::new(
            "codeup",
            "jetsung",
            "https://openapi-rdc.aliyuncs.com",
            "https://codeup.aliyun.com",
            "tk",
            PlatformType::Codeup,
        );
        entry.team_prefix = "jetsung".into();
        let json = serde_json::to_string(&entry).unwrap();
        let back: PlatformEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.team_prefix, "jetsung");
    }

    #[test]
    fn authenticated_clone_url_degrades_without_credentials() {
        let mut entry = PlatformEntry::new(
            "gh",
            "alice",
            "https://api.github.com",
            "",
            "abcdefgh1234",
            PlatformType::GitHub,
        );
        entry.username = String::new();
        assert_eq!(
            entry.authenticated_clone_url("org", "repo"),
            "https://github.com/org/repo.git"
        );
        entry.username = "alice".into();
        entry.token = String::new();
        assert_eq!(
            entry.authenticated_clone_url("org", "repo"),
            "https://github.com/org/repo.git"
        );
    }

    #[test]
    fn git_host_maps_official_api_hosts() {
        let github = PlatformEntry::new(
            "gh",
            "a",
            "https://api.github.com",
            "",
            "t",
            PlatformType::GitHub,
        );
        assert_eq!(
            github.authenticated_clone_url("org", "repo"),
            "https://a:t@github.com/org/repo.git"
        );
        let atomgit = PlatformEntry::new(
            "ag",
            "a",
            "https://api.atomgit.com/api/v5",
            "",
            "t",
            PlatformType::AtomGit,
        );
        assert_eq!(
            atomgit.authenticated_clone_url("org", "repo"),
            "https://a:t@atomgit.com/org/repo.git"
        );
        let gitea = PlatformEntry::new(
            "g",
            "a",
            "https://git.example.com/api/v1/",
            "",
            "t",
            PlatformType::Gitea,
        );
        assert_eq!(
            gitea.authenticated_clone_url("org", "repo"),
            "https://a:t@git.example.com/org/repo.git"
        );
        let ghe = PlatformEntry::new(
            "ghe",
            "a",
            "https://ghe.corp.example.com/api/v3",
            "",
            "t",
            PlatformType::GitHub,
        );
        assert_eq!(
            ghe.authenticated_clone_url("org", "repo"),
            "https://a:t@ghe.corp.example.com/org/repo.git"
        );
    }

    #[test]
    fn platform_entry_username_is_backward_compatible() {
        // 旧配置 JSON 无 username/web_url 字段时应反序列化为空串。
        let json = r#"{"id":"x","name":"p","base_url":"https://git.example.com/api/v1","token":"t","platform_type":"gitea"}"#;
        let entry: PlatformEntry = serde_json::from_str(json).expect("旧配置应可反序列化");
        assert_eq!(entry.username, "");
        assert_eq!(entry.web_url, "");
    }

    #[test]
    fn web_repo_url_composes_from_platform_base() {
        let entry = PlatformEntry::new(
            "p",
            "u",
            "https://git.example.com/api/v1",
            "https://git.example.com/",
            "t",
            PlatformType::Gitea,
        );
        assert_eq!(
            entry.web_repo_url("alice", "demo"),
            Some("https://git.example.com/alice/demo".to_string())
        );
        let empty = PlatformEntry::new(
            "p",
            "u",
            "https://git.example.com/api/v1",
            "",
            "t",
            PlatformType::Gitea,
        );
        assert_eq!(empty.web_repo_url("alice", "demo"), None);
    }

    #[test]
    fn group_control_url_only_for_cnb() {
        let cnb = PlatformEntry::new(
            "p",
            "u",
            "https://api.cnb.cool",
            "https://cnb.cool/",
            "t",
            PlatformType::Cnb,
        );
        assert_eq!(
            cnb.group_control_url("JetsungOrg"),
            Some("https://cnb.cool/JetsungOrg/-/settings/groupControl".to_string())
        );
        // 多级归属（org/group）时开关挂在顶层组织，取路径首段。
        assert_eq!(
            cnb.group_control_url("JetsungOrg/sub"),
            Some("https://cnb.cool/JetsungOrg/-/settings/groupControl".to_string())
        );
        assert_eq!(cnb.group_control_url(""), None);
        let gitea = PlatformEntry::new(
            "p",
            "u",
            "https://git.example.com/api/v1",
            "https://git.example.com",
            "t",
            PlatformType::Gitea,
        );
        assert_eq!(gitea.group_control_url("alice"), None);
    }

    #[test]
    fn repo_summary_without_path_defaults_to_empty() {
        // 旧缓存（新增 path 字段之前写入）缺少该字段时仍应可反序列化。
        let json = r#"{"owner":"alice","name":"demo","full_name":"alice/demo","description":null,"website":null,"private":false,"updated_at":null}"#;
        let summary: RepoSummary = serde_json::from_str(json).expect("旧缓存应可反序列化");
        assert_eq!(summary.path, "");
    }

    #[test]
    fn app_config_default_is_empty() {
        let cfg = AppConfig::default();
        assert!(cfg.platforms.is_empty());
        assert!(cfg.repo_mappings.is_empty());
    }

    #[test]
    fn request_timeout_defaults_to_30_when_missing_in_config() {
        // 旧配置无 request_timeout_secs 字段：反序列化回退默认 30（向后兼容）。
        let legacy: AppConfig = serde_json::from_str(
            r#"{"platforms":[],"proxies":[],"repo_mappings":{}}"#,
        )
        .expect("旧配置应能加载");
        assert_eq!(legacy.request_timeout_secs, DEFAULT_REQUEST_TIMEOUT_SECS);
        // 序列化写出该字段（下次加载仍显式保留）。
        let text = serde_json::to_string(&legacy).unwrap();
        assert!(text.contains("\"request_timeout_secs\":30"));
    }

    #[test]
    fn request_timeout_secs_range_is_validated() {
        assert!(request_timeout_secs_error(1).is_none());
        assert!(request_timeout_secs_error(30).is_none());
        assert!(request_timeout_secs_error(600).is_none());
        assert!(request_timeout_secs_error(0).is_some());
        assert!(request_timeout_secs_error(601).is_some());
    }

    #[test]
    fn platform_type_serializes_lowercase() {
        let json = serde_json::to_string(&PlatformType::Forgejo).expect("serialize");
        assert_eq!(json, r#""forgejo""#);
        let back: PlatformType = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, PlatformType::Forgejo);
    }

    #[test]
    fn platform_type_includes_atomgit() {
        assert!(PlatformType::ALL.contains(&PlatformType::AtomGit));
        assert_eq!(PlatformType::AtomGit.display_name(), "AtomGit");
        let json = serde_json::to_string(&PlatformType::AtomGit).expect("serialize");
        assert_eq!(json, r#""atomgit""#);
        let back: PlatformType = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, PlatformType::AtomGit);
    }

    #[test]
    fn git_host_maps_codeup_api_domain() {
        let codeup = PlatformEntry::new(
            "cu",
            "jetsung",
            "https://openapi-rdc.aliyuncs.com",
            "https://codeup.aliyun.com",
            "t",
            PlatformType::Codeup,
        );
        assert_eq!(codeup.git_host(), "codeup.aliyun.com");
    }

    #[test]
    fn platform_name_uniqueness_excludes_self() {
        let mut cfg = AppConfig::default();
        cfg.platforms.push(PlatformEntry::new(
            "A",
            "u",
            "https://a/api/v1",
            "",
            "t1",
            PlatformType::Gitea,
        ));
        let a_id = cfg.platforms[0].id.clone();
        assert!(cfg.is_name_taken("A", None));
        assert!(
            !cfg.is_name_taken("A", Some(&a_id)),
            "编辑时排除自身不应报重名"
        );
        assert!(!cfg.is_name_taken("B", None));
    }

    #[test]
    fn remove_platform_cleans_related_mappings() {
        let mut cfg = AppConfig::default();
        cfg.platforms.push(PlatformEntry::new(
            "src",
            "u",
            "https://s/api/v1",
            "https://s",
            "t",
            PlatformType::Gitea,
        ));
        cfg.platforms.push(PlatformEntry::new(
            "dst",
            "u",
            "https://d/api/v1",
            "https://d",
            "t",
            PlatformType::Forgejo,
        ));
        let (src_id, dst_id) = (cfg.platforms[0].id.clone(), cfg.platforms[1].id.clone());

        cfg.repo_mappings.insert(
            AppConfig::mapping_key(&src_id, "alice", "demo"),
            RepoSyncConfig {
                target_platform_id: dst_id.clone(),
                target_owner: "b".into(),
                target_repo: "demo".into(),
                auto_create: false,
                target_private: true,
            },
        );
        cfg.repo_mappings.insert(
            AppConfig::mapping_key(&dst_id, "bob", "other"),
            RepoSyncConfig {
                target_platform_id: src_id.clone(),
                target_owner: "a".into(),
                target_repo: "other".into(),
                auto_create: false,
                target_private: true,
            },
        );

        assert!(cfg.remove_platform(&src_id));
        assert_eq!(cfg.platforms.len(), 1);
        assert_eq!(cfg.platforms[0].id, dst_id);
        // 以 src 为源的映射与以 src 为目标的映射均被清理。
        assert!(cfg.repo_mappings.is_empty());
        assert!(!cfg.remove_platform(&src_id), "重复删除应返回 false");
    }
}
