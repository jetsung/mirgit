//! Tauri commands：平台 CRUD、代理 CRUD、配置读取与官方地址补全。
//!
//! 薄壳约定：参数校验与业务规则在此层以纯函数实现（可单测），命令本身只负责
//! 取锁 → 调纯函数 → 落盘 → 返回 `Result<T, String>`。令牌对外一律脱敏
//! （`PlatformView` 不含明文令牌），编辑时留空令牌表示沿用原值。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::cache;
use crate::config;
use crate::logic;
use crate::models::{AppConfig, PlatformEntry, PlatformType, ProxyEntry, RepoSummary};

/// 共享应用状态：任务与命令共用（任务体内不持锁）。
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
    pub proxy_id: Option<String>,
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
            proxy_id: p.proxy_id.clone(),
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
pub struct PlatformDraft {    #[serde(default)]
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
    #[serde(default)]
    pub proxy_id: Option<String>,
    /// 组织名映射规则（该平台的源组织 → 目标组织；整体覆盖保存）。
    #[serde(default)]
    pub org_map: Vec<crate::models::OrgMapRule>,
}

/// 配置快照（对外 DTO）：平台经脱敏视图返回。
#[derive(Debug, Clone, Serialize)]
pub struct ConfigView {
    pub platforms: Vec<PlatformView>,
    pub proxies: Vec<ProxyEntry>,
}

impl From<&AppConfig> for ConfigView {
    fn from(cfg: &AppConfig) -> Self {
        Self {
            platforms: cfg.platforms.iter().map(PlatformView::from).collect(),
            proxies: cfg.proxies.clone(),
        }
    }
}

/// 官方地址（自动补全）。
#[derive(Debug, Clone, Serialize)]
pub struct OfficialUrls {
    pub api: Option<&'static str>,
    pub web: Option<&'static str>,
}

/// 代理 URL 校验：必须携带 http/https/socks5 协议前缀。
pub fn proxy_url_error(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let ok = ["http://", "https://", "socks5://"]
        .iter()
        .any(|p| trimmed.to_lowercase().starts_with(p));
    if ok {
        None
    } else {
        Some("代理地址必须以 http://、https:// 或 socks5:// 开头".to_string())
    }
}

/// 平台草稿 → 实体（纯函数，可单测）：
/// - 名称非空；新增时令牌非空，编辑时令牌/网页令牌留空表示沿用原值；
/// - Codeup 显示「团队前缀」，其余平台清空该字段。
pub fn build_platform(
    existing: Option<&PlatformEntry>,
    draft: &PlatformDraft,
) -> Result<PlatformEntry, String> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Err("平台名称不能为空".to_string());
    }
    let base_url = draft.base_url.trim().to_string();
    if base_url.is_empty() {
        return Err("API 基址不能为空".to_string());
    }
    let is_add = existing.is_none();
    if is_add && draft.token.trim().is_empty() {
        return Err("令牌不能为空".to_string());
    }
    let mut entry = match existing {
        Some(e) => {
            let mut e = e.clone();
            e.name = name.to_string();
            e.username = draft.username.trim().to_string();
            e.base_url = base_url;
            e.web_url = draft.web_url.trim().to_string();
            e.team_prefix = draft.team_prefix.trim().to_string();
            e.proxy_id = draft.proxy_id.clone();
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
            let mut e = PlatformEntry::new(
                name,
                draft.username.trim(),
                base_url,
                draft.web_url.trim(),
                draft.token.trim(),
                draft.platform_type,
            );
            e.team_prefix = draft.team_prefix.trim().to_string();
            e.proxy_id = draft.proxy_id.clone();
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
#[tauri::command]
pub fn get_config(state: State<'_, SharedState>) -> Result<ConfigView, String> {
    let holder = state.lock().map_err(|e| e.to_string())?;
    Ok(ConfigView::from(&holder.config))
}

/// 保存平台（新增或编辑）。名称全局唯一；编辑时名称变更同步重命名缓存文件。
/// 成功返回脱敏视图（前端据此关闭窗体）。
#[tauri::command]
pub fn save_platform(
    state: State<'_, SharedState>,
    draft: PlatformDraft,
) -> Result<PlatformView, String> {
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    let existing = draft
        .id
        .as_deref()
        .and_then(|id| holder.config.platforms.iter().find(|p| p.id == id).cloned());
    if holder
        .config
        .is_name_taken(draft.name.trim(), draft.id.as_deref())
    {
        return Err(format!("平台名称「{}」已存在", draft.name.trim()));
    }
    let entry = build_platform(existing.as_ref(), &draft)?;
    if existing.is_some() {
        if existing.as_ref().map(|old| old.name.clone()) != Some(entry.name.clone()) {
            let old_name = existing.as_ref().unwrap().name.clone();
            cache::rename_platform_cache(&old_name, &entry.name);
        }
        // 编辑：原地替换，保留平台在列表中的原排序位置
        // （先 retain 再 push 会把编辑后的平台挪到列表末尾）。
        if let Some(slot) = holder
            .config
            .platforms
            .iter_mut()
            .find(|p| p.id == entry.id)
        {
            *slot = entry.clone();
        } else {
            holder.config.platforms.push(entry.clone());
        }
    } else {
        holder.config.platforms.push(entry.clone());
    }
    config::save_config(&holder.config).map_err(|e| format!("保存配置失败：{e:#}"))?;
    Ok(PlatformView::from(&entry))
}

/// 删除平台：清理关联映射并删除对应缓存文件。
#[tauri::command]
pub fn delete_platform(state: State<'_, SharedState>, platform_id: String) -> Result<(), String> {
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    let name = holder
        .config
        .platforms
        .iter()
        .find(|p| p.id == platform_id)
        .map(|p| p.name.clone());
    if !holder.config.remove_platform(&platform_id) {
        return Err("平台不存在或已删除".to_string());
    }
    if let Some(name) = name {
        cache::delete_platform_cache(&name);
    }
    config::save_config(&holder.config).map_err(|e| format!("保存配置失败：{e:#}"))?;
    Ok(())
}

/// 新增代理：校验协议前缀与名称非空，落盘后返回完整代理列表。
#[tauri::command]
pub fn add_proxy(
    state: State<'_, SharedState>,
    name: String,
    url: String,
) -> Result<Vec<ProxyEntry>, String> {
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    if name.trim().is_empty() {
        return Err("代理名称不能为空".to_string());
    }
    if let Some(err) = proxy_url_error(&url) {
        return Err(err);
    }
    holder.config.proxies.push(ProxyEntry {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.trim().to_string(),
        url: url.trim().to_string(),
    });
    config::save_config(&holder.config).map_err(|e| format!("保存配置失败：{e:#}"))?;
    Ok(holder.config.proxies.clone())
}

/// 删除代理：自动解除所有平台与该代理的绑定。
#[tauri::command]
pub fn delete_proxy(
    state: State<'_, SharedState>,
    proxy_id: String,
) -> Result<Vec<ProxyEntry>, String> {
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    holder.config.proxies.retain(|p| p.id != proxy_id);
    for platform in &mut holder.config.platforms {
        if platform.proxy_id.as_deref() == Some(proxy_id.as_str()) {
            platform.proxy_id = None;
        }
    }
    config::save_config(&holder.config).map_err(|e| format!("保存配置失败：{e:#}"))?;
    Ok(holder.config.proxies.clone())
}

/// 平台类型的官方地址（前端表单自动补全）。
#[tauri::command]
pub fn official_urls(platform_type: PlatformType) -> OfficialUrls {
    OfficialUrls {
        api: logic::official_api_base(platform_type),
        web: logic::official_web_url(platform_type),
    }
}

/// 全局设置视图（对外 DTO）。
#[derive(Debug, Clone, Serialize)]
pub struct GlobalSettingsView {
    /// 单次 HTTP 请求超时秒数。
    pub request_timeout_secs: u64,
}

/// 读取全局设置。
#[tauri::command]
pub fn get_global_settings(state: State<'_, SharedState>) -> Result<GlobalSettingsView, String> {
    let holder = state.lock().map_err(|e| e.to_string())?;
    Ok(GlobalSettingsView {
        request_timeout_secs: holder.config.request_timeout_secs,
    })
}

/// 保存全局设置：校验超时范围、写配置、更新全局请求超时并落盘。
#[tauri::command]
pub fn set_global_settings(
    state: State<'_, SharedState>,
    request_timeout_secs: u64,
) -> Result<GlobalSettingsView, String> {
    if let Some(err) = crate::models::request_timeout_secs_error(request_timeout_secs) {
        return Err(err);
    }
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    holder.config.request_timeout_secs = request_timeout_secs;
    config::save_config(&holder.config).map_err(|e| format!("保存配置失败：{e:#}"))?;
    // 立即生效：之后构建的所有 provider 客户端都使用新超时。
    crate::providers::set_request_timeout_secs(request_timeout_secs);
    tracing::info!(request_timeout_secs, "全局请求超时已更新");
    Ok(GlobalSettingsView {
        request_timeout_secs,
    })
}

// ----- 异步任务触发命令（薄壳：取状态 → 派发 tokio 任务，结果经事件回推） -----

/// 选中平台：切换缓存视图，不自动拉取。
#[tauri::command]
pub fn select_platform(state: State<'_, SharedState>, platform_id: String) -> Result<(), String> {
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    if !holder.config.platforms.iter().any(|p| p.id == platform_id) {
        return Err("平台不存在".to_string());
    }
    holder.selected_platform_id = Some(platform_id);
    Ok(())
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

/// 平台列表拖拽排序：按前端给定的 id 顺序重排并落盘。
#[tauri::command]
pub fn reorder_platforms(
    state: State<'_, SharedState>,
    ordered_ids: Vec<String>,
) -> Result<(), String> {
    let mut holder = state.lock().map_err(|e| e.to_string())?;
    reorder_platforms_in_place(&mut holder.config.platforms, &ordered_ids)?;
    config::save_config(&holder.config).map_err(|e| format!("保存配置失败：{e:#}"))?;
    Ok(())
}

/// 当前选中的源平台 id（前端重载页面后恢复与后端一致的选中状态）。
#[tauri::command]
pub fn get_selected_platform(state: State<'_, SharedState>) -> Result<Option<String>, String> {
    let holder = state.lock().map_err(|e| e.to_string())?;
    Ok(holder.selected_platform_id.clone())
}

/// 仓库列表：当前选中平台的仓库缓存视图。
#[tauri::command]
pub fn get_repos(state: State<'_, SharedState>) -> Result<Vec<RepoSummary>, String> {
    let holder = state.lock().map_err(|e| e.to_string())?;
    let pid = holder.selected_platform_id.clone().unwrap_or_default();
    Ok(holder.repos_cache.get(&pid).cloned().unwrap_or_default())
}

/// 刷新仓库列表（派发异步任务，结果经 `repos-loaded` 事件回推）。
#[tauri::command]
pub fn refresh_repos(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    platform_id: String,
) -> Result<(), String> {
    crate::tasks::spawn_refresh_repos(app, state.inner().clone(), platform_id);
    Ok(())
}

/// 拉取单仓库详情（结果经 `repo-details-loaded` 事件回推）。
#[tauri::command]
pub fn fetch_repo_details(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    owner: String,
    name: String,
) -> Result<(), String> {
    crate::tasks::spawn_fetch_details(app, state.inner().clone(), owner, name);
    Ok(())
}

/// 仓库信息「保存」：推送元数据并同步列表（结果经 `repo-updated` / `operation-result` 回推）。
#[tauri::command]
pub fn update_repo(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    owner: String,
    name: String,
    update: crate::models::RepoMetadataUpdate,
) -> Result<(), String> {
    crate::tasks::spawn_update_repo(app, state.inner().clone(), owner, name, update);
    Ok(())
}

/// 删除远端仓库（删除/刷新互斥；结果经 `repo-deleted` / `operation-result` 回推）。
#[tauri::command]
pub fn delete_repo(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    owner: String,
    name: String,
) -> Result<(), String> {
    {
        let mut holder = state.lock().map_err(|e| e.to_string())?;
        if holder.repo_deleting {
            return Err("仓库删除进行中".to_string());
        }
        holder.repo_deleting = true;
    }
    crate::tasks::spawn_delete_repo(app, state.inner().clone(), owner, name);
    Ok(())
}

/// 删除互斥状态查询（顶栏「刷新」与右键「删除」的禁用依据）。
#[tauri::command]
pub fn repo_deleting(state: State<'_, SharedState>) -> Result<bool, String> {
    let holder = state.lock().map_err(|e| e.to_string())?;
    Ok(holder.repo_deleting)
}

/// 拉取推送镜像列表（结果经 `mirrors-loaded` 回推）。
#[tauri::command]
pub fn list_mirrors(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    owner: String,
    repo_path: String,
) -> Result<(), String> {
    crate::tasks::spawn_list_mirrors(
        app,
        state.inner().clone(),
        owner,
        repo_path,
        crate::events::MirrorRefreshSource::List,
    );
    Ok(())
}

/// 添加推送镜像（行内即时执行；结果经 `mirrors-loaded` + `operation-result` 回推）。
#[tauri::command]
pub fn add_mirror(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    target_platform_id: String,
    path: String,
    source_owner: String,
    source_repo: String,
) -> Result<(), String> {
    crate::tasks::spawn_add_mirror(
        app,
        state.inner().clone(),
        target_platform_id,
        path,
        source_owner,
        source_repo,
    );
    Ok(())
}

/// 移除推送镜像（行内即时执行；结果经 `mirrors-loaded` + `operation-result` 回推）。
#[tauri::command]
pub fn remove_mirror(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    mirror_ref: String,
    source_owner: String,
    source_repo: String,
) -> Result<(), String> {
    crate::tasks::spawn_remove_mirror(
        app,
        state.inner().clone(),
        mirror_ref,
        source_owner,
        source_repo,
    );
    Ok(())
}

/// 镜像执行中状态查询（前端弹窗锁定的依据之一）。
#[tauri::command]
pub fn mirror_applying(state: State<'_, SharedState>) -> Result<bool, String> {
    let holder = state.lock().map_err(|e| e.to_string())?;
    Ok(holder.mirror_applying)
}

/// 检测目标仓库是否存在（结果经 `target-repo-checked` 回推）。
#[tauri::command]
pub fn check_target_repo(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    target_platform_id: String,
    path: String,
    description: String,
) -> Result<(), String> {
    crate::tasks::spawn_check_target_repo(
        app,
        state.inner().clone(),
        target_platform_id,
        path,
        description,
    );
    Ok(())
}

/// 在目标平台创建仓库（结果经 `operation-result` 回推）。
#[tauri::command]
pub fn create_target_repo(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    target_platform_id: String,
    path: String,
    private: bool,
    description: String,
) -> Result<(), String> {
    crate::tasks::spawn_create_target_repo(
        app,
        state.inner().clone(),
        target_platform_id,
        path,
        private,
        description,
    );
    Ok(())
}

// ----- 外部跳转（全项目唯一允许的子进程调用） -----

/// 按平台返回「系统浏览器」命令（纯函数，供单测覆盖 URL 透传）。
pub fn browser_command(url: &str) -> (String, Vec<String>) {
    #[cfg(target_os = "linux")]
    return ("xdg-open".to_string(), vec![url.to_string()]);
    #[cfg(target_os = "macos")]
    return ("open".to_string(), vec![url.to_string()]);
    #[cfg(target_os = "windows")]
    return (
        "cmd".to_string(),
        vec!["/C".to_string(), "start".to_string(), String::new(), url.to_string()],
    );
}

/// 调用系统浏览器打开 URL（失败时返回错误供 UI 提示）。
/// 这是全项目唯一允许的子进程调用：前端一律经 `invoke("open_in_browser", …)` 走此处。
#[tauri::command]
pub fn open_in_browser(url: String) -> Result<(), String> {
    if url.trim().is_empty() {
        return Err("无法打开浏览器：URL 为空".to_string());
    }
    let (program, args) = browser_command(&url);
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| anyhow::anyhow!("无法调用浏览器打开 {url}：{e}").to_string())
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
            proxy_id: None,
        }
    }

    #[test]
    fn proxy_url_requires_known_scheme() {
        assert!(proxy_url_error("socks5://127.0.0.1:1080").is_none());
        assert!(proxy_url_error("HTTPS://proxy.local").is_none());
        let err = proxy_url_error("ftp://x").expect("未知协议应被拦截");
        assert!(err.contains("http"));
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
    fn browser_command_passes_url_through() {
        let (program, args) = browser_command("https://example.com/a/b?x=1");
        assert!(!program.is_empty());
        assert!(
            args.iter().any(|a| a == "https://example.com/a/b?x=1"),
            "URL 必须原样透传给浏览器命令：{args:?}"
        );
    }

    #[test]
    fn open_in_browser_rejects_blank_url_without_spawning() {
        let err = open_in_browser("   ".to_string()).expect_err("空 URL 应被拦截");
        assert!(err.contains("URL 为空"), "失败文案应说明原因：{err}");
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
            platforms.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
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
