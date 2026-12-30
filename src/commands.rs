//! Web handlers 共用的命令层纯函数：平台 CRUD、配置读取与官方地址补全。
//!
//! 薄壳约定：参数校验与业务规则在此层以纯函数实现（可单测），命令本身只负责
//! 取锁 → 调纯函数 → 落盘 → 返回 `Result<T, String>`。令牌对外一律脱敏
//! （`PlatformView` 不含明文令牌），编辑时留空令牌表示沿用原值。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::models::{AppConfig, PlatformEntry, PlatformType, RepoSummary};

/// 共享应用状态：任务与命令共用（任务体内不持锁）。
#[allow(dead_code)]
pub type SharedState = Arc<Mutex<AppStateHolder>>;

/// 持有顶层配置与仓库缓存、运行中任务标志的容器。
pub struct AppStateHolder {
    pub config: AppConfig,
    /// 各平台的仓库列表缓存：键为平台 id。
    pub repos_cache: HashMap<String, Vec<RepoSummary>>,
    /// 当前选中的源平台 id（任务按它取 provider）。
    pub selected_platform_id: Option<String>,
    /// 远端删除进行中（与刷新互斥；任务成功/失败两个出口都复位）。
    pub repo_deleting: bool,
    /// 远端迁移进行中（与删除互斥；任务所有出口复位）。
    pub repo_transferring: bool,
    /// 镜像增删执行中（防止并发第二条请求）。
    pub mirror_applying: bool,
}

/// 平台视图（对外 DTO）：不含明文令牌，令牌仅以脱敏形式展示。
#[derive(Debug, Clone, Serialize)]
pub struct PlatformView {
    pub id: String,
    pub name: String,
    pub username: String,
    pub base_url: String,
    pub web_url: String,
    pub team_prefix: String,
    /// 组织名映射规则（该平台的源组织 → 目标组织）。
    pub org_map: Vec<crate::models::OrgMapRule>,
    pub masked_token: String,
    pub has_web_token: bool,
    pub platform_type: PlatformType,
}

impl From<&PlatformEntry> for PlatformView {
    fn from(p: &PlatformEntry) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            username: p.username.clone(),
            base_url: p.base_url.clone(),
            web_url: p.web_url.clone(),
            team_prefix: p.team_prefix.clone(),
            org_map: p.org_map.clone(),
            masked_token: p.masked_token(),
            has_web_token: !p.web_token.trim().is_empty(),
            platform_type: p.platform_type,
        }
    }
}

/// 平台保存草稿（前端提交）：编辑模式 `id` 非空；令牌留空表示沿用原值（仅编辑时）。
#[derive(Debug, Clone, Deserialize)]
pub struct PlatformDraft {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub platform_type: PlatformType,
    pub base_url: String,
    #[serde(default)]
    pub web_url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub team_prefix: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub web_token: String,
    /// 组织名映射规则（该平台的源组织 → 目标组织；整体覆盖保存）。
    #[serde(default)]
    pub org_map: Vec<crate::models::OrgMapRule>,
}

/// 配置快照（对外 DTO）：平台经脱敏视图返回。
#[derive(Debug, Clone, Serialize)]
pub struct ConfigView {
    pub platforms: Vec<PlatformView>,
}

impl From<&AppConfig> for ConfigView {
    fn from(cfg: &AppConfig) -> Self {
        Self {
            platforms: cfg.platforms.iter().map(PlatformView::from).collect(),
        }
    }
}

/// 平台地址预设（`/api/official-urls` 响应；`fixed` 时表单只读）。
#[derive(Debug, Clone, Copy, Serialize)]
#[allow(dead_code)]
pub struct OfficialUrls {
    pub api: &'static str,
    pub web: &'static str,
    pub fixed: bool,
}

/// 平台草稿 → 实体（纯函数，可单测）：
/// - 名称非空；新增时令牌非空、API 基址非空，编辑时令牌/网页令牌留空表示沿用原值；
/// - 编辑时**平台类型 / 访问地址 / API 基址不可变更**（保留既有值，忽略草稿中的这三项）；
/// - Codeup 显示「团队前缀」，其余平台清空该字段。
pub fn build_platform(
    existing: Option<&PlatformEntry>,
    draft: &PlatformDraft,
) -> Result<PlatformEntry, String> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Err("平台名称不能为空".to_string());
    }
    let mut entry = match existing {
        Some(e) => {
            let mut e = e.clone();
            e.name = name.to_string();
            e.username = draft.username.trim().to_string();
            // 平台类型、访问地址、API 基址不随编辑变更（保留既有值）。
            e.team_prefix = draft.team_prefix.trim().to_string();
            // 组织映射：编辑表单整体覆盖（表单始终提交完整列表）。
            e.org_map = draft.org_map.clone();
            // 令牌留空 = 沿用原值（编辑表单可能只改名称等字段）。
            if !draft.token.trim().is_empty() {
                e.token = draft.token.trim().to_string();
            }
            if !draft.web_token.trim().is_empty() || e.web_token.trim().is_empty() {
                e.web_token = draft.web_token.trim().to_string();
            }
            e
        }
        None => {
            let base_url = draft.base_url.trim().to_string();
            if base_url.is_empty() {
                return Err("API 基址不能为空".to_string());
            }
            if draft.token.trim().is_empty() {
                return Err("令牌不能为空".to_string());
            }
            let mut e = PlatformEntry::new(
                name,
                draft.username.trim(),
                base_url,
                draft.web_url.trim(),
                draft.token.trim(),
                draft.platform_type,
            );
            e.team_prefix = draft.team_prefix.trim().to_string();
            e.web_token = draft.web_token.trim().to_string();
            e.org_map = draft.org_map.clone();
            e
        }
    };
    if entry.platform_type != PlatformType::Codeup {
        entry.team_prefix.clear();
    }
    Ok(entry)
}

/// 读取配置（平台令牌脱敏）。
/// 保存平台（新增或编辑）。名称全局唯一；编辑时名称变更同步重命名缓存文件。
/// 成功返回脱敏视图（前端据此关闭窗体）。
/// 删除平台：清理关联映射并删除对应缓存文件。
/// 平台类型的官方地址（前端表单自动补全）。
/// 全局设置视图（对外 DTO）。
#[derive(Debug, Clone, Serialize)]
#[allow(dead_code)]
pub struct GlobalSettingsView {
    /// 单次 HTTP 请求超时秒数。
    pub request_timeout_secs: u64,
}

/// 平台列表重排（纯函数，可单测）：按 `ordered_ids` 的顺序重排 `platforms`。
/// id 集合必须与现有平台完全一致（不多、不少、不重复），否则报错且不改动。
pub fn reorder_platforms_in_place(
    platforms: &mut [PlatformEntry],
    ordered_ids: &[String],
) -> Result<(), String> {
    let mut ids: Vec<&str> = platforms.iter().map(|p| p.id.as_str()).collect();
    ids.sort_unstable();
    let mut ordered: Vec<&str> = ordered_ids.iter().map(String::as_str).collect();
    ordered.sort_unstable();
    if ids != ordered {
        return Err("平台顺序数据不一致，请刷新后重试".to_string());
    }
    platforms.sort_by_key(|p| {
        ordered_ids
            .iter()
            .position(|id| id == &p.id)
            .unwrap_or(usize::MAX)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PlatformType;

    fn draft(pt: PlatformType) -> PlatformDraft {
        PlatformDraft {
            id: None,
            name: "Main".into(),
            platform_type: pt,
            base_url: "https://api.example.com".into(),
            web_url: "https://example.com".into(),
            username: "alice".into(),
            team_prefix: String::new(),
            token: "tk".into(),
            web_token: String::new(),
            org_map: Vec::new(),
        }
    }

    #[test]
    fn build_platform_rejects_blank_name_and_token_on_add() {
        let mut d = draft(PlatformType::Gitea);
        d.name = "  ".into();
        assert!(build_platform(None, &d).is_err());
        let mut d = draft(PlatformType::Gitea);
        d.token = "".into();
        let err = build_platform(None, &d).expect_err("新增令牌必填");
        assert!(err.contains("令牌"));
    }

    #[test]
    fn build_platform_roundtrips_org_map() {
        use crate::models::OrgMapRule;
        // 新增：草稿携带的映射直接持久化。
        let mut d = draft(PlatformType::GitHub);
        d.org_map = vec![OrgMapRule {
            from: "idev".to_string(),
            to: "idevsig".to_string(),
        }];
        let added = build_platform(None, &d).expect("新增应成功");
        assert_eq!(added.org_map.len(), 1);
        assert_eq!(added.org_map[0].to, "idevsig");
        // 编辑：整体覆盖；草稿缺省（空列表）也按空映射覆盖（表单始终提交完整列表）。
        let existing = PlatformEntry::new("g", "u", "https://h/api", "", "tk", PlatformType::Gitea);
        let mut d2 = draft(PlatformType::Gitea);
        d2.org_map = vec![OrgMapRule {
            from: "a".to_string(),
            to: "b".to_string(),
        }];
        let updated = build_platform(Some(&existing), &d2).expect("编辑应成功");
        assert_eq!(updated.org_map, d2.org_map);
        let d3 = draft(PlatformType::Gitea);
        let cleared = build_platform(Some(&updated), &d3).expect("编辑应成功");
        assert!(cleared.org_map.is_empty());
    }

    #[test]
    fn build_platform_edit_keeps_type_and_urls() {
        let existing = PlatformEntry::new(
            "gh",
            "alice",
            "https://api.github.com",
            "https://github.com",
            "tk",
            PlatformType::GitHub,
        );
        let mut d = draft(PlatformType::GitLab);
        d.id = Some(existing.id.clone());
        d.name = "renamed".into();
        d.platform_type = PlatformType::GitLab;
        d.base_url = "https://evil.example/api/v4".into();
        d.web_url = "https://evil.example".into();
        let updated = build_platform(Some(&existing), &d).expect("编辑应成功");
        assert_eq!(updated.name, "renamed");
        assert_eq!(updated.platform_type, PlatformType::GitHub, "类型不可编辑");
        assert_eq!(
            updated.base_url, "https://api.github.com",
            "API 基址不可编辑"
        );
        assert_eq!(updated.web_url, "https://github.com", "访问地址不可编辑");
    }

    #[test]
    fn build_platform_edit_keeps_existing_token_when_blank() {
        let existing = build_platform(None, &draft(PlatformType::Gitea)).unwrap();
        let mut d = draft(PlatformType::Gitea);
        d.id = Some(existing.id.clone());
        d.token = "".into();
        d.name = "Renamed".into();
        let updated = build_platform(Some(&existing), &d).unwrap();
        assert_eq!(updated.token, existing.token, "留空令牌应沿用原值");
        assert_eq!(updated.name, "Renamed");
    }

    #[test]
    fn build_platform_clears_team_prefix_for_non_codeup() {
        let mut d = draft(PlatformType::Gitea);
        d.team_prefix = "abc".into();
        let e = build_platform(None, &d).unwrap();
        assert_eq!(e.team_prefix, "", "非 Codeup 不保留团队前缀");
        let mut d = draft(PlatformType::Codeup);
        d.team_prefix = " abc ".into();
        let e = build_platform(None, &d).unwrap();
        assert_eq!(e.team_prefix, "abc");
    }

    #[test]
    fn platform_view_never_contains_raw_token() {
        let e = build_platform(None, &draft(PlatformType::AtomGit)).unwrap();
        let view = PlatformView::from(&e);
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains(&e.token), "视图不得携带明文令牌");
        assert_eq!(view.masked_token, PlatformView::from(&e).masked_token);
    }

    #[test]
    fn global_settings_timeout_validation() {
        // set_global_settings 的范围校验复用 models 的纯函数（命令层薄壳）。
        assert!(crate::models::request_timeout_secs_error(30).is_none());
        assert!(crate::models::request_timeout_secs_error(0).is_some());
        assert!(crate::models::request_timeout_secs_error(601).is_some());
    }

    #[test]
    fn reorder_platforms_sorts_by_given_ids() {
        let a = PlatformEntry::new("A", "u", "https://x", "", "t", PlatformType::Gitea);
        let b = PlatformEntry::new("B", "u", "https://x", "", "t", PlatformType::Gitea);
        let c = PlatformEntry::new("C", "u", "https://x", "", "t", PlatformType::Gitea);
        let mut platforms = vec![a.clone(), b.clone(), c.clone()];
        reorder_platforms_in_place(&mut platforms, &[c.id.clone(), a.id.clone(), b.id.clone()])
            .expect("重排应成功");
        assert_eq!(
            platforms
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec!["C", "A", "B"]
        );
    }

    #[test]
    fn reorder_platforms_rejects_mismatched_ids_without_change() {
        let a = PlatformEntry::new("A", "u", "https://x", "", "t", PlatformType::Gitea);
        let b = PlatformEntry::new("B", "u", "https://x", "", "t", PlatformType::Gitea);
        let mut platforms = vec![a.clone(), b.clone()];
        // 缺一个 id：集合不一致应报错且列表保持原顺序。
        let err = reorder_platforms_in_place(&mut platforms, std::slice::from_ref(&b.id))
            .expect_err("id 不一致应报错");
        assert!(err.contains("不一致"));
        assert_eq!(platforms[0].name, "A");
        // 未知 id 同样拒绝。
        let mut platforms = vec![a.clone(), b.clone()];
        assert!(reorder_platforms_in_place(&mut platforms, &[a.id.clone(), "zzz".into()]).is_err());
        assert_eq!(platforms[1].name, "B");
    }
}
