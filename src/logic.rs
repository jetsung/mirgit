//! 纯业务逻辑函数：镜像路径推导、搜索/排序与官方地址补全。
//! 从原 egui `app.rs` 拆出，单测随函数迁移，供 Web handlers/tasks 与前端共用。

use crate::models::{PlatformEntry, PlatformType, RepoSummary};

/// 平台地址预设（添加平台表单用）：
/// - `fixed = true`：SaaS 官方地址固定，表单只读不可编辑（GitHub / AtomGit / Codeup）；
/// - `fixed = false`：默认地址（可改为自建实例地址），表单预填（Gitea / Forgejo / CNB / GitLab）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformUrlPreset {
    pub web: &'static str,
    pub api: &'static str,
    pub fixed: bool,
}

/// 取平台的访问地址 / API 基址预设；每个平台类型均有值。
pub fn platform_url_preset(platform_type: PlatformType) -> PlatformUrlPreset {
    match platform_type {
        PlatformType::GitHub => PlatformUrlPreset {
            web: "https://github.com",
            api: "https://api.github.com",
            fixed: true,
        },
        PlatformType::AtomGit => PlatformUrlPreset {
            web: "https://atomgit.com",
            api: "https://api.atomgit.com/api/v5",
            fixed: true,
        },
        PlatformType::Codeup => PlatformUrlPreset {
            web: "https://codeup.aliyun.com",
            api: "https://openapi-rdc.aliyuncs.com",
            fixed: true,
        },
        PlatformType::Gitea => PlatformUrlPreset {
            web: "https://gitea.com",
            api: "https://gitea.com/api/v1",
            fixed: false,
        },
        PlatformType::Forgejo => PlatformUrlPreset {
            web: "https://codeberg.org",
            api: "https://codeberg.org/api/v1",
            fixed: false,
        },
        PlatformType::Cnb => PlatformUrlPreset {
            web: "https://cnb.cool",
            api: "https://api.cnb.cool",
            fixed: false,
        },
        PlatformType::GitLab => PlatformUrlPreset {
            web: "https://gitlab.com",
            api: "https://gitlab.com/api/v4",
            fixed: false,
        },
    }
}

/// 目标路径拆分：末段为仓库名，前面为归属（无归属段时用目标平台用户名）。
pub fn split_repo_path(path: &str, fallback_owner: &str) -> (String, String) {
    let repo_name = path.rsplit('/').next().unwrap_or(path).to_string();
    let owner = path
        .strip_suffix(&repo_name)
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_default();
    let owner = if owner.is_empty() {
        fallback_owner.to_string()
    } else {
        owner
    };
    (owner, repo_name)
}

/// 规范化 Codeup 目标仓库路径：
/// Codeup 真实路径首段是团队（组织）名，平台不存在两段地址。
/// 若配置了非空团队前缀：
/// - 一段仓库名补全为 `<prefix>/<owner>/<name>`；
/// - 两段 `<owner>/<name>` 补全首段团队前缀为 `<prefix>/<owner>/<name>`；
/// - 三段及以上则确保首段团队前缀与当前配置一致（前缀变更时动态替换首段）；
/// - 若团队前缀留空，三段路径剥离首段退回两段。
///
/// 非 Codeup 平台原样返回去首尾空白与斜杠后的路径。
pub fn normalize_codeup_target_path(
    target: &PlatformEntry,
    path: &str,
    fallback_owner: &str,
) -> String {
    let clean = path.trim().trim_matches('/');
    if clean.is_empty() {
        return String::new();
    }
    if target.platform_type != PlatformType::Codeup {
        return clean.to_string();
    }
    let prefix = target.team_prefix.trim().trim_matches('/');
    let segments: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    if prefix.is_empty() {
        if segments.len() > 2 {
            return segments[1..].join("/");
        }
        return clean.to_string();
    }
    match segments.len() {
        0 => String::new(),
        1 => {
            let owner = if !fallback_owner.trim().is_empty() {
                fallback_owner.trim().trim_matches('/')
            } else if !target.username.trim().is_empty() {
                target.username.trim()
            } else {
                "owner"
            };
            format!("{prefix}/{owner}/{}", segments[0])
        }
        2 => format!("{prefix}/{}/{}", segments[0], segments[1]),
        _ => {
            let rest = segments[1..].join("/");
            format!("{prefix}/{rest}")
        }
    }
}

#[allow(dead_code)]
/// 镜像场景的源仓库标识：优先 URL 路径段（AtomGit 的 `name` 与 `path` 可不同，
/// 例如 `UniDNS` 与 `unidns`），缺失时回退显示名。
pub fn mirror_source_path(repo: &RepoSummary) -> String {
    let path = repo.path.trim();
    if path.is_empty() {
        repo.name.clone()
    } else {
        path.to_string()
    }
}

#[allow(dead_code)]
/// 镜像目标仓库路径初值：Codeup 的仓库真实路径首段是团队（组织）名，
/// 只拼两段会得到平台上不存在的地址，故用配置里的团队前缀补全为三段；
/// 其余平台沿用「用户名/仓库名」。前缀留空时退回两段，不拼出多余的斜杠。
/// 按目标平台的组织名映射规则替换源归属的组织段（首段）：
/// 首段命中某条规则的 `from` 则替换为该规则的 `to`（仅首段，子群组段不替换）；未命中原样返回。
pub fn apply_org_map(owner: &str, org_map: &[crate::models::OrgMapRule]) -> String {
    let owner = owner.trim().trim_matches('/');
    if owner.is_empty() {
        return String::new();
    }
    let (first, rest) = match owner.split_once('/') {
        Some((f, r)) => (f, Some(r)),
        None => (owner, None),
    };
    let mapped = org_map
        .iter()
        .find(|r| r.from.trim() == first && !r.to.trim().is_empty())
        .map(|r| r.to.trim().to_string());
    match mapped {
        // 首段替换，剩余段（子群组等）整体保留。
        Some(to) => match rest {
            Some(r) if !r.is_empty() => format!("{to}/{r}"),
            _ => to,
        },
        None => owner.to_string(),
    }
}

#[allow(dead_code)]
pub fn default_mirror_target_path(
    target: &PlatformEntry,
    source_owner: &str,
    repo_name: &str,
) -> String {
    // 目标仓库跟随源仓库的当前归属：源仓库转移到其他用户/组织后，未添加镜像的目标行
    // 必须一起改到新归属（否则仍指向旧归属的同名项目）。源归属缺失时退回目标平台用户名，
    // 避免拼出 `/.` 这类无效路径。
    let owner = source_owner.trim().trim_matches('/');
    let owner = if owner.is_empty() {
        target.username.trim()
    } else {
        owner
    };
    // 组织名映射：源归属组织段经该平台的映射规则替换（仅首段）。
    let owner = apply_org_map(owner, &target.org_map);
    let prefix = target.team_prefix.trim().trim_matches('/');
    if target.platform_type == PlatformType::Codeup && !prefix.is_empty() {
        return format!("{prefix}/{owner}/{repo_name}");
    }
    format!("{owner}/{repo_name}")
}

/// 镜像目标凭据可用性判定：用户名为空时拼出的克隆地址不含登录名，平台侧推送必然鉴权失败，
/// 且失败发生在镜像创建成功之后（列表看不出异常，只表现为「永不同步」），因此必须在发请求前拦截。
/// 各项目默认登录名无可靠依据（GitLab 的 `oauth2`、Codeup/CNB 未证实），不做猜测式补全。
pub fn mirror_target_credentials_error(target: &PlatformEntry) -> Option<String> {
    if target.username.trim().is_empty() {
        return Some(format!(
            "目标平台「{}」未填写用户名，镜像推送将无法鉴权，请在「编辑平台」补填",
            target.name
        ));
    }
    None
}

#[allow(dead_code)]
/// 宽松认领：镜像 URL 的主机与该平台一致即认定属于该平台（不再要求路径落在
/// 用户名/期望目标命名空间下）。用于「已添加镜像的行回填实际路径 + 提供 移除」——
/// 平台侧已存在的镜像无论目标路径如何改过，都必须在本行显示并可移除，
/// 否则会被误当成未添加而重复创建。创建去重仍用严格的 [`mirror_belongs_to`]。
pub fn mirror_owned_by_platform(target: &PlatformEntry, mirror_host: &str) -> bool {
    target.git_host() == mirror_host
}

#[allow(dead_code)]
/// 推送镜像 URL 是否属于该目标平台：主机一致，且路径等于该平台的期望目标路径
/// （初值随源仓库归属，转移后仍是新归属），或落在平台用户名/团队前缀的命名空间下。
/// 后者兼容用户手工改过目标路径的情况。
pub fn mirror_belongs_to(
    target: &PlatformEntry,
    mirror_host: &str,
    mirror_path: &str,
    source_owner: &str,
    repo_name: &str,
) -> bool {
    if target.git_host() != mirror_host {
        return false;
    }
    let expected = default_mirror_target_path(target, source_owner, repo_name);
    if mirror_path == expected {
        return true;
    }
    if target.username.is_empty() {
        return true;
    }
    if mirror_path.split('/').next() == Some(target.username.as_str()) {
        return true;
    }
    if target.platform_type == PlatformType::Codeup {
        let prefix = target.team_prefix.trim().trim_matches('/');
        return mirror_path.split('/').nth(1) == Some(target.username.as_str())
            || (!prefix.is_empty() && mirror_path.split('/').next() == Some(prefix));
    }
    false
}

#[allow(dead_code)]
/// 截断文本到最多 `max` 个字符，超出以 `...` 结尾（按 Unicode 字符计）。
pub fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let head: String = text.chars().take(max).collect();
        format!("{head}...")
    } else {
        text.to_string()
    }
}

/// 对推送镜像 URL 进行安全脱敏（剥除认证凭据中的账号与令牌），用于悬停展示兜底。
pub fn sanitize_mirror_url(url: &str) -> String {
    if let Some((schema, rest)) = url.split_once("://")
        && let Some((_auth, host_path)) = rest.split_once('@')
    {
        return format!("{schema}://{host_path}");
    }
    url.to_string()
}

/// 仓库排序列枚举（支持单列排序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum RepoSortColumn {
    Path,
    Description,
    Visibility,
    Updated,
}

#[allow(dead_code)]
/// 判定仓库是否匹配搜索查询词（大小写不敏感，空查询全匹配；路径/描述/可见性 OR 匹配）。
pub fn repo_matches_search(repo: &RepoSummary, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let path_hit = repo.full_name.to_lowercase().contains(&q);
    let desc_hit = repo
        .description
        .as_deref()
        .unwrap_or_default()
        .to_lowercase()
        .contains(&q);
    let vis_hit = if repo.private {
        q.contains("私有") || q.contains("private") || q == "私"
    } else {
        q.contains("公开") || q.contains("public") || q == "公"
    };
    path_hit || desc_hit || vis_hit
}

/// 判断可选字符串是否非空且非空白。
fn str_is_non_empty(s: &Option<String>) -> bool {
    s.as_deref()
        .map(|val| !val.trim().is_empty())
        .unwrap_or(false)
}

#[allow(dead_code)]
/// 仓库比较逻辑：支持单列排序与升降序。
///
/// 规则：
/// - 路径：`full_name` 小写字典序比较，相等时以原始字符串兜底；
/// - 描述/最后更新：缺失（None 或纯空白）视为无值，无值在升序与降序下均排在末尾；
///   两者皆有值时按方向排序（描述按小写比较，最后更新按 ISO 字典序）；
/// - 可见性：升序公开在前（private = false 先于 true），降序私有在前；
/// - 排序稳定。
pub fn compare_repos(
    a: &RepoSummary,
    b: &RepoSummary,
    column: RepoSortColumn,
    ascending: bool,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    match column {
        RepoSortColumn::Path => {
            let a_lower = a.full_name.to_lowercase();
            let b_lower = b.full_name.to_lowercase();
            let mut cmp = a_lower.cmp(&b_lower);
            if cmp == Ordering::Equal {
                cmp = a.full_name.cmp(&b.full_name);
            }
            if ascending { cmp } else { cmp.reverse() }
        }
        RepoSortColumn::Description => {
            let a_has = str_is_non_empty(&a.description);
            let b_has = str_is_non_empty(&b.description);
            match (a_has, b_has) {
                (false, false) => Ordering::Equal,
                (true, false) => Ordering::Less, // a 有值，b 无值 -> a 在前（升降序恒定）
                (false, true) => Ordering::Greater, // a 无值，b 有值 -> a 在后（升降序恒定）
                (true, true) => {
                    let a_desc = a.description.as_deref().unwrap_or_default().trim();
                    let b_desc = b.description.as_deref().unwrap_or_default().trim();
                    let mut cmp = a_desc.to_lowercase().cmp(&b_desc.to_lowercase());
                    if cmp == Ordering::Equal {
                        cmp = a_desc.cmp(b_desc);
                    }
                    if ascending { cmp } else { cmp.reverse() }
                }
            }
        }
        RepoSortColumn::Visibility => {
            let cmp = a.private.cmp(&b.private);
            if ascending { cmp } else { cmp.reverse() }
        }
        RepoSortColumn::Updated => {
            let a_has = str_is_non_empty(&a.updated_at);
            let b_has = str_is_non_empty(&b.updated_at);
            match (a_has, b_has) {
                (false, false) => Ordering::Equal,
                (true, false) => Ordering::Less, // a 有值，b 无值 -> a 在前（升降序恒定）
                (false, true) => Ordering::Greater, // a 无值，b 有值 -> a 在后（升降序恒定）
                (true, true) => {
                    let a_up = a.updated_at.as_deref().unwrap_or_default().trim();
                    let b_up = b.updated_at.as_deref().unwrap_or_default().trim();
                    let cmp = a_up.cmp(b_up);
                    if ascending { cmp } else { cmp.reverse() }
                }
            }
        }
    }
}

#[allow(dead_code)]
/// 稳定排序仓库引用切片。
pub fn sort_repo_refs(repos: &mut [&RepoSummary], column: RepoSortColumn, ascending: bool) {
    repos.sort_by(|a, b| compare_repos(a, b, column, ascending));
}

#[allow(dead_code)]
/// 点击列标题切换排序状态：正序（升序）→ 倒序（降序）→ 默认排序（最后更新倒序），三态循环；
/// 默认列（最后更新）在降序时再次点击切回正序；点击不同列时直接切到该列正序。
pub fn toggle_repo_sort(
    current: Option<(RepoSortColumn, bool)>,
    clicked: RepoSortColumn,
) -> Option<(RepoSortColumn, bool)> {
    match current {
        Some((col, true)) if col == clicked => Some((col, false)),
        Some((col, false)) if col == clicked && clicked == RepoSortColumn::Updated => {
            Some((col, true))
        }
        Some((col, false)) if col == clicked => Some((RepoSortColumn::Updated, false)),
        _ => Some((clicked, true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_limits_and_suffix() {
        assert_eq!(truncate_chars("短描述", 30), "短描述");
        let long = "字".repeat(35);
        let truncated = truncate_chars(&long, 30);
        assert_eq!(truncated.chars().count(), 33, "30 字符 + ...");
        assert!(truncated.ends_with("..."));
        assert_eq!(truncate_chars("", 30), "");
    }

    #[test]
    fn sanitize_mirror_url_strips_credentials() {
        assert_eq!(
            sanitize_mirror_url("https://user:token@atomgit.com/org/repo.git"),
            "https://atomgit.com/org/repo.git"
        );
        assert_eq!(
            sanitize_mirror_url("https://token@gitlab.com/org/repo.git"),
            "https://gitlab.com/org/repo.git"
        );
        assert_eq!(
            sanitize_mirror_url("https://github.com/org/repo"),
            "https://github.com/org/repo"
        );
    }

    #[test]
    fn url_presets_cover_every_platform() {
        // 固定官方地址（只读）：GitHub / AtomGit / Codeup。
        for (pt, web, api) in [
            (
                PlatformType::GitHub,
                "https://github.com",
                "https://api.github.com",
            ),
            (
                PlatformType::AtomGit,
                "https://atomgit.com",
                "https://api.atomgit.com/api/v5",
            ),
            (
                PlatformType::Codeup,
                "https://codeup.aliyun.com",
                "https://openapi-rdc.aliyuncs.com",
            ),
        ] {
            let p = platform_url_preset(pt);
            assert_eq!((p.web, p.api, p.fixed), (web, api, true), "{pt:?}");
        }
        // 默认地址（可编辑）：Gitea / Forgejo / CNB / GitLab。
        for (pt, web, api) in [
            (
                PlatformType::Gitea,
                "https://gitea.com",
                "https://gitea.com/api/v1",
            ),
            (
                PlatformType::Forgejo,
                "https://codeberg.org",
                "https://codeberg.org/api/v1",
            ),
            (
                PlatformType::Cnb,
                "https://cnb.cool",
                "https://api.cnb.cool",
            ),
            (
                PlatformType::GitLab,
                "https://gitlab.com",
                "https://gitlab.com/api/v4",
            ),
        ] {
            let p = platform_url_preset(pt);
            assert_eq!((p.web, p.api, p.fixed), (web, api, false), "{pt:?}");
        }
    }

    fn entry_of(pt: PlatformType, username: &str, team_prefix: &str) -> PlatformEntry {
        let mut e = PlatformEntry::new("p", username, "https://h.example.com/api", "", "tk", pt);
        e.team_prefix = team_prefix.to_string();
        e
    }

    #[test]
    fn mirror_target_path_prefixed_for_codeup() {
        let codeup = entry_of(PlatformType::Codeup, "jetsung", "jetsung");
        assert_eq!(
            default_mirror_target_path(&codeup, "hello", "world"),
            "jetsung/hello/world"
        );
        // 前缀里的多余空白与斜杠不得拼出空段。
        let sloppy = entry_of(PlatformType::Codeup, "jetsung", " /jetsung/ ");
        assert_eq!(
            default_mirror_target_path(&sloppy, "hello", "world"),
            "jetsung/hello/world"
        );
        // 前缀留空 → 退回两段路径（源归属/仓库名），不出现前导斜杠。
        let blank = entry_of(PlatformType::Codeup, "jetsung", "  ");
        assert_eq!(
            default_mirror_target_path(&blank, "hello", "world"),
            "hello/world"
        );
    }

    #[test]
    fn mirror_target_path_uses_source_owner_elsewhere() {
        // 非 Codeup 平台：`<源仓库归属>/<仓库名>`，不吃团队前缀、也不再用目标平台用户名。
        for pt in [
            PlatformType::Gitea,
            PlatformType::Forgejo,
            PlatformType::GitLab,
            PlatformType::AtomGit,
        ] {
            let e = entry_of(pt, "mirrorsvc", "jetsung");
            assert_eq!(
                default_mirror_target_path(&e, "hello", "world"),
                "hello/world",
                "{pt:?} 应跟随源归属且不吃团队前缀"
            );
        }
    }

    #[test]
    fn mirror_target_path_falls_back_to_username_without_source_owner() {
        let e = entry_of(PlatformType::Gitea, "mirrorsvc", "");
        assert_eq!(
            default_mirror_target_path(&e, "  ", "world"),
            "mirrorsvc/world",
            "源归属缺失时退回目标平台用户名"
        );
    }

    #[test]
    fn mirror_target_path_follows_transferred_source_owner() {
        // 源仓库从 org1 转移到 org2 后：Codeup 三段路径跟随新归属，
        // 其余平台的两段路径同样跟随新归属。
        let codeup = entry_of(PlatformType::Codeup, "jetsung", "jetsung");
        assert_eq!(
            default_mirror_target_path(&codeup, "org2", "repo1"),
            "jetsung/org2/repo1"
        );
        let gitea = entry_of(PlatformType::Gitea, "jetsung", "");
        assert_eq!(
            default_mirror_target_path(&gitea, "org2", "repo1"),
            "org2/repo1"
        );
    }

    #[test]
    fn apply_org_map_replaces_first_segment_only() {
        use crate::models::OrgMapRule;
        let map = vec![
            OrgMapRule {
                from: "idev".to_string(),
                to: "idevsig".to_string(),
            },
            OrgMapRule {
                from: "old".to_string(),
                to: "new/sub".to_string(),
            },
        ];
        // 命中：首段替换。
        assert_eq!(apply_org_map("idev", &map), "idevsig");
        // 多段归属：仅首段替换，子群组段保持。
        assert_eq!(apply_org_map("idev/team/repo", &map), "idevsig/team/repo");
        // 未命中：原样（含空白规整）。
        assert_eq!(apply_org_map("other/repo", &map), "other/repo");
        // 目标为空的规则视为未配置。
        let blank_to = vec![OrgMapRule {
            from: "idev".to_string(),
            to: "  ".to_string(),
        }];
        assert_eq!(apply_org_map("idev", &blank_to), "idev");
        // 空映射：原样。
        assert_eq!(apply_org_map("idev", &[]), "idev");
    }

    #[test]
    fn mirror_target_path_applies_org_map() {
        // GitHub 平台配置 idev → idevsig：目标路径的组织段按映射替换。
        let mut github = entry_of(PlatformType::GitHub, "jetsung", "");
        github.org_map = vec![crate::models::OrgMapRule {
            from: "idev".to_string(),
            to: "idevsig".to_string(),
        }];
        assert_eq!(
            default_mirror_target_path(&github, "idev", "recur"),
            "idevsig/recur"
        );
        // Codeup 三段路径同样吃映射（团队前缀之外的组织段）。
        let mut codeup = entry_of(PlatformType::Codeup, "jetsung", "jetsung");
        codeup.org_map = github.org_map.clone();
        assert_eq!(
            default_mirror_target_path(&codeup, "idev", "recur"),
            "jetsung/idevsig/recur"
        );
        // 未命中映射的归属保持原样。
        assert_eq!(
            default_mirror_target_path(&github, "other", "recur"),
            "other/recur"
        );
    }

    #[test]
    fn mirror_belongs_to_accepts_source_owner_default() {
        let github = entry_of(PlatformType::GitHub, "jetsung", "");
        // 目标行初值跟随源归属：镜像路径与初值相同即命中（`.github` 这类仓库名也要命中）。
        assert!(mirror_belongs_to(
            &github,
            "h.example.com",
            "flowanvil/.github",
            "flowanvil",
            ".github"
        ));
        // 用户手工改成目标平台用户名下也命中（兼容旧行为）。
        assert!(mirror_belongs_to(
            &github,
            "h.example.com",
            "jetsung/.github",
            "flowanvil",
            ".github"
        ));
        // 主机不同、归属不同都不命中。
        assert!(!mirror_belongs_to(
            &github,
            "gitlab.example.com",
            "flowanvil/.github",
            "flowanvil",
            ".github"
        ));
        assert!(!mirror_belongs_to(
            &github,
            "h.example.com",
            "someone/.github",
            "flowanvil",
            ".github"
        ));
    }

    #[test]
    fn mirror_owned_by_platform_accepts_host_match_only() {
        let github = entry_of(PlatformType::GitHub, "jetsung", "");
        // 用户实例：framagit 的 zola-hive 已有镜像 github.com/idevsig/navhive，
        // 路径与期望目标（jetsung/zola-hive）完全不同——主机一致即认领并回填实际路径。
        assert!(mirror_owned_by_platform(&github, "h.example.com"));
        assert!(!mirror_owned_by_platform(&github, "gitlab.example.com"));
    }

    #[test]
    fn mirror_owned_by_platform_matches_every_platform_official_host() {
        // 各平台官方 base_url → git 主机映射（与前端 gitHost 相同样例对齐）：
        // 主机一致即认领，全部平台同一规则，不因平台类型或用户名而异。
        let cases: &[(PlatformType, &str, &str)] = &[
            (PlatformType::GitHub, "https://api.github.com", "github.com"),
            (
                PlatformType::AtomGit,
                "https://api.atomgit.com/api/v5",
                "atomgit.com",
            ),
            (PlatformType::Cnb, "https://api.cnb.cool", "cnb.cool"),
            (
                PlatformType::Codeup,
                "https://openapi-rdc.aliyuncs.com",
                "codeup.aliyun.com",
            ),
            (
                PlatformType::GitLab,
                "https://gitlab.com/api/v4",
                "gitlab.com",
            ),
            (
                PlatformType::Gitea,
                "https://git.example.com/api/v1",
                "git.example.com",
            ),
            (
                PlatformType::Forgejo,
                "https://forge.example.com/api/v1",
                "forge.example.com",
            ),
        ];
        for (pt, base_url, git_host) in cases {
            let entry = PlatformEntry::new("p", "jetsung", *base_url, "", "tk", *pt);
            assert!(
                mirror_owned_by_platform(&entry, git_host),
                "{pt:?} 应认领 git 主机 {git_host}"
            );
            assert!(
                !mirror_owned_by_platform(&entry, "other.example.com"),
                "{pt:?} 不应认领其他主机"
            );
        }
    }

    #[test]
    fn mirror_belongs_to_handles_codeup_three_segment_paths() {
        let codeup = entry_of(PlatformType::Codeup, "jetsung", "jetsung");
        // 三段路径首段为团队前缀、次段为源归属：与初值一致即命中。
        assert!(mirror_belongs_to(
            &codeup,
            "h.example.com",
            "jetsung/flowanvil/repo1",
            "flowanvil",
            "repo1"
        ));
        // 团队前缀不同但次段是平台用户名，仍按用户名命中。
        assert!(mirror_belongs_to(
            &codeup,
            "h.example.com",
            "other/jetsung/repo1",
            "flowanvil",
            "repo1"
        ));
    }

    #[test]
    fn mirror_source_path_prefers_url_path_and_falls_back_to_name() {
        let mut repo = dummy_repo("jetsung/UniDNS", None, false, None);
        repo.path = "unidns".into();
        assert_eq!(mirror_source_path(&repo), "unidns");
        repo.path.clear();
        assert_eq!(mirror_source_path(&repo), "UniDNS");
        repo.path = "  ".into();
        assert_eq!(mirror_source_path(&repo), "UniDNS");
    }

    #[test]
    fn split_repo_path_keeps_all_but_last_segment_as_owner() {
        assert_eq!(
            split_repo_path("jetsung/hello/world", "x"),
            ("jetsung/hello".to_string(), "world".to_string())
        );
        assert_eq!(
            split_repo_path("world", "x"),
            ("x".to_string(), "world".to_string())
        );
    }

    #[test]
    fn normalize_codeup_two_segments_adds_team_prefix() {
        let codeup = entry_of(PlatformType::Codeup, "jetsung", "jetsung");
        assert_eq!(
            normalize_codeup_target_path(&codeup, "jetsung/mirrord-test-1001", "jetsung"),
            "jetsung/jetsung/mirrord-test-1001"
        );
    }

    #[test]
    fn normalize_codeup_prefix_updated_to_abc_generates_abc_prefix() {
        let codeup_abc = entry_of(PlatformType::Codeup, "jetsung", "abc");
        // 两段路径补全为 abc 前缀
        assert_eq!(
            normalize_codeup_target_path(&codeup_abc, "jetsung/mirrord-test-1001", "jetsung"),
            "abc/jetsung/mirrord-test-1001"
        );
        // 原已有三段旧前缀 jetsung/jetsung/mirrord-test-1001，替换首段为 abc
        assert_eq!(
            normalize_codeup_target_path(
                &codeup_abc,
                "jetsung/jetsung/mirrord-test-1001",
                "jetsung"
            ),
            "abc/jetsung/mirrord-test-1001"
        );
        // 原已有 abc/jetsung/mirrord-test-1001 保持不变
        assert_eq!(
            normalize_codeup_target_path(&codeup_abc, "abc/jetsung/mirrord-test-1001", "jetsung"),
            "abc/jetsung/mirrord-test-1001"
        );
    }

    #[test]
    fn normalize_codeup_empty_prefix_falls_back() {
        let codeup_empty = entry_of(PlatformType::Codeup, "jetsung", "");
        // 团队前缀为空：三段路径剥离首段退回两段
        assert_eq!(
            normalize_codeup_target_path(&codeup_empty, "abc/jetsung/mirrord-test-1001", "jetsung"),
            "jetsung/mirrord-test-1001"
        );
        // 两段路径保持两段
        assert_eq!(
            normalize_codeup_target_path(&codeup_empty, "jetsung/mirrord-test-1001", "jetsung"),
            "jetsung/mirrord-test-1001"
        );
    }

    #[test]
    fn normalize_codeup_single_segment_and_subgroups() {
        let codeup_abc = entry_of(PlatformType::Codeup, "jetsung", "abc");
        // 单段仓库名补全
        assert_eq!(
            normalize_codeup_target_path(&codeup_abc, "mirrord-test-1001", "jetsung"),
            "abc/jetsung/mirrord-test-1001"
        );
        // 多级子群组：仅首段更替为前缀，中间层级保持
        assert_eq!(
            normalize_codeup_target_path(
                &codeup_abc,
                "old_prefix/subgroup1/subgroup2/repo",
                "jetsung"
            ),
            "abc/subgroup1/subgroup2/repo"
        );
    }

    #[test]
    fn normalize_codeup_non_codeup_platforms_unchanged() {
        let github = entry_of(PlatformType::GitHub, "jetsung", "team");
        assert_eq!(
            normalize_codeup_target_path(&github, "jetsung/mirrord-test-1001", "jetsung"),
            "jetsung/mirrord-test-1001"
        );
    }

    #[test]
    fn mirror_target_credentials_error_requires_username() {
        for username in ["", "   "] {
            let blank = PlatformEntry::new(
                "Asfd",
                username,
                "https://git.example.com/api",
                "",
                "tk",
                PlatformType::Gitea,
            );
            let reason = mirror_target_credentials_error(&blank).expect("空用户名应被拦截");
            assert!(reason.contains("Asfd"), "提示应点名平台：{reason}");
        }
        let ok = entry_of(PlatformType::Forgejo, "mirrorsvc", "");
        assert!(mirror_target_credentials_error(&ok).is_none());
    }

    fn dummy_repo(
        full_name: &str,
        desc: Option<&str>,
        private: bool,
        updated: Option<&str>,
    ) -> RepoSummary {
        RepoSummary {
            owner: full_name.split('/').next().unwrap_or("").to_string(),
            name: full_name.rsplit('/').next().unwrap_or("").to_string(),
            path: String::new(),
            full_name: full_name.to_string(),
            description: desc.map(|s| s.to_string()),
            website: None,
            private,
            web_url: None,
            push_mirrors: Vec::new(),
            updated_at: updated.map(|s| s.to_string()),
        }
    }

    #[test]
    fn repo_search_matches_path_desc_visibility_and_handles_case_and_empty() {
        let r1 = dummy_repo("jetsung/mirrord", Some("多平台镜像管理器"), false, None);
        let r2 = dummy_repo("acme/secret-vault", None, true, None);

        // 空查询全匹配
        assert!(repo_matches_search(&r1, ""));
        assert!(repo_matches_search(&r2, "   "));

        // 路径命中（大小写不敏感）
        assert!(repo_matches_search(&r1, "MiRrOrD"));
        assert!(repo_matches_search(&r1, "jetsung"));
        assert!(!repo_matches_search(&r2, "MiRrOrD"));

        // 描述命中（大小写不敏感）
        assert!(repo_matches_search(&r1, "镜像"));
        assert!(!repo_matches_search(&r2, "镜像"));

        // 可见性：中文（公开 / 私有 / 公 / 私）
        assert!(repo_matches_search(&r1, "公开"));
        assert!(repo_matches_search(&r1, "公"));
        assert!(!repo_matches_search(&r1, "私有"));
        assert!(repo_matches_search(&r2, "私有"));
        assert!(repo_matches_search(&r2, "私"));
        assert!(!repo_matches_search(&r2, "公开"));

        // 可见性：英文（public / private，大小写不敏感）
        assert!(repo_matches_search(&r1, "PUBLIC"));
        assert!(!repo_matches_search(&r1, "private"));
        assert!(repo_matches_search(&r2, "PRIVATE"));
        assert!(!repo_matches_search(&r2, "Public"));
    }

    #[test]
    fn repo_sort_handles_order_missing_values_and_state_toggle() {
        let r_alpha = dummy_repo(
            "team/alpha",
            Some("Alpha 描述"),
            false,
            Some("2026-01-01T00:00:00Z"),
        );
        let r_beta = dummy_repo(
            "team/Beta",
            Some("beta 描述"),
            true,
            Some("2026-02-01T00:00:00Z"),
        );
        let r_nodesc = dummy_repo("team/nodesc", None, false, Some("2026-03-01T00:00:00Z"));
        let r_blankdesc = dummy_repo("team/blankdesc", Some("   "), true, None);

        // 1. 路径升序与降序
        let mut list = [&r_beta, &r_alpha];
        sort_repo_refs(&mut list, RepoSortColumn::Path, true);
        assert_eq!(list[0].full_name, "team/alpha");
        assert_eq!(list[1].full_name, "team/Beta");

        sort_repo_refs(&mut list, RepoSortColumn::Path, false);
        assert_eq!(list[0].full_name, "team/Beta");
        assert_eq!(list[1].full_name, "team/alpha");

        // 2. 描述升降序与缺失值（None / 空白串在升序和降序下都排在末尾）
        let mut desc_list = [&r_nodesc, &r_beta, &r_blankdesc, &r_alpha];
        sort_repo_refs(&mut desc_list, RepoSortColumn::Description, true);
        assert_eq!(desc_list[0].full_name, "team/alpha"); // "Alpha 描述"
        assert_eq!(desc_list[1].full_name, "team/Beta"); // "beta 描述"
        // 后面两项为缺失值（r_nodesc 和 r_blankdesc）
        assert!(
            desc_list[2].full_name == "team/nodesc" || desc_list[2].full_name == "team/blankdesc"
        );
        assert!(
            desc_list[3].full_name == "team/nodesc" || desc_list[3].full_name == "team/blankdesc"
        );

        sort_repo_refs(&mut desc_list, RepoSortColumn::Description, false);
        assert_eq!(desc_list[0].full_name, "team/Beta"); // 降序下 beta 在前
        assert_eq!(desc_list[1].full_name, "team/alpha"); // alpha 在后
        // 缺失值依然排在末尾！
        assert!(
            desc_list[2].full_name == "team/nodesc" || desc_list[2].full_name == "team/blankdesc"
        );
        assert!(
            desc_list[3].full_name == "team/nodesc" || desc_list[3].full_name == "team/blankdesc"
        );

        // 3. 更新时间：缺失值在升序与降序下均排在末尾
        let mut time_list = [&r_blankdesc, &r_beta, &r_alpha];
        sort_repo_refs(&mut time_list, RepoSortColumn::Updated, true);
        assert_eq!(time_list[0].full_name, "team/alpha"); // 2026-01-01
        assert_eq!(time_list[1].full_name, "team/Beta"); // 2026-02-01
        assert_eq!(time_list[2].full_name, "team/blankdesc"); // None 排在末尾

        sort_repo_refs(&mut time_list, RepoSortColumn::Updated, false);
        assert_eq!(time_list[0].full_name, "team/Beta"); // 2026-02-01
        assert_eq!(time_list[1].full_name, "team/alpha"); // 2026-01-01
        assert_eq!(time_list[2].full_name, "team/blankdesc"); // None 依然排在末尾！

        // 4. 可见性：升序公开在前，降序私有在前
        let mut vis_list = [&r_beta, &r_alpha]; // beta: 私有(true), alpha: 公开(false)
        sort_repo_refs(&mut vis_list, RepoSortColumn::Visibility, true);
        assert_eq!(vis_list[0].full_name, "team/alpha");
        assert_eq!(vis_list[1].full_name, "team/Beta");

        sort_repo_refs(&mut vis_list, RepoSortColumn::Visibility, false);
        assert_eq!(vis_list[0].full_name, "team/Beta");
        assert_eq!(vis_list[1].full_name, "team/alpha");

        // 5. 状态转换 toggle_repo_sort：正序（升序）→ 倒序（降序）→ 默认（最后更新倒序）三态循环
        let s0 = None;
        let s1 = toggle_repo_sort(s0, RepoSortColumn::Path);
        assert_eq!(s1, Some((RepoSortColumn::Path, true)), "首次点击：正序");

        // 再次点击同列：倒序
        let s2 = toggle_repo_sort(s1, RepoSortColumn::Path);
        assert_eq!(s2, Some((RepoSortColumn::Path, false)), "二次点击：倒序");

        // 第三次点击同列：默认排序（最后更新倒序）
        let s3 = toggle_repo_sort(s2, RepoSortColumn::Path);
        assert_eq!(
            s3,
            Some((RepoSortColumn::Updated, false)),
            "三次点击：回到默认排序"
        );

        // 默认状态点击其他列：切到该列正序
        let s4 = toggle_repo_sort(s3, RepoSortColumn::Path);
        assert_eq!(s4, Some((RepoSortColumn::Path, true)), "重新点击：正序");

        // 从倒序点击另一列：切到新列正序
        let s5 = toggle_repo_sort(s2, RepoSortColumn::Description);
        assert_eq!(
            s5,
            Some((RepoSortColumn::Description, true)),
            "换列点击：新列正序"
        );

        // 最后更新列从默认倒序点击：正序 → 回到倒序
        let u1 = toggle_repo_sort(
            Some((RepoSortColumn::Updated, false)),
            RepoSortColumn::Updated,
        );
        assert_eq!(u1, Some((RepoSortColumn::Updated, true)), "正序");
        let u2 = toggle_repo_sort(u1, RepoSortColumn::Updated);
        assert_eq!(
            u2,
            Some((RepoSortColumn::Updated, false)),
            "再次点击：回到倒序"
        );
    }
}
