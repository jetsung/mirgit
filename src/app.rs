//! egui 桌面应用：三栏布局、共享状态与 tokio↔UI 异步桥。

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use eframe::egui;
use tokio::runtime::Runtime;

use crate::config;
use crate::models::{
    AppConfig, PlatformEntry, PlatformType, ProxyEntry, RepoDetails, RepoMetadataUpdate,
    RepoSummary, RepoSyncConfig,
};
use crate::providers::{self, mask_token};
use crate::tray::{self, TrayAction, TrayState};
use crate::window_control;

/// 纯函数：决定点击窗口关闭按钮时是否应隐藏到托盘而非退出。
/// 只有当托盘可用且并非由托盘发起退出请求时，才拦截关闭并隐藏。
pub fn should_hide_on_close(has_tray: bool, quit_requested: bool) -> bool {
    has_tray && !quit_requested
}

/// 锁定共享状态； poisoned 锁也照常取回内容，避免 UI 崩溃。
fn lock_state(state: &Mutex<AppState>) -> MutexGuard<'_, AppState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 平台普遍按 RPM 限流：命中后自动退避重试（两分钟内），并把等待提示经 `tx` 发回 UI。
/// 用法：`rate_limited!(&tx, || provider.fetch_repos()).await`（须在 tokio 任务内）。
macro_rules! rate_limited {
    ($tx:expr, $op:expr) => {
        providers::retry_on_rate_limit($op, |wait| {
            let _ = $tx.send(AppEvent::Progress(format!(
                "命中平台速率限制，{} 秒后重试…",
                wait.as_secs()
            )));
        })
    };
}

/// toast 的停留时长：错误与普通提示共用同一个数，错误不再单独延长
/// （拦截层会冻结底层交互，停留多久就冻结多久）。
const TOAST_LIFETIME: std::time::Duration = std::time::Duration::from_secs(4);

/// 破坏性动作（镜像「移除」）的前景色：复用既有错误提示色，避免再造一种红。
/// egui 0.37 的 `Visuals` 已无 `error_color` 字段，危险色只能显式给定。
const MIRROR_REMOVE_FG: egui::Color32 = egui::Color32::from_rgb(200, 60, 20);

/// 配置落盘：JSON + craft-atomic 原子写（config.json，私有权限），并废弃历史 config.toml。
impl MyApp {
    fn persist_config(&mut self, cfg: AppConfig) -> anyhow::Result<()> {
        config::save_config(&cfg)
    }
}

impl MyApp {
    /// 显示浮动 toast（is_error=true 为红色错误样式，停留 `TOAST_LIFETIME` 后自动消失）。
    fn show_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some(ToastState {
            msg: msg.into(),
            is_error,
            sticky: false,
            created: std::time::Instant::now(),
        });
    }

    /// 显示持续型 toast（"执行中"反馈；直到下一次 show_toast 替换或清除）。
    fn show_toast_sticky(&mut self, msg: impl Into<String>) {
        self.toast = Some(ToastState {
            msg: msg.into(),
            is_error: false,
            sticky: true,
            created: std::time::Instant::now(),
        });
    }
}

/// 平台类型的官方 API 基址（添加平台时用于自动补全）；暂无固定官方基址的类型返回 `None`。
fn official_api_base(platform_type: PlatformType) -> Option<&'static str> {
    match platform_type {
        PlatformType::GitHub => Some("https://api.github.com"),
        PlatformType::AtomGit => Some("https://api.atomgit.com/api/v5"),
        PlatformType::Cnb => Some("https://api.cnb.cool"),
        PlatformType::Codeup => Some("https://openapi-rdc.aliyuncs.com"),
        PlatformType::Gitea | PlatformType::Forgejo | PlatformType::GitLab => None,
    }
}

/// 判断给定基址是否为某个平台类型的官方基址（决定切换类型时是否可安全覆盖）。
fn is_known_official_base(base_url: &str) -> bool {
    let trimmed = base_url.trim().trim_end_matches('/');
    PlatformType::ALL
        .iter()
        .any(|t| official_api_base(*t) == Some(trimmed))
}

/// 判断可选 URL 是否可用（非空白）。
fn url_is_some(url: &Option<String>) -> bool {
    url.as_deref()
        .map(|u| !u.trim().is_empty())
        .unwrap_or(false)
}

/// 目标路径拆分：末段为仓库名，前面为归属（无归属段时用目标平台用户名）。
fn split_repo_path(path: &str, fallback_owner: &str) -> (String, String) {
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

/// 镜像场景的源仓库标识：优先 URL 路径段（AtomGit 的 `name` 与 `path` 可不同，
/// 例如 `UniDNS` 与 `unidns`），缺失时回退显示名。
fn mirror_source_path(repo: &RepoSummary) -> String {
    let path = repo.path.trim();
    if path.is_empty() {
        repo.name.clone()
    } else {
        path.to_string()
    }
}

/// 镜像目标仓库路径初值：Codeup 的仓库真实路径首段是团队（组织）名，
/// 只拼两段会得到平台上不存在的地址，故用配置里的团队前缀补全为三段；
/// 其余平台沿用「用户名/仓库名」。前缀留空时退回两段，不拼出多余的斜杠。
fn default_mirror_target_path(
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
    let prefix = target.team_prefix.trim().trim_matches('/');
    if target.platform_type == PlatformType::Codeup && !prefix.is_empty() {
        return format!("{prefix}/{owner}/{repo_name}");
    }
    format!("{owner}/{repo_name}")
}

/// 镜像目标凭据可用性判定：用户名为空时拼出的克隆地址不含登录名，平台侧推送必然鉴权失败，
/// 且失败发生在镜像创建成功之后（列表看不出异常，只表现为「永不同步」），因此必须在发请求前拦截。
/// 各项目默认登录名无可靠依据（GitLab 的 `oauth2`、Codeup/CNB 未证实），不做猜测式补全。
/// 推送镜像 URL 是否属于该目标平台：主机一致，且路径等于该平台的期望目标路径
/// （初值随源仓库归属，转移后仍是新归属），或落在平台用户名/团队前缀的命名空间下。
/// 后者兼容用户手工改过目标路径的情况。
fn mirror_belongs_to(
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

fn mirror_target_credentials_error(target: &PlatformEntry) -> Option<String> {
    if target.username.trim().is_empty() {
        return Some(format!(
            "目标平台「{}」未填写用户名，镜像推送将无法鉴权，请在「编辑平台」补填",
            target.name
        ));
    }
    None
}

/// 「字段名：值」单行文本：字段名用 strong 强调（与 `Ui::strong` 同一套视觉——
/// egui 0.37 的 strong 是更强的文字颜色，其字体层还没有字重概念），值用常规颜色。
fn field_job(ui: &egui::Ui, name: &str, value: &str) -> egui::text::LayoutJob {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(
        name,
        0.0,
        egui::TextFormat::simple(font_id.clone(), ui.visuals().strong_text_color()),
    );
    job.append(
        &format!("：{value}"),
        0.0,
        egui::TextFormat::simple(font_id, ui.visuals().text_color()),
    );
    job
}

/// 在至少 `height` 高的区域内绘制内容：内容不足时在下方补白。
/// 用于占位文案，使其与随后出现的表格等高，避免窗体高度在刷新前后跳动。
fn reserved_space(ui: &mut egui::Ui, height: f32, content: impl FnOnce(&mut egui::Ui)) {
    let top = ui.cursor().min.y;
    content(ui);
    let used = ui.cursor().min.y - top;
    ui.add_space((height - used).max(0.0));
}

/// 截断文本到最多 `max` 个字符，超出以 `...` 结尾（按 Unicode 字符计）。
fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let head: String = text.chars().take(max).collect();
        format!("{head}...")
    } else {
        text.to_string()
    }
}

/// 测量文本在按钮字体下的渲染宽度（用于手动居中布局）。
fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
            .size()
            .x
    })
}

/// 对推送镜像 URL 进行安全脱敏（剥除认证凭据中的账号与令牌），用于悬停展示兜底。
fn sanitize_mirror_url(url: &str) -> String {
    if let Some((schema, rest)) = url.split_once("://")
        && let Some((_auth, host_path)) = rest.split_once('@')
    {
        return format!("{schema}://{host_path}");
    }
    url.to_string()
}

/// 渲染中央仓库表中单个仓库名单元格的悬停卡片详情（类似 HTML title 悬停效果但结构化呈现）。
/// 包含仓库全名、可见性、完整描述、主页、网页链接、更新时间及推送镜像列表。
fn render_repo_tooltip_card(
    ui: &mut egui::Ui,
    repo: &RepoSummary,
    supports_mirror: bool,
    web_url: Option<&str>,
) {
    ui.set_max_width(420.0);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);

    // 1. 标题行：加粗全名 + 可见性标签
    ui.horizontal(|ui| {
        ui.strong(&repo.full_name);
        if repo.private {
            ui.weak("[私有]");
        } else {
            ui.weak("[公开]");
        }
    });

    // 2. 基础属性
    let desc = repo.description.as_deref().unwrap_or("（无描述）");
    ui.label(field_job(ui, "描述", desc));

    if let Some(website) = &repo.website
        && !website.trim().is_empty()
    {
        ui.label(field_job(ui, "主页", website.trim()));
    }

    if let Some(url) = web_url
        && !url.trim().is_empty()
    {
        ui.label(field_job(ui, "网址", url.trim()));
    }

    let updated = repo.updated_at.as_deref().unwrap_or("—");
    ui.label(field_job(ui, "更新", updated));

    // 3. 分隔线
    ui.separator();

    // 4. 推送镜像列表或状态
    let mirror_count = repo.push_mirrors.len();
    ui.strong(format!("推送镜像 ({mirror_count})"));

    if !supports_mirror {
        ui.weak("当前平台不支持推送镜像配置");
    } else if repo.push_mirrors.is_empty() {
        ui.weak("暂无配置的推送镜像");
    } else {
        for mirror in &repo.push_mirrors {
            ui.horizontal(|ui| {
                ui.label("•");
                let target_display = if let Some((host, path)) = mirror.parse_target() {
                    format!("{host}/{path}")
                } else {
                    sanitize_mirror_url(&mirror.url)
                };
                ui.label(target_display);
                if mirror.force {
                    ui.colored_label(egui::Color32::from_rgb(200, 120, 20), "强制");
                }
                if mirror.number_of_failures > 0 {
                    ui.colored_label(
                        MIRROR_REMOVE_FG,
                        format!("失败: {}", mirror.number_of_failures),
                    );
                }
            });
        }
    }
}

/// 仓库排序列枚举（支持单列排序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoSortColumn {
    Path,
    Description,
    Visibility,
    Updated,
}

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

/// 稳定排序仓库引用切片。
pub fn sort_repo_refs(repos: &mut [&RepoSummary], column: RepoSortColumn, ascending: bool) {
    repos.sort_by(|a, b| compare_repos(a, b, column, ascending));
}

/// 点击列标题切换排序状态：正序（升序）→ 倒序（降序）→ 原来的排序（默认加载顺序），三态循环；
/// 点击不同列时直接切到该列的正序。
pub fn toggle_repo_sort(
    current: Option<(RepoSortColumn, bool)>,
    clicked: RepoSortColumn,
) -> Option<(RepoSortColumn, bool)> {
    match current {
        Some((col, true)) if col == clicked => Some((col, false)),
        Some((col, false)) if col == clicked => None,
        _ => Some((clicked, true)),
    }
}

/// UI 共享状态：任务期间不持锁，仅 UI 帧内短暂锁定。
pub struct AppState {
    pub config: AppConfig,
    pub selected_platform_id: Option<String>,
    /// 各平台的仓库列表缓存：键为平台 id；Refresh 成功后更新并落盘。
    pub repos_cache: HashMap<String, Vec<RepoSummary>>,
    pub loading: bool,
    pub transient_message: Option<String>,
}

impl AppState {
    fn new(config: AppConfig, repos_cache: HashMap<String, Vec<RepoSummary>>) -> Self {
        Self {
            config,
            selected_platform_id: None,
            repos_cache,
            loading: false,
            transient_message: None,
        }
    }

    fn selected_platform(&self) -> Option<&PlatformEntry> {
        let id = self.selected_platform_id.as_deref()?;
        self.config.platforms.iter().find(|p| p.id == id)
    }
}

/// tokio 任务回传给 UI 线程的事件。
/// 浮动 toast 状态（sticky=true 时持续显示直到被替换，用于"执行中"反馈）。
struct ToastState {
    msg: String,
    is_error: bool,
    sticky: bool,
    created: std::time::Instant,
}

pub enum AppEvent {
    /// 某平台的仓库列表已加载。
    ReposLoaded {
        platform_id: String,
        repos: Vec<RepoSummary>,
    },
    /// 单个仓库详情已加载。
    DetailsLoaded(RepoDetails),
    /// “Apply Settings” 全流程结束。
    ApplyDone(String),
    /// 目标平台校验/创建结束。
    TargetsValidated(String),
    /// 任何任务的错误。
    Error(String),
    /// 编辑弹窗保存：元数据已推送上游，并拉回该仓库最新详情。
    RepoUpdated {
        platform_id: String,
        details: RepoDetails,
    },
    /// 远端仓库删除成功（UI 侧据此移除列表行、清理映射与缓存）。
    RepoDeleted {
        platform_id: String,
        owner: String,
        name: String,
    },
    /// 操作成功的提示性消息（顶栏显示）。
    Notice(String),
    /// 执行中的持续进度提示（sticky toast，直到被结果替换）。
    Progress(String),
    /// 推送镜像列表已加载（`repo_path` 为本次请求使用的源仓库项目路径）。
    MirrorsLoaded {
        owner: String,
        repo_path: String,
        mirrors: Vec<crate::models::PushMirrorInfo>,
    },
    /// 目标仓库存在性检测结束（不存在时才弹出可见性确认窗）。
    TargetRepoChecked {
        entry: PlatformEntry,
        path: String,
        exists: bool,
        description: String,
    },
}

/// 右侧仓库编辑器草稿（仅 UI 线程使用）。
#[derive(Default)]
struct RepoEditor {
    open: bool,
    owner: String,
    name: String,
    description: String,
    website: String,
    private: bool,
    target_platform_id: Option<String>,
    target_owner: String,
    target_repo: String,
    auto_create: bool,
    target_private: bool,
}

impl RepoEditor {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// 用仓库摘要与已存映射填充编辑器草稿。
    fn fill_from_summary(&mut self, repo: &RepoSummary, mapping: Option<&RepoSyncConfig>) {
        self.open = true;
        self.owner = repo.owner.clone();
        self.name = repo.name.clone();
        self.description = repo.description.clone().unwrap_or_default();
        self.website = repo.website.clone().unwrap_or_default();
        self.private = repo.private;
        match mapping {
            Some(m) => {
                self.target_platform_id = Some(m.target_platform_id.clone());
                self.target_owner = m.target_owner.clone();
                self.target_repo = m.target_repo.clone();
                self.auto_create = m.auto_create;
                self.target_private = m.target_private;
            }
            None => {
                self.target_platform_id = None;
                self.target_owner.clear();
                self.target_repo.clear();
                self.auto_create = false;
                self.target_private = true;
            }
        }
    }

    /// 异步详情到达后刷新元数据字段（仅在仍选中同一仓库时）。
    fn fill_from_details(&mut self, details: &RepoDetails) {
        if details.owner == self.owner && details.name == self.name {
            self.description = details.description.clone().unwrap_or_default();
            self.website = details.website.clone().unwrap_or_default();
            self.private = details.private;
        }
    }
}

/// “添加平台”表单草稿。
#[derive(Default)]
struct AddPlatformForm {
    name: String,
    username: String,
    base_url: String,
    web_url: String,
    token: String,
    platform_type: PlatformType,
    /// 绑定的代理 id；`None` 表示直连。
    proxy_id: Option<String>,
    /// 网页令牌（AtomGit：网页端内部 API 的登录态，用于镜像创建；浏览器 F12 复制）。
    web_token: String,
    /// 团队前缀（Codeup：镜像目标路径与建仓路径的首段，如 `jetsung`）。
    team_prefix: String,
}

/// 平台类型的官方站点地址（添加平台时用于自动补全访问地址）。
fn official_web_url(platform_type: PlatformType) -> Option<&'static str> {
    match platform_type {
        PlatformType::GitHub => Some("https://github.com"),
        PlatformType::AtomGit => Some("https://atomgit.com"),
        PlatformType::Cnb => Some("https://cnb.cool"),
        PlatformType::Codeup => Some("https://codeup.aliyun.com"),
        PlatformType::Gitea | PlatformType::Forgejo | PlatformType::GitLab => None,
    }
}

/// 调用系统浏览器打开 URL（失败时返回错误供 UI 提示）。
fn open_in_browser(url: &str) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    result
        .map(|_| ())
        .map_err(|e| anyhow::anyhow!("无法调用浏览器打开 {url}：{e}"))
}

/// egui 应用主体：持有 tokio runtime 句柄与事件接收端。
pub struct MyApp {
    runtime: Arc<Runtime>,
    state: Arc<Mutex<AppState>>,
    tx: Sender<AppEvent>,
    rx: Receiver<AppEvent>,
    editor: RepoEditor,
    /// 当前打开的平台添加/编辑窗体；`None` 表示关闭。
    dialog: Option<PlatformDialog>,
    add_form: AddPlatformForm,
    /// 平台窗体内的提示信息（校验失败、保存失败等）。
    form_message: Option<String>,
    /// 待确认删除的平台（显示确认窗）。
    delete_pending: Option<PlatformEntry>,
    /// 待确认删除的远端仓库（仓库行右键「删除」→ 确认窗 → API 删除）。
    repo_delete_pending: Option<RepoDeletePending>,
    /// 删除仓库请求执行中：同一时刻只允许一条（重复点击不再发第二条），并禁用顶栏「刷新」。
    repo_deleting: bool,
    /// 代理管理窗体是否打开。
    proxy_manager_open: bool,
    /// 代理管理窗体的新增草稿。
    proxy_draft: ProxyDraft,
    /// 仓库信息编辑弹窗（右键菜单打开；保存直接推送上游并同步列表）。
    repo_edit_modal: Option<RepoEditModal>,
    /// AtomGit 编辑弹窗的推送镜像列表（异步加载）。
    push_mirrors: Option<Vec<crate::models::PushMirrorInfo>>,
    push_mirrors_loading: bool,
    /// 「创建目标仓库」确认窗（点「创建」且目标不存在时打开，含可见性选择）。
    create_target_confirm: Option<CreateTargetConfirm>,
    /// AtomGit 镜像目标路径：platform_id → 仓库路径（`owner/repo`，Codeup 可含团队前缀成三段）。
    mirror_targets: HashMap<String, String>,
    /// 已有镜像与平台的匹配：platform_id → 镜像 ref（行内「移除」与目标路径回填依据）。
    /// ref 为删除/rest 路径参数：Gitea/Forgejo 用 `remote_name`，AtomGit/GitLab 用数字 id 字符串。
    mirror_matched: HashMap<String, String>,

    /// 镜像变更应用中（禁用按钮防重复）。
    mirror_applying: bool,
    apply_in_progress: bool,
    /// 浮动 toast 提示（sticky=true 时持续显示直到被替换，用于"执行中"反馈）。
    toast: Option<ToastState>,
    /// 是否已应用亮色主题（仅首帧设置一次）。
    theme_applied: bool,
    /// 仓库列表搜索关键词（仅 UI 使用，不落盘）。
    repo_search: String,
    /// 仓库列表当前单列排序：(排序列, 是否升序)；None 表示保持默认加载顺序。
    repo_sort: Option<(RepoSortColumn, bool)>,
    /// 关于弹窗是否打开。
    about_open: bool,
    /// 系统托盘状态（持有 TrayIcon 与菜单；降级时为 None）。
    tray: Option<TrayState>,
    /// 托盘动作队列。
    tray_actions: Arc<Mutex<Vec<TrayAction>>>,
    /// 托盘事件泵后台线程是否已启动。
    tray_pump_started: bool,
    /// 是否由托盘菜单发起了退出请求（避免 Close 被关闭拦截吃掉）。
    quit_requested: bool,
    /// 窗口是否处于可见状态（跟踪主窗口显示/隐藏，规避 ViewportInfo::visible 在 Linux 恒为 None）。
    window_visible: bool,
}

/// 仓库信息编辑弹窗的标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepoEditTab {
    /// 仓库信息（描述/主页/可见性）。
    Info,
    /// 仓库镜像（列表/创建）。
    Mirror,
}

/// 仓库信息编辑弹窗的状态（右键菜单打开）。
#[derive(Clone)]
struct RepoEditModal {
    owner: String,
    name: String,
    /// 镜像场景的源仓库标识：优先仓库 URL 路径（AtomGit 的 name/path 可不同），
    /// 缺失时回退显示名。非镜像操作用 `name`。
    source_path: String,
    description: String,
    homepage: String,
    private: bool,
    /// 当前标签页（打开默认仓库信息）。
    active_tab: RepoEditTab,
}

/// 代理管理窗体的新增草稿。
#[derive(Default)]
struct ProxyDraft {
    name: String,
    url: String,
}

/// 「创建目标仓库」确认窗状态：目标平台、目标路径与待选可见性（默认公开），
/// 并随行携带源仓库描述（建仓载荷须写入新仓库，与源仓库保持一致）。
#[derive(Clone)]
struct CreateTargetConfirm {
    entry: PlatformEntry,
    path: String,
    private: bool,
    description: String,
}

/// 「删除远端仓库」确认窗的草稿：只带身份字段与展示路径，
/// 真正删除按 `owner`/`name` 调平台 API（`full_name` 仅用于文案）。
#[derive(Clone)]
struct RepoDeletePending {
    owner: String,
    name: String,
    full_name: String,
}

/// 平台窗体模式：新增或编辑既有平台（编辑保持 id 不变以保住既有映射）。
/// 展示用 egui `Modal`（自带居中锚点与 backdrop 拦截，无位置记忆）。
#[derive(Clone)]
enum PlatformDialog {
    Add,
    Edit { platform_id: String },
}

impl MyApp {
    /// 创建应用：接管 tokio runtime、初始配置、仓库列表缓存与系统托盘。
    pub fn new(
        runtime: Runtime,
        config: AppConfig,
        repos_cache: HashMap<String, Vec<RepoSummary>>,
        tray: Option<TrayState>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            runtime: Arc::new(runtime),
            state: Arc::new(Mutex::new(AppState::new(config, repos_cache))),
            tx,
            rx,
            editor: RepoEditor::default(),
            dialog: None,
            add_form: AddPlatformForm::default(),
            form_message: None,
            delete_pending: None,
            repo_delete_pending: None,
            repo_deleting: false,
            proxy_manager_open: false,
            proxy_draft: ProxyDraft::default(),
            repo_edit_modal: None,
            push_mirrors: None,
            push_mirrors_loading: false,
            create_target_confirm: None,
            mirror_targets: HashMap::new(),
            mirror_matched: HashMap::new(),
            mirror_applying: false,
            apply_in_progress: false,
            toast: None,
            theme_applied: false,
            repo_search: String::new(),
            repo_sort: None,
            about_open: false,
            tray,
            tray_actions: Arc::new(Mutex::new(Vec::new())),
            tray_pump_started: false,
            quit_requested: false,
            window_visible: true,
        }
    }

    // ----- 事件派发（tokio 任务 → channel → UI） -----

    /// 选中平台：切换到该平台的缓存仓库列表；列表只在点击 Refresh 时加载/更新。
    fn select_platform(&mut self, id: String) {
        {
            let mut st = lock_state(&self.state);
            if st.selected_platform_id.as_deref() == Some(id.as_str()) {
                return;
            }
            let (name, cached) = st
                .config
                .platforms
                .iter()
                .find(|p| p.id == id)
                .map(|p| {
                    (
                        p.name.clone(),
                        st.repos_cache.get(&id).map(|v| v.len()).unwrap_or(0),
                    )
                })
                .unwrap_or_default();
            st.selected_platform_id = Some(id);
            st.loading = false;
            st.transient_message = Some(if cached > 0 {
                format!("已选择平台 \"{name}\"（缓存 {cached} 个仓库），点击 Refresh 更新")
            } else {
                format!("已选择平台 \"{name}\"，点击 Refresh 加载仓库")
            });
        }
        self.editor.reset();
        self.repo_search.clear();
    }

    /// 派发仓库列表拉取任务。
    fn dispatch_refresh(&mut self) {
        let (entry, proxies, tx, runtime) = {
            let st = lock_state(&self.state);
            let Some(entry) = st.selected_platform() else {
                return;
            };
            (
                entry.clone(),
                st.config.proxies.clone(),
                self.tx.clone(),
                self.runtime.clone(),
            )
        };
        runtime.spawn(async move {
            let result = match providers::for_entry(&entry, &proxies) {
                Ok(provider) => rate_limited!(&tx, || provider.fetch_repos()).await,
                Err(e) => Err(e),
            };
            match result {
                Ok(repos) => {
                    let _ = tx.send(AppEvent::ReposLoaded {
                        platform_id: entry.id.clone(),
                        repos,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!("拉取仓库失败：{e}")));
                }
            }
        });
    }

    /// 派发单仓库详情任务。
    fn dispatch_details(&mut self, owner: String, name: String) {
        let (entry, proxies, tx, runtime) = {
            let st = lock_state(&self.state);
            let Some(entry) = st.selected_platform() else {
                return;
            };
            (
                entry.clone(),
                st.config.proxies.clone(),
                self.tx.clone(),
                self.runtime.clone(),
            )
        };
        runtime.spawn(async move {
            let result = match providers::for_entry(&entry, &proxies) {
                Ok(provider) => {
                    rate_limited!(&tx, || provider.get_repo_details(&owner, &name)).await
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(details) => {
                    let _ = tx.send(AppEvent::DetailsLoaded(details));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!("获取仓库详情失败：{e}")));
                }
            }
        });
    }

    /// 派发目标平台校验/自动建仓任务（Validate/Create Targets）。
    fn dispatch_validate_targets(&mut self) {
        if self.apply_in_progress {
            return;
        }
        let Some((targets, tx, proxies)) = self.collect_target_job() else {
            return;
        };
        self.apply_in_progress = true;
        self.runtime.spawn(async move {
            let mut lines = Vec::new();
            for (target_entry, owner, repo, auto_create, private, description) in &targets {
                match providers::for_entry(target_entry, &proxies) {
                    Ok(provider) => match rate_limited!(&tx, || provider.repo_exists(owner, repo))
                        .await
                    {
                        Ok(true) => lines.push(format!("目标 {owner}/{repo} 已存在")),
                        Ok(false) => {
                            if *auto_create {
                                match rate_limited!(&tx, || provider.create_repo(
                                    owner,
                                    repo,
                                    *private,
                                    description
                                ))
                                .await
                                {
                                    Ok(()) => lines.push(format!("已创建目标 {owner}/{repo}")),
                                    Err(e) => {
                                        let _ = tx.send(AppEvent::Error(format!(
                                            "创建目标 {owner}/{repo} 失败：{e}"
                                        )));
                                        return;
                                    }
                                }
                            } else {
                                lines.push(format!("目标 {owner}/{repo} 不存在（未启用自动创建）"));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::Error(format!(
                                "校验目标 {owner}/{repo} 失败：{e}"
                            )));
                            return;
                        }
                    },
                    Err(e) => {
                        let _ = tx.send(AppEvent::Error(e.to_string()));
                        return;
                    }
                }
            }
            let _ = tx.send(AppEvent::TargetsValidated(lines.join("；")));
        });
    }

    /// 点击 Apply Settings：写回映射与配置（UI 线程），再派发网络任务。
    fn dispatch_apply(&mut self) {
        if self.apply_in_progress {
            return;
        }
        let Some((source_entry, owner, name, meta, sync_cfg, target, proxies)) =
            self.collect_apply_job()
        else {
            return;
        };

        // 1) 映射写回 AppConfig 并落盘（craft-settings 原子写 config.toml）。
        {
            let mut st = lock_state(&self.state);
            let key = AppConfig::mapping_key(&source_entry.id, &owner, &name);
            st.config.repo_mappings.insert(key, sync_cfg);
        }
        let snapshot = lock_state(&self.state).config.clone();
        let save_result = self.persist_config(snapshot);
        {
            let mut st = lock_state(&self.state);
            match save_result {
                Ok(()) => st.transient_message = Some("映射已保存到本地配置".to_string()),
                Err(e) => st.transient_message = Some(format!("保存本地配置失败：{e}")),
            }
        }

        // 2) 派发：更新源平台元数据 + 校验/创建目标仓库。
        self.apply_in_progress = true;
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let provider = match providers::for_entry(&source_entry, &proxies) {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(e.to_string()));
                    return;
                }
            };
            if let Err(e) = rate_limited!(&tx, || provider.update_repo_metadata(
                &owner,
                &name,
                meta.clone()
            ))
            .await
            {
                let _ = tx.send(AppEvent::Error(format!("推送元数据失败：{e}")));
                return;
            }
            let (target_entry, t_owner, t_repo, auto_create, t_private) = &target;
            let t_desc = meta.description.clone().unwrap_or_default();
            let line = match providers::for_entry(target_entry, &proxies) {
                Ok(tp) => match rate_limited!(&tx, || tp.repo_exists(t_owner, t_repo)).await {
                    Ok(true) => format!("目标 {t_owner}/{t_repo} 已存在"),
                    Ok(false) => {
                        if *auto_create {
                            match rate_limited!(&tx, || tp
                                .create_repo(t_owner, t_repo, *t_private, &t_desc))
                            .await
                            {
                                Ok(()) => format!("已创建目标 {t_owner}/{t_repo}"),
                                Err(e) => {
                                    let _ = tx.send(AppEvent::Error(format!(
                                        "创建目标 {t_owner}/{t_repo} 失败：{e}"
                                    )));
                                    return;
                                }
                            }
                        } else {
                            format!("目标 {t_owner}/{t_repo} 不存在（未启用自动创建）")
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(AppEvent::Error(format!(
                            "校验目标 {t_owner}/{t_repo} 失败：{e}"
                        )));
                        return;
                    }
                },
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(e.to_string()));
                    return;
                }
            };
            let _ = tx.send(AppEvent::ApplyDone(format!("元数据已推送到源平台；{line}")));
        });
    }

    /// 从 UI 草稿收集 Validate/Create Targets 任务所需数据（含源仓库描述）。
    #[allow(clippy::type_complexity)]
    fn collect_target_job(
        &mut self,
    ) -> Option<(
        Vec<(PlatformEntry, String, String, bool, bool, String)>,
        Sender<AppEvent>,
        Vec<ProxyEntry>,
    )> {
        let st = lock_state(&self.state);
        st.selected_platform()?; // 必须先选中源平台
        let target_entry = st
            .config
            .platforms
            .iter()
            .find(|p| Some(p.id.as_str()) == self.editor.target_platform_id.as_deref())?
            .clone();
        let owner = self.editor.target_owner.trim().to_string();
        let repo = self.editor.target_repo.trim().to_string();
        if owner.is_empty() || repo.is_empty() {
            return None;
        }
        let targets = vec![(
            target_entry,
            owner,
            repo,
            self.editor.auto_create,
            self.editor.target_private,
            self.editor.description.trim().to_string(),
        )];
        Some((targets, self.tx.clone(), st.config.proxies.clone()))
    }

    /// 从 UI 草稿收集 Apply Settings 任务所需数据。
    #[allow(clippy::type_complexity)]
    fn collect_apply_job(
        &mut self,
    ) -> Option<(
        PlatformEntry,
        String,
        String,
        RepoMetadataUpdate,
        RepoSyncConfig,
        (PlatformEntry, String, String, bool, bool),
        Vec<ProxyEntry>,
    )> {
        let st = lock_state(&self.state);
        let source = st.selected_platform()?.clone();
        let owner = self.editor.owner.trim().to_string();
        let name = self.editor.name.trim().to_string();
        if owner.is_empty() || name.is_empty() {
            return None;
        }
        let meta = RepoMetadataUpdate {
            description: Some(self.editor.description.trim().to_string()),
            website: {
                let w = self.editor.website.trim().to_string();
                if w.is_empty() { None } else { Some(w) }
            },
            private: self.editor.private,
        };
        let target_entry = st
            .config
            .platforms
            .iter()
            .find(|p| Some(p.id.as_str()) == self.editor.target_platform_id.as_deref())?
            .clone();
        let t_owner = self.editor.target_owner.trim().to_string();
        let t_repo = self.editor.target_repo.trim().to_string();
        if t_owner.is_empty() || t_repo.is_empty() {
            return None;
        }
        let sync_cfg = RepoSyncConfig {
            target_platform_id: target_entry.id.clone(),
            target_owner: t_owner.clone(),
            target_repo: t_repo.clone(),
            auto_create: self.editor.auto_create,
            target_private: self.editor.target_private,
        };
        Some((
            source,
            owner,
            name,
            meta,
            sync_cfg,
            (
                target_entry,
                t_owner,
                t_repo,
                self.editor.auto_create,
                self.editor.target_private,
            ),
            st.config.proxies.clone(),
        ))
    }

    // ----- 事件处理 -----

    /// 每帧非阻塞排空事件队列。
    fn drain_events(&mut self, ctx: &egui::Context) {
        let mut any = false;
        while let Ok(event) = self.rx.try_recv() {
            any = true;
            self.handle_event(event);
        }
        if any {
            ctx.request_repaint();
        }
    }

    fn handle_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::ReposLoaded { platform_id, repos } => {
                // 更新该平台缓存并落盘（无论当前选中谁）。
                let is_selected = {
                    let mut st = lock_state(&self.state);
                    st.repos_cache.insert(platform_id.clone(), repos.clone());
                    let sel = st.selected_platform_id.as_deref() == Some(platform_id.as_str());
                    if sel {
                        st.loading = false;
                    }
                    sel
                };
                let name = {
                    let st = lock_state(&self.state);
                    st.config
                        .platforms
                        .iter()
                        .find(|p| p.id == platform_id)
                        .map(|p| p.name.clone())
                };
                if let Some(name) = &name
                    && let Err(e) = crate::cache::save_platform_repos(&platform_id, name, &repos)
                {
                    lock_state(&self.state).transient_message =
                        Some(format!("写入仓库缓存失败：{e}"));
                }
                if is_selected {
                    lock_state(&self.state).transient_message =
                        Some(format!("已加载 {} 个仓库", repos.len()));
                }
            }
            AppEvent::DetailsLoaded(details) => {
                // 该仓库的编辑弹窗打开时，不用晚到的详情覆盖用户正在编辑的草稿。
                let editing = self
                    .repo_edit_modal
                    .as_ref()
                    .map(|m| m.owner == details.owner && m.name == details.name)
                    .unwrap_or(false);
                if !editing {
                    self.editor.fill_from_details(&details);
                }
            }
            AppEvent::ApplyDone(msg) => {
                self.apply_in_progress = false;
                lock_state(&self.state).transient_message = Some(msg);
            }
            AppEvent::TargetsValidated(msg) => {
                self.apply_in_progress = false;
                lock_state(&self.state).transient_message = Some(msg);
            }
            AppEvent::Error(msg) => {
                self.apply_in_progress = false;
                // 删除失败同样是本次删除任务的出口：必须复位互斥标记，否则刷新与右键删除永久禁用。
                self.repo_deleting = false;
                {
                    let mut st = lock_state(&self.state);
                    st.loading = false;
                    st.transient_message = Some(format!("错误：{msg}"));
                }
                self.show_toast(format!("错误：{msg}"), true);
            }
            AppEvent::Notice(msg) => {
                lock_state(&self.state).transient_message = Some(msg.clone());
                self.show_toast(msg, false);
            }
            AppEvent::Progress(msg) => {
                lock_state(&self.state).transient_message = Some(msg.clone());
                self.show_toast_sticky(msg);
            }
            AppEvent::TargetRepoChecked {
                entry,
                path,
                exists,
                description,
            } => {
                let (owner, repo_name) = split_repo_path(&path, &entry.username);
                if exists {
                    self.show_toast(
                        format!(
                            "仓库 {}/{} 已存在于 {}，无需创建",
                            owner, repo_name, entry.name
                        ),
                        false,
                    );
                } else {
                    // 「检测中…」的 sticky toast 需主动撤掉，否则会一直悬在确认窗下。
                    self.toast = None;
                    self.create_target_confirm = Some(CreateTargetConfirm {
                        entry,
                        path,
                        private: false,
                        description,
                    });
                }
            }
            AppEvent::MirrorsLoaded {
                owner,
                repo_path,
                mirrors,
            } => {
                // 仅当编辑弹窗仍指向该仓库时展示。
                let matches = self
                    .repo_edit_modal
                    .as_ref()
                    .map(|m| m.owner == owner && m.source_path == repo_path)
                    .unwrap_or(false);
                if matches {
                    self.push_mirrors_loading = false;
                    // 按已有镜像 URL 匹配平台，记录镜像 id 并回填目标路径。
                    self.mirror_matched.clear();
                    self.mirror_targets.clear();
                    for m in &mirrors {
                        if let Some((host, path)) = m.parse_target() {
                            let st = lock_state(&self.state);
                            // 匹配判据见 `mirror_belongs_to`：主机一致，且路径等于该平台的
                            // 期望目标路径（随源仓库归属），或落在用户名/团队前缀命名空间下。
                            if let Some(p) =
                                st.config.platforms.iter().find(|p| {
                                    mirror_belongs_to(p, &host, &path, &owner, &repo_path)
                                })
                            {
                                // 镜像 ref（删除用）：Gitea/Forgejo 取 remote_name
                                //（id 恒为 0），AtomGit/GitLab 取数字 id 字符串。
                                let mirror_ref = m
                                    .remote_name
                                    .clone()
                                    .filter(|r| !r.is_empty())
                                    .unwrap_or_else(|| m.id.to_string());
                                self.mirror_matched.insert(p.id.clone(), mirror_ref);
                                // 目标路径回填为完整归属路径（对 Codeup 规范化为带当前团队前缀的三段路径）。
                                let norm_path = normalize_codeup_target_path(p, &path, &owner);
                                self.mirror_targets.insert(p.id.clone(), norm_path);
                            }
                        }
                    }
                    self.push_mirrors = Some(mirrors.clone());
                    // 行内「添加/移除」收尾：用 4 秒自动消失的 toast 顶替执行中的常驻提示，
                    // 否则 sticky 提示会一直挂在屏上（紧随其后的 Error 事件再覆盖为红色）。
                    if self.mirror_applying {
                        self.show_toast("镜像列表已更新", false);
                    }
                    self.mirror_applying = false;

                    // 追加（写入）到缓存中该仓库的 push_mirrors 字段并落盘。
                    let (platform_id, platform_name) = {
                        let st = lock_state(&self.state);
                        let pid = st.selected_platform_id.clone();
                        let pname = pid.as_deref().and_then(|id| {
                            st.config
                                .platforms
                                .iter()
                                .find(|p| p.id == *id)
                                .map(|p| p.name.clone())
                        });
                        (pid, pname)
                    };
                    if let (Some(pid), Some(pname)) = (&platform_id, &platform_name) {
                        let snapshot = {
                            let mut st = lock_state(&self.state);
                            if let Some(repos) = st.repos_cache.get_mut(pid)
                                && let Some(row) = repos
                                    .iter_mut()
                                    .find(|r| {
                                        r.owner == owner
                                            && (r.path == repo_path || r.name == repo_path)
                                    })
                            {
                                row.push_mirrors = mirrors.clone();
                            }
                            st.repos_cache.get(pid).cloned()
                        };
                        if let Some(repos) = snapshot
                            && let Err(e) = crate::cache::save_platform_repos(pid, pname, &repos)
                        {
                            lock_state(&self.state).transient_message =
                                Some(format!("写入仓库缓存失败：{e}"));
                        }
                    }
                }
            }
            AppEvent::RepoUpdated {
                platform_id,
                details,
            } => {
                let mut st = lock_state(&self.state);
                // 身份字段（owner/name/full_name）不变，仅同步内容字段。
                if let Some(repos) = st.repos_cache.get_mut(&platform_id)
                    && let Some(row) = repos
                        .iter_mut()
                        .find(|r| r.owner == details.owner && r.name == details.name)
                {
                    row.description = details.description.clone();
                    row.website = details.website.clone();
                    row.private = details.private;
                    row.updated_at = details.updated_at.clone();
                }
                // 编辑器草稿同步（若当前编辑的是该仓库）。
                if self.editor.open
                    && self.editor.owner == details.owner
                    && self.editor.name == details.name
                {
                    self.editor.description = details.description.clone().unwrap_or_default();
                    self.editor.website = details.website.clone().unwrap_or_default();
                    self.editor.private = details.private;
                }
                st.transient_message = Some(format!(
                    "仓库 {}/{} 已更新到平台并同步",
                    details.owner, details.name
                ));
                drop(st);
                self.show_toast(
                    format!("仓库 {}/{} 已更新到平台并同步", details.owner, details.name),
                    false,
                );
                // 快照落盘（缓存文件）。
                let (platform_name, snapshot) = {
                    let st = lock_state(&self.state);
                    let name = st
                        .config
                        .platforms
                        .iter()
                        .find(|p| p.id == platform_id)
                        .map(|p| p.name.clone());
                    let snap = st.repos_cache.get(&platform_id).cloned();
                    (name, snap)
                };
                if let (Some(name), Some(repos)) = (platform_name, snapshot)
                    && let Err(e) = crate::cache::save_platform_repos(&platform_id, &name, &repos)
                {
                    lock_state(&self.state).transient_message =
                        Some(format!("写入仓库缓存失败：{e}"));
                }
            }
            AppEvent::RepoDeleted {
                platform_id,
                owner,
                name,
            } => {
                self.repo_deleting = false;
                let platform_name = {
                    let st = lock_state(&self.state);
                    st.config
                        .platforms
                        .iter()
                        .find(|p| p.id == platform_id)
                        .map(|p| p.name.clone())
                };
                // 内存里先删，并留下回滚用的旧值：远端已销毁，本地缓存/映射必须与磁盘一致，
                // 否则「磁盘还有、内存已删」会让下次启动把幽灵行读回来。
                let (prev_repos, prev_mapping, mapping_key, new_repos, new_config) = {
                    let mut st = lock_state(&self.state);
                    let prev_repos = st.repos_cache.get(&platform_id).cloned();
                    let mut new_repos = prev_repos.clone();
                    if let Some(repos) = new_repos.as_mut() {
                        repos.retain(|r| !(r.owner == owner && r.name == name));
                    }
                    if let Some(repos) = &new_repos {
                        st.repos_cache.insert(platform_id.clone(), repos.clone());
                    }
                    let key = AppConfig::mapping_key(&platform_id, &owner, &name);
                    let prev_mapping = st.config.repo_mappings.remove(&key);
                    let config_snapshot = st.config.clone();
                    (prev_repos, prev_mapping, key, new_repos, config_snapshot)
                };
                let cache_result = match (&platform_name, &new_repos) {
                    (Some(pname), Some(repos)) => {
                        crate::cache::save_platform_repos(&platform_id, pname, repos).err()
                    }
                    // 平台已不存在或本来没有缓存列表：无内容要写，视为成功。
                    _ => None,
                };
                let config_result = self.persist_config(new_config).err();
                if cache_result.is_some() || config_result.is_some() {
                    // 回滚本帧的内存改动，并如实报出失败原因（远端确实已删除）。
                    let mut st = lock_state(&self.state);
                    if let Some(repos) = prev_repos {
                        st.repos_cache.insert(platform_id.clone(), repos);
                    }
                    if let Some(mapping) = prev_mapping {
                        st.config.repo_mappings.insert(mapping_key, mapping);
                    }
                    let detail = [cache_result, config_result]
                        .into_iter()
                        .flatten()
                        .map(|e| e.to_string())
                        .collect::<Vec<_>>()
                        .join("；");
                    st.transient_message =
                        Some(format!("仓库已从平台删除，但本地记录更新失败：{detail}"));
                    drop(st);
                    self.show_toast(
                        format!("仓库 {owner}/{name} 已删除，但本地列表/映射写入失败：{detail}"),
                        true,
                    );
                    return;
                }
                // 指向该仓库的 UI 状态一并清理（右侧编辑器、编辑弹窗与其镜像列表草稿）。
                if self.editor.open && self.editor.owner == owner && self.editor.name == name {
                    self.editor.reset();
                }
                let modal_matches = self
                    .repo_edit_modal
                    .as_ref()
                    .map(|m| m.owner == owner && m.name == name)
                    .unwrap_or(false);
                if modal_matches {
                    self.repo_edit_modal = None;
                    self.push_mirrors = None;
                    self.push_mirrors_loading = false;
                    self.mirror_matched.clear();
                    self.mirror_targets.clear();
                }
                self.repo_delete_pending = None;
                let msg = format!("已删除仓库 {owner}/{name}");
                lock_state(&self.state).transient_message = Some(msg.clone());
                self.show_toast(msg, false);
            }
        }
    }

    /// 用户点击仓库行：填充编辑器并派发详情任务。
    fn on_repo_selected(&mut self, repo: &RepoSummary) {
        let mapping = {
            let st = lock_state(&self.state);
            let key = AppConfig::mapping_key(
                st.selected_platform_id.as_deref().unwrap_or_default(),
                &repo.owner,
                &repo.name,
            );
            st.config.repo_mappings.get(&key).cloned()
        };
        self.editor.fill_from_summary(repo, mapping.as_ref());
        let owner = repo.owner.clone();
        let name = repo.name.clone();
        self.dispatch_details(owner, name);
    }

    /// 打开“添加平台”窗体。
    fn open_add_dialog(&mut self) {
        self.dialog = Some(PlatformDialog::Add);
        self.add_form = AddPlatformForm::default();
        self.form_message = None;
    }

    /// 打开“编辑平台”窗体，预填既有平台内容。
    fn open_edit_dialog(&mut self, platform_id: String) {
        let Some(entry) = ({
            let st = lock_state(&self.state);
            st.config
                .platforms
                .iter()
                .find(|p| p.id == platform_id)
                .cloned()
        }) else {
            return;
        };
        self.add_form = AddPlatformForm {
            name: entry.name.clone(),
            username: entry.username.clone(),
            base_url: entry.base_url.clone(),
            web_url: entry.web_url.clone(),
            token: entry.token.clone(),
            platform_type: entry.platform_type,
            web_token: entry.web_token.clone(),
            team_prefix: entry.team_prefix.clone(),
            proxy_id: entry.proxy_id.clone(),
        };
        self.dialog = Some(PlatformDialog::Edit { platform_id });
        self.form_message = None;
    }

    /// 保存平台窗体（新增或编辑）：校验非空与名称唯一，成功后关闭窗体并提示，失败在窗体内提示。
    fn save_platform_dialog(&mut self) {
        let mode = match &self.dialog {
            Some(mode) => mode.clone(),
            None => return,
        };
        let name = self.add_form.name.trim().to_string();
        let username = self.add_form.username.trim().to_string();
        let base_url = self.add_form.base_url.trim().to_string();
        let token = self.add_form.token.trim().to_string();
        let web_token = self.add_form.web_token.trim().to_string();
        let team_prefix = self.add_form.team_prefix.trim().to_string();
        let platform_type = self.add_form.platform_type;

        let fail = |msg: String| -> String { msg };
        let mut error: Option<String> = None;
        if name.is_empty() || base_url.is_empty() || token.is_empty() {
            error = Some(fail("名称、API 基址与令牌均不能为空".to_string()));
        }

        let mut saved_message: Option<String> = None;
        if error.is_none() {
            let exclude_id = match &mode {
                PlatformDialog::Edit { platform_id } => Some(platform_id.as_str()),
                PlatformDialog::Add => None,
            };
            let mut st = lock_state(&self.state);
            if st.config.is_name_taken(&name, exclude_id) {
                error = Some(fail(format!("名称 \"{name}\" 已被其他平台使用，请更换")));
            } else {
                match &mode {
                    PlatformDialog::Add => {
                        let entry = PlatformEntry::new(
                            name.clone(),
                            username,
                            base_url,
                            self.add_form.web_url.trim().to_string(),
                            token,
                            platform_type,
                        );
                        let masked = entry.masked_token();
                        let mut entry = entry;
                        entry.proxy_id = self.add_form.proxy_id.clone();
                        entry.web_token = web_token;
                        entry.team_prefix = team_prefix;
                        st.config.platforms.push(entry.clone());
                        // 落盘在锁外执行（persist 需要 &mut self，先释放状态锁）。
                        let snapshot = st.config.clone();
                        drop(st);
                        let saved = self.persist_config(snapshot);
                        let mut st = lock_state(&self.state);
                        match saved {
                            Ok(()) => {
                                saved_message =
                                    Some(format!("平台 \"{name}\" 已添加（token {masked}）"));
                                tracing::info!(platform = %name, token = %mask_token(&entry.token), "新增平台");
                            }
                            Err(e) => {
                                st.config.platforms.retain(|p| p.id != entry.id);
                                error = Some(fail(format!("保存配置失败：{e}")));
                            }
                        }
                    }
                    PlatformDialog::Edit { platform_id, .. } => {
                        match st
                            .config
                            .platforms
                            .iter_mut()
                            .find(|p| p.id == *platform_id)
                        {
                            None => error = Some(fail("平台已被删除，无法保存".to_string())),
                            Some(entry) => {
                                let old_name = entry.name.clone();
                                entry.name = name.clone();
                                entry.username = username;
                                entry.base_url = base_url;
                                entry.web_url = self.add_form.web_url.trim().to_string();
                                entry.proxy_id = self.add_form.proxy_id.clone();
                                entry.web_token = web_token;
                                entry.team_prefix = team_prefix;
                                entry.token = token;
                                entry.platform_type = platform_type;
                                let masked = mask_token(&entry.token);
                                // 落盘在锁外执行；缓存改名在成功后同步。
                                let snapshot = st.config.clone();
                                drop(st);
                                let saved = self.persist_config(snapshot);
                                match saved {
                                    Ok(()) => {
                                        if old_name != name {
                                            crate::cache::rename_platform_cache(&old_name, &name);
                                        }
                                        saved_message = Some(format!(
                                            "平台 \"{name}\" 已更新（token {masked}）"
                                        ));
                                        self.mirror_targets.remove(platform_id);
                                        tracing::info!(platform = %name, token = %masked, "更新平台");
                                    }
                                    Err(e) => error = Some(fail(format!("保存配置失败：{e}"))),
                                }
                            }
                        }
                    }
                }
            }
        }

        match error {
            None => {
                // 成功：关闭窗体，顶栏提示。
                self.dialog = None;
                self.form_message = None;
                self.add_form = AddPlatformForm::default();
                lock_state(&self.state).transient_message = saved_message;
            }
            Some(msg) => {
                // 失败：窗体保持打开，窗体内与顶栏均提示。
                self.form_message = Some(msg.clone());
                lock_state(&self.state).transient_message = Some(msg);
            }
        }
    }

    /// 确认删除平台：移除条目并清理关联映射，落盘并提示。
    fn confirm_delete_platform(&mut self) {
        let Some(entry) = self.delete_pending.take() else {
            return;
        };
        let (removed, save_result) = {
            let mut st = lock_state(&self.state);
            let removed = st.config.remove_platform(&entry.id);
            if st.selected_platform_id.as_deref() == Some(entry.id.as_str()) {
                st.selected_platform_id = None;
                st.loading = false;
            }
            st.repos_cache.remove(&entry.id);
            let snapshot = st.config.clone();
            (removed, removed.then_some(snapshot))
        };
        let save_result = match save_result {
            Some(snapshot) => self.persist_config(snapshot).map(|_| ()),
            None => Ok(()),
        };
        self.editor.reset();
        let mut st = lock_state(&self.state);
        match save_result {
            Ok(()) if removed => {
                crate::cache::delete_platform_cache(&entry.name);
                st.transient_message = Some(format!(
                    "平台 \"{}\" 已删除，其关联的仓库映射已一并清理",
                    entry.name
                ));
                tracing::info!(platform = %entry.name, token = %mask_token(&entry.token), "删除平台");
            }
            Ok(()) => st.transient_message = Some(format!("平台 \"{}\" 不存在", entry.name)),
            Err(e) => {
                // 删除失败：恢复条目，保持数据一致。
                st.config.platforms.push(entry.clone());
                st.transient_message = Some(format!("删除平台失败（已恢复）：{e}"));
            }
        }
    }

    // ----- 绘制 -----

    fn draw(&mut self, ui: &mut egui::Ui) {
        // 帧内一次锁定取快照，避免绘制期间反复加锁。
        let snapshot = {
            let st = lock_state(&self.state);
            UiSnapshot {
                selected_id: st.selected_platform_id.clone(),
                selected: st.selected_platform().cloned(),
                loading: st.loading,
                message: st.transient_message.clone(),
                repos: st
                    .selected_platform_id
                    .as_deref()
                    .and_then(|id| st.repos_cache.get(id))
                    .cloned()
                    .unwrap_or_default(),
                platforms: st.config.platforms.clone(),
            }
        };

        self.draw_sidebar(ui, &snapshot);
        self.draw_top_bar(ui, &snapshot);
        self.draw_central(ui, &snapshot);
        if self.editor.open {
            self.draw_editor(ui, &snapshot);
        }
        // 弹出窗体（egui Modal 自带遮罩与拦截）。
        // 例外：左下角「设置」菜单用 `egui::Popup::menu`（无遮罩、贴在图标上方，
        // 绘制在 `draw_sidebar` 内），其子窗体（代理设置/关于）仍是下面的 Modal。
        // 层级结论：`Popup` 的 `Order::Menu`→`Foreground` 与 Modal 同层、低于 toast 的
        // `Tooltip` 拦截层，因此提示期间菜单同样不可点击——不做任何豁免。
        if self.dialog.is_some() {
            self.draw_platform_dialog(ui);
        }
        if self.proxy_manager_open {
            self.draw_proxy_manager(ui);
        }
        if self.about_open {
            self.draw_about(ui);
        }
        if self.delete_pending.is_some() {
            self.draw_delete_confirm(ui);
        }
        if self.repo_delete_pending.is_some() {
            self.draw_repo_delete_confirm(ui);
        }
        if self.repo_edit_modal.is_some() {
            self.draw_repo_edit_modal(ui);
        }
        if self.create_target_confirm.is_some() {
            self.draw_create_target_confirm(ui);
        }
        // toast 显示期间冻结底层交互：只要 toast 还在屏上就铺一层全屏拦截区，
        // 消费点击、拖拽与滚轮（`Sense::click_and_drag`），toast 消失后自动恢复。
        // 层级要求：egui 0.37 的 `Order` 只有 Background/Middle/Foreground/Tooltip/Debug，
        // Modal 与各前景窗体都在 `Foreground`，因此拦截层必须取 `Tooltip`（更高）——
        // 只盖到 `Middle` 会留下「提示挂着、弹窗照旧可点」的漏洞。
        // 覆盖 hover 也是要求之一：底层控件不得在被提示期间被激活（高亮/聚焦）。
        // 拦截层不绘制任何像素，与同层的 toast 浮层先后无关。
        if self.toast.is_some() {
            let screen = ui.ctx().viewport_rect();
            #[allow(deprecated)] // Id::new 为 0.37 中构造字符串 id 的唯一方式
            egui::Area::new(egui::Id::new("toast_click_blocker"))
                .order(egui::Order::Tooltip)
                .interactable(true)
                .show(ui.ctx(), |ui| {
                    ui.allocate_rect(screen, egui::Sense::click_and_drag());
                });
        }
        // 浮动 toast：主窗体居中，成功绿/执行蓝/失败红；sticky 持续显示，
        // 普通的（错误与否都一样）按 `TOAST_LIFETIME` 自动消失。
        let toast_expired = self
            .toast
            .as_ref()
            .map(|t| !t.sticky && t.created.elapsed() >= TOAST_LIFETIME)
            .unwrap_or(false);
        if toast_expired {
            self.toast = None;
        }
        if let Some(toast) = &self.toast {
            // 深色底 + 同色系更深的边框（在亮色面板上四边都可见）。
            let (fill, edge) = if toast.is_error {
                (
                    egui::Color32::from_rgb(176, 42, 42),
                    egui::Color32::from_rgb(92, 16, 16),
                )
            } else if toast.sticky {
                (
                    egui::Color32::from_rgb(52, 96, 168),
                    egui::Color32::from_rgb(22, 54, 104),
                )
            } else {
                (
                    egui::Color32::from_rgb(34, 110, 66),
                    egui::Color32::from_rgb(14, 64, 36),
                )
            };
            // 宽度随窗体缩放并**上下限都要有**：下限让短提示不再缩成一小块，
            // 上限让长错误在框内折行（此前用 `TextWrapMode::Extend` 单行延伸，
            // 超长的失败信息会一路撑到屏幕外，右边框与折行都看不见）。
            let viewport_width = ui.ctx().viewport_rect().width();
            let toast_min_width = (viewport_width * 0.32).clamp(320.0, 560.0);
            let toast_max_width = (viewport_width * 0.8).clamp(toast_min_width, 980.0);
            let mut close_clicked = false;
            #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的唯一构造方式
            let toast_shown = egui::Area::new(egui::Id::new("toast_area"))
                .order(egui::Order::Tooltip)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                // 可交互化：点浮层本体（含消息文本）被浮层吸收、不穿透到底层，
                // 与拦截层的冻结语义一致（拦截层兜底其余区域）。
                .interactable(true)
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(fill)
                        .stroke(egui::Stroke::new(1.5, edge))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(18, 12))
                        .show(ui, |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.set_min_width(toast_min_width);
                            ui.set_max_width(toast_max_width);
                            ui.label(
                                egui::RichText::new(&toast.msg)
                                    .color(egui::Color32::WHITE)
                                    .strong(),
                            );
                        });
                });
            // 「✕」关闭钮挂在浮层右上角、半悬出框外（气泡角标式）：egui `Button` 自带的
            // 浅色填充在深色 toast 上很突兀（用户反馈「白色背景很不直观」，不要改回行内
            // 按钮），故画完浮层后按其 `right_top()` 用**独立 Area**（同 `Order::Tooltip`、
            // 后绘制在上）定位并 `painter.circle_filled` 自绘圆形——底色复用该形态的描边
            // 色、白色「✕」；悬出框外的部分不在浮层矩形内，不独立开 Area 会被 frame 裁剪。
            let close_diameter = 20.0;
            let close_center = toast_shown.response.rect.right_top();
            #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的唯一构造方式
            egui::Area::new(egui::Id::new("toast_close_btn"))
                .order(egui::Order::Tooltip)
                .fixed_pos(close_center - egui::vec2(close_diameter / 2.0, close_diameter / 2.0))
                .show(ui.ctx(), |ui| {
                    let (btn_rect, resp) = ui.allocate_exact_size(
                        egui::vec2(close_diameter, close_diameter),
                        egui::Sense::click(),
                    );
                    ui.painter().circle_filled(
                        btn_rect.center(),
                        close_diameter / 2.0,
                        edge,
                    );
                    // 悬停/按下时覆一层淡白作反馈，底色仍随形态。
                    if resp.hovered() || resp.is_pointer_button_down_on() {
                        ui.painter().circle_filled(
                            btn_rect.center(),
                            close_diameter / 2.0,
                            egui::Color32::from_white_alpha(38),
                        );
                    }
                    ui.painter().text(
                        btn_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "✕",
                        egui::FontId::proportional(12.0),
                        egui::Color32::WHITE,
                    );
                    let resp = resp.on_hover_text("关闭");
                    if resp.clicked() {
                        close_clicked = true;
                    }
                });
            // 保持重绘以驱动自动消失（sticky 由替换驱动）。
            if !toast.sticky {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
            }
            // 「✕」点击在借用 `toast` 的闭包里只能记标记；借用随上方最后一次
            // 使用结束，这里再清空提示——拦截层与浮层同源，一并消失。
            if close_clicked {
                self.toast = None;
            }
        }
    }

    fn draw_sidebar(&mut self, ui: &mut egui::Ui, snapshot: &UiSnapshot) {
        // 侧栏宽度限制：最小 200，最大为主窗体宽度的 1/3（避免挤压仓库列表）。
        let max_sidebar_width = (ui.ctx().viewport_rect().width() / 3.0).max(200.0);
        egui::Panel::left("platform_sidebar")
            .resizable(true)
            .default_size(230.0)
            .min_size(200.0)
            .max_size(max_sidebar_width)
            .show(ui, |ui| {
                // 顶部：标题与平台列表（占满剩余空间）。
                ui.heading("平台");
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for entry in &snapshot.platforms {
                        let selected = snapshot.selected_id.as_deref() == Some(entry.id.as_str());
                        let label =
                            format!("{} ({})", entry.name, entry.platform_type.display_name());
                        let response = ui.selectable_label(selected, label);
                        if response.clicked() {
                            let id = entry.id.clone();
                            self.select_platform(id);
                        }
                        // 右键菜单：访问 / 编辑 / 删除。
                        response.context_menu(|ui| {
                            let web = if entry.web_url.trim().is_empty() {
                                None
                            } else {
                                Some(entry.web_url.trim().to_string())
                            };
                            if ui
                                .add_enabled(web.is_some(), egui::Button::new("访问"))
                                .clicked()
                            {
                                if let Some(url) = web
                                    && let Err(e) = open_in_browser(&url)
                                {
                                    lock_state(&self.state).transient_message = Some(e.to_string());
                                }
                                ui.close();
                            }
                            if ui.button("编辑").clicked() {
                                let id = entry.id.clone();
                                self.open_edit_dialog(id);
                                ui.close();
                            }
                            if ui.button("删除").clicked() {
                                self.delete_pending = Some(entry.clone());
                                ui.close();
                            }
                        });
                    }
                    if snapshot.platforms.is_empty() {
                        ui.weak("尚未配置平台，点击下方按钮添加。");
                    }
                    // 选中平台的连接信息：仅展示脱敏令牌，字段名加粗。
                    if let Some(selected) = &snapshot.selected {
                        ui.separator();
                        if !selected.web_url.trim().is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong("站点：");
                                ui.weak(&selected.web_url);
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.strong("API：");
                            ui.weak(&selected.base_url);
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.strong("Token：");
                            ui.weak(selected.masked_token());
                        });
                    }
                    // 「添加平台」按钮跟随在平台列表与信息块之后。
                    ui.separator();
                    if ui.button("添加平台").clicked() {
                        self.open_add_dialog();
                    }
                });
                // 底部（左下角）：固定操作区，只保留「设置」入口（三横图标 + 浮出菜单）。
                ui.separator();
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    // 三横图标：不用「设置」文字，也不用 U+2261（≡）——egui 0.37 自带字体
                    // 是否覆盖该码位不可靠，横线由 `Painter::hline` 手绘，任何主题下都清晰。
                    // 固定 `min_size`：菜单开合不得改变按钮尺寸，否则侧栏布局抖动。
                    let response = ui.add(egui::Button::new("").min_size(egui::vec2(30.0, 22.0)));
                    let popup_id = egui::Popup::default_response_id(&response);
                    let menu_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
                    let stroke = egui::Stroke::new(
                        1.5,
                        if response.hovered() || menu_open {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        },
                    );
                    let rect = response.rect;
                    let x_range = (rect.min.x + 6.0)..=(rect.max.x - 6.0);
                    for i in 0..3 {
                        ui.painter().hline(
                            x_range.clone(),
                            rect.center().y - 6.0 + i as f32 * 6.0,
                            stroke,
                        );
                    }
                    // 菜单：状态记在 egui Memory（点图标开/合、点菜单外或 Esc 收起、
                    // 点条目收起），层级 `Order::Foreground`——不铺遮罩、底层照常可点，
                    // 而 toast 的 `Order::Tooltip` 拦截层仍在它之上（提示期间菜单不可点）。
                    egui::Popup::menu(&response)
                        .align(egui::RectAlign::TOP_START)
                        .width(160.0)
                        .show(|ui| {
                            if ui.button("代理设置").clicked() {
                                self.proxy_manager_open = true;
                                self.about_open = false;
                            }
                            if ui.button("关于").clicked() {
                                self.about_open = true;
                                self.proxy_manager_open = false;
                            }
                        });
                    response.on_hover_text("设置");
                });
            });
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui, snapshot: &UiSnapshot) {
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                let platform_name = snapshot
                    .selected
                    .as_ref()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "未选择平台".to_string());
                ui.heading(format!("平台：{platform_name}"));
                ui.separator();
                // 删除进行中禁用刷新：晚到的 `ReposLoaded` 会整表覆盖缓存，
                // 把刚删掉的仓库又拉回来（两边各自单飞，互不重叠）。
                let refresh = ui.add_enabled(
                    snapshot.selected.is_some() && !self.repo_deleting,
                    egui::Button::new("刷新"),
                );
                if refresh.clicked() {
                    {
                        // 旧缓存保留显示，加载完成后替换。
                        let mut st = lock_state(&self.state);
                        st.loading = true;
                        st.transient_message = Some("正在刷新仓库…".to_string());
                    }
                    self.dispatch_refresh();
                }
                if !refresh.enabled() {
                    refresh.on_hover_text("仓库删除进行中，完成后可刷新");
                }
                ui.separator();
                if let Some(msg) = &snapshot.message {
                    ui.add(egui::Label::new(egui::RichText::new(msg).weak()).truncate())
                        .on_hover_text(msg);
                }
            });
        });
    }

    fn draw_central(&mut self, ui: &mut egui::Ui, snapshot: &UiSnapshot) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("仓库列表");
            ui.separator();
            if snapshot.loading && snapshot.repos.is_empty() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("正在加载仓库…");
                });
                return;
            }
            if snapshot.repos.is_empty() {
                ui.weak("暂无仓库缓存：请选择左侧平台并点击刷新加载。");
                return;
            }
            if snapshot.loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("正在刷新仓库列表…（下方为上次拉取的缓存）");
                });
                ui.separator();
            }

            // 搜索与排序：按搜索词过滤快照并按当前单列排序
            let total = snapshot.repos.len();
            let mut filtered: Vec<&RepoSummary> = snapshot
                .repos
                .iter()
                .filter(|r| repo_matches_search(r, &self.repo_search))
                .collect();
            if let Some((col, asc)) = self.repo_sort {
                sort_repo_refs(&mut filtered, col, asc);
            }

            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.repo_search)
                        .hint_text("搜索仓库路径、描述或可见性")
                        .desired_width(260.0),
                );
                if !self.repo_search.is_empty() && ui.button("清除").clicked() {
                    self.repo_search.clear();
                }
                ui.weak(format!("显示 {} / {} 个仓库", filtered.len(), total));
            });
            ui.add_space(4.0);

            if filtered.is_empty() {
                ui.weak("没有匹配的仓库");
                return;
            }

            // 窗口最大化时不截断描述（完整显示，自动折行）。
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            let current_sort = self.repo_sort;
            let header_label = |col: RepoSortColumn, name: &str| -> String {
                match current_sort {
                    Some((c, true)) if c == col => format!("{name} ▲"),
                    Some((c, false)) if c == col => format!("{name} ▼"),
                    _ => name.to_string(),
                }
            };
            let mut sort_clicked = None;

            egui_extras::TableBuilder::new(ui)
                .striped(true)
                // 仓库列：按内容增长，但窗口收窄时不得低于下限（从 280 降到 220），
                // 剩余宽度由描述列吸收；仍可拖拽调整。
                .column(egui_extras::Column::auto().at_least(220.0).resizable(true))
                .column(egui_extras::Column::remainder())
                .column(egui_extras::Column::auto())
                .column(egui_extras::Column::auto())
                // 列标题固定：随滚动保持可见，鼠标移动到表头各列表名显示手势光标，点击表头切换单列排序。
                .header(24.0, |mut header| {
                    let mut render_col = |ui: &mut egui::Ui, col: RepoSortColumn, name: &str| {
                        let text = header_label(col, name);
                        let resp = ui
                            .add(
                                egui::Label::new(egui::RichText::new(text).strong())
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.clicked() {
                            sort_clicked = Some(col);
                        }
                    };
                    header.col(|ui| render_col(ui, RepoSortColumn::Path, "仓库"));
                    header.col(|ui| render_col(ui, RepoSortColumn::Description, "描述"));
                    header.col(|ui| render_col(ui, RepoSortColumn::Visibility, "可见性"));
                    header.col(|ui| render_col(ui, RepoSortColumn::Updated, "最后更新"));
                })
                .body(|mut body| {
                    let supports_mirror = snapshot
                        .selected
                        .as_ref()
                        .map(|p| providers::supports_push_mirrors(p.platform_type))
                        .unwrap_or(false);
                    for repo in filtered {
                        let is_selected = self.editor.open
                            && self.editor.owner == repo.owner
                            && self.editor.name == repo.name;
                        let url = repo.web_url.clone().or_else(|| {
                            snapshot
                                .selected
                                .as_ref()
                                .and_then(|p| p.web_repo_url(&repo.owner, &repo.name))
                        });
                        body.row(24.0, |mut row| {
                            row.col(|ui| {
                                let name_response = ui
                                    .selectable_label(is_selected, &repo.full_name)
                                    .on_hover_ui(|ui| {
                                        render_repo_tooltip_card(
                                            ui,
                                            repo,
                                            supports_mirror,
                                            url.as_deref(),
                                        );
                                    });
                                if name_response.clicked() {
                                    let repo = repo.clone();
                                    self.on_repo_selected(&repo);
                                }
                                // 右键菜单：访问（浏览器）/ 编辑（弹窗）/ 删除（二次确认后走 API）。
                                name_response.context_menu(|ui| {
                                    if ui
                                        .add_enabled(url.is_some(), egui::Button::new("访问"))
                                        .clicked()
                                    {
                                        if let Some(url) = &url
                                            && let Err(e) = open_in_browser(url)
                                        {
                                            lock_state(&self.state).transient_message =
                                                Some(e.to_string());
                                        }
                                        ui.close();
                                    }
                                    if ui.button("编辑").clicked() {
                                        // 选中并预填右侧编辑器草稿，再打开弹窗。
                                        let repo = repo.clone();
                                        self.mirror_targets.clear();
                                        self.mirror_matched.clear();
                                        self.on_repo_selected(&repo);
                                        self.repo_edit_modal = Some(RepoEditModal {
                                            owner: repo.owner.clone(),
                                            name: repo.name.clone(),
                                            source_path: mirror_source_path(&repo),
                                            description: self.editor.description.clone(),
                                            homepage: self.editor.website.clone(),
                                            private: self.editor.private,
                                            active_tab: RepoEditTab::Info,
                                        });
                                        // 支持推送镜像的平台预加载列表（内部再按能力探测短路）。
                                        let owner = repo.owner.clone();
                                        let repo_path = mirror_source_path(&repo);
                                        self.dispatch_list_mirrors(owner, repo_path);
                                        ui.close();
                                    }
                                    // 「删除」固定排在「编辑」下方，且**只打开二次确认窗**：
                                    // 远端仓库删除不可逆，请求必须由确认窗里的「确认删除」发出，
                                    // 后续改动不要把 DELETE 提到这里（刷新进行中先禁用入口）。
                                    let delete_enabled = !snapshot.loading && !self.repo_deleting;
                                    let delete_response = ui
                                        .add_enabled(delete_enabled, egui::Button::new("删除"))
                                        .on_disabled_hover_text("仓库删除/刷新进行中");
                                    if delete_response.clicked() {
                                        self.repo_delete_pending = Some(RepoDeletePending {
                                            owner: repo.owner.clone(),
                                            name: repo.name.clone(),
                                            full_name: repo.full_name.clone(),
                                        });
                                        ui.close();
                                    }
                                });
                            });
                            // 描述列：默认截断 30 字符（... 结尾）+ 悬停完整内容（多行）；
                            // 最大化时不截断（完整显示，自动折行）。
                            let desc_full = repo.description.clone().unwrap_or_default();
                            if desc_full.is_empty() {
                                row.col(|ui| {
                                    ui.weak("");
                                });
                            } else if maximized {
                                row.col(|ui| {
                                    let desc_response = ui.add(egui::Label::new(&desc_full).wrap());
                                    desc_response.on_hover_text(desc_full.clone());
                                });
                            } else {
                                row.col(|ui| {
                                    let desc_response = ui.add(
                                        egui::Label::new(truncate_chars(&desc_full, 30))
                                            .sense(egui::Sense::hover()),
                                    );
                                    desc_response.on_hover_text(desc_full);
                                });
                            }
                            row.col(|ui| {
                                ui.weak(if repo.private { "私有" } else { "公开" });
                            });
                            row.col(|ui| {
                                // 最后更新：单行完整显示（不折行），auto 列宽随之撑开。
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                ui.weak(repo.updated_at.clone().unwrap_or_default());
                            });
                        });
                    }
                });
            if let Some(col) = sort_clicked {
                self.repo_sort = toggle_repo_sort(self.repo_sort, col);
            }
        });
    }

    fn draw_editor(&mut self, ui: &mut egui::Ui, snapshot: &UiSnapshot) {
        egui::Panel::right("repo_editor")
            .resizable(true)
            .default_size(360.0)
            .show(ui, |ui| {
                ui.heading(format!(
                    "仓库详情：{}/{}",
                    self.editor.owner, self.editor.name
                ));
                ui.separator();
                egui::Grid::new("editor_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Description");
                        ui.add(
                            egui::TextEdit::multiline(&mut self.editor.description)
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();
                        ui.label("Homepage");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.editor.website)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();
                        ui.label("可见性");
                        ui.checkbox(&mut self.editor.private, "Private");
                        ui.end_row();
                    });

                ui.separator();
                ui.heading("镜像 / 同步目标");
                egui::Grid::new("sync_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("目标平台");
                        egui::ComboBox::from_id_salt("target_platform_combo")
                            .selected_text(
                                snapshot
                                    .platforms
                                    .iter()
                                    .find(|p| {
                                        Some(p.id.as_str())
                                            == self.editor.target_platform_id.as_deref()
                                    })
                                    .map(|p| p.name.clone())
                                    .unwrap_or_else(|| "未选择".to_string()),
                            )
                            .show_ui(ui, |ui| {
                                for p in &snapshot.platforms {
                                    if Some(p.id.as_str()) == snapshot.selected_id.as_deref() {
                                        continue; // 目标不能是当前源平台
                                    }
                                    ui.selectable_value(
                                        &mut self.editor.target_platform_id,
                                        Some(p.id.clone()),
                                        format!("{} ({})", p.name, p.platform_type.display_name()),
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label("Target Owner");
                        ui.text_edit_singleline(&mut self.editor.target_owner);
                        ui.end_row();
                        ui.label("Target Repo");
                        ui.text_edit_singleline(&mut self.editor.target_repo);
                        ui.end_row();
                    });
                ui.checkbox(
                    &mut self.editor.auto_create,
                    "Auto-create target repo if missing",
                );
                ui.add_enabled(
                    self.editor.auto_create,
                    egui::Checkbox::new(&mut self.editor.target_private, "自动创建时设为私有"),
                );

                ui.separator();
                ui.horizontal(|ui| {
                    let can_apply =
                        self.editor.target_platform_id.is_some() && !self.apply_in_progress;
                    if ui
                        .add_enabled(
                            self.editor.target_platform_id.is_some() && !self.apply_in_progress,
                            egui::Button::new("Validate / Create Targets"),
                        )
                        .clicked()
                    {
                        self.dispatch_validate_targets();
                    }
                    if ui
                        .add_enabled(can_apply, egui::Button::new("Apply Settings"))
                        .clicked()
                    {
                        self.dispatch_apply();
                    }
                    if self.apply_in_progress {
                        ui.spinner();
                    }
                });
            });
    }

    fn draw_platform_dialog(&mut self, ui: &mut egui::Ui) {
        let Some(mode) = self.dialog.clone() else {
            return;
        };
        let title = match &mode {
            PlatformDialog::Add => "添加平台",
            PlatformDialog::Edit { .. } => "编辑平台",
        };
        let mut cancel = false;
        // egui Modal：自带居中锚点与 backdrop（半透明遮罩 + 拦截底层点击），无需手写遮罩。
        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new(format!(
            "platform_dialog_{}",
            match &mode {
                PlatformDialog::Add => "add".to_string(),
                PlatformDialog::Edit { platform_id } => platform_id.clone(),
            }
        )))
        .backdrop_color(egui::Color32::from_black_alpha(110));
        let response = modal.show(ui.ctx(), |ui| {
            ui.set_min_width(400.0);
            ui.heading(title);
            ui.separator();
            egui::Grid::new("add_platform_fields")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("名称");
                    ui.text_edit_singleline(&mut self.add_form.name);
                    ui.end_row();
                    ui.label("平台类型");
                    if matches!(mode, PlatformDialog::Edit { .. }) {
                        // 编辑模式类型只读：改类型会与既有 URL/令牌语义冲突，需删除重建。
                        ui.weak(self.add_form.platform_type.display_name());
                    } else {
                        egui::ComboBox::from_id_salt("add_platform_type_combo")
                            .selected_text(self.add_form.platform_type.display_name())
                            .show_ui(ui, |ui| {
                                for t in PlatformType::ALL {
                                    let resp = ui.selectable_value(
                                        &mut self.add_form.platform_type,
                                        t,
                                        t.display_name(),
                                    );
                                    if resp.clicked() {
                                        // 有官方基址的类型（如 GitHub）：基址为空或仍为官方默认时自动补全，
                                        // 不覆盖用户已输入的自定义地址。
                                        if let Some(base) = official_api_base(t) {
                                            let current = self.add_form.base_url.trim();
                                            if current.is_empty() || is_known_official_base(current)
                                            {
                                                self.add_form.base_url = base.to_string();
                                            }
                                        }
                                        // 同理补全官方站点访问地址。
                                        if let Some(web) = official_web_url(t) {
                                            let current = self.add_form.web_url.trim();
                                            if current.is_empty()
                                                || current == "https://github.com"
                                                || current == "https://atomgit.com"
                                            {
                                                self.add_form.web_url = web.to_string();
                                            }
                                        }
                                    }
                                }
                            });
                    }
                    ui.end_row();
                    ui.label("访问地址");
                    let web_hint = official_web_url(self.add_form.platform_type)
                        .unwrap_or("https://git.example.com");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.add_form.web_url).hint_text(web_hint),
                    );
                    ui.end_row();
                    ui.label("API 基址");
                    let hint = official_api_base(self.add_form.platform_type)
                        .unwrap_or("https://git.example.com/api/v1");
                    ui.add(egui::TextEdit::singleline(&mut self.add_form.base_url).hint_text(hint));
                    ui.end_row();
                    ui.label("用户名");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.add_form.username)
                            .hint_text("用于 https://username:token@host 克隆凭据，可留空"),
                    );
                    ui.end_row();
                    // 团队前缀是 Codeup 专有层级（仓库真实路径首段）：镜像目标路径与建仓
                    // 都以它补全，其他平台没有这一层，故按类型条件显示（同网页令牌）。
                    if self.add_form.platform_type == PlatformType::Codeup {
                        ui.label("团队前缀");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_form.team_prefix)
                                .hint_text("镜像/建仓路径前缀，例：jetsung"),
                        );
                        ui.end_row();
                    }
                    ui.label("令牌");
                    ui.add(egui::TextEdit::singleline(&mut self.add_form.token).password(true));
                    ui.end_row();
                    if self.add_form.platform_type == PlatformType::AtomGit {
                        ui.label("网页令牌");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_form.web_token)
                                .password(true)
                                .hint_text("网页端内部 API 的登录态；F12 从 web-api 请求头复制"),
                        );
                        ui.end_row();
                    }
                    ui.label("代理");
                    let proxy_names: Vec<(String, String)> = lock_state(&self.state)
                        .config
                        .proxies
                        .iter()
                        .map(|p| (p.id.clone(), p.name.clone()))
                        .collect();
                    egui::ComboBox::from_id_salt("platform_proxy_combo")
                        .selected_text(match &self.add_form.proxy_id {
                            Some(id) => proxy_names
                                .iter()
                                .find(|(pid, _)| pid == id)
                                .map(|(_, n)| n.clone())
                                .unwrap_or_else(|| "直连".to_string()),
                            None => "直连".to_string(),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.add_form.proxy_id, None, "直连");
                            for (pid, pname) in &proxy_names {
                                ui.selectable_value(
                                    &mut self.add_form.proxy_id,
                                    Some(pid.clone()),
                                    pname.clone(),
                                );
                            }
                        });
                    ui.end_row();
                });
            if let Some(msg) = &self.form_message {
                ui.separator();
                ui.colored_label(egui::Color32::from_rgb(200, 60, 20), format!("⚠ {msg}"));
            }
            ui.separator();
            // 操作按钮整体水平居中：先在行首填充左侧空白，把按钮推向弹窗中线。
            ui.horizontal(|ui| {
                let pad_btn = ui.style().spacing.button_padding;
                let w_save = text_width(ui, "保存") + pad_btn.x * 2.0;
                let w_cancel = text_width(ui, "取消") + pad_btn.x * 2.0;
                let buttons_w = w_save + w_cancel + ui.style().spacing.item_spacing.x;
                let pad = ((ui.available_width() - buttons_w) / 2.0).max(0.0);
                ui.allocate_exact_size(egui::vec2(pad, 0.0), egui::Sense::hover());
                if ui.button("保存").clicked() {
                    self.save_platform_dialog();
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
            });
        });
        // 背景点击/Esc 不自动关闭（避免误触丢失输入）；仅“保存/取消”按钮关闭。
        let _ = response;
        if cancel {
            self.dialog = None;
            self.form_message = None;
            self.add_form = AddPlatformForm::default();
        }
    }

    /// 删除平台确认窗。
    fn draw_delete_confirm(&mut self, ui: &mut egui::Ui) {
        let Some(entry) = self.delete_pending.clone() else {
            return;
        };
        let mut confirmed = false;
        let mut close = false;
        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new(format!("delete_confirm_{}", entry.id)))
            .backdrop_color(egui::Color32::from_black_alpha(110));
        let response = modal.show(ui.ctx(), |ui| {
            ui.set_min_width(340.0);
            ui.heading("删除平台");
            ui.separator();
            ui.label(format!(
                "确定删除平台 \"{}\"（{}）吗？",
                entry.name,
                entry.platform_type.display_name()
            ));
            ui.weak("其作为源或目标的仓库映射将一并删除。");
            ui.separator();
            ui.horizontal(|ui| {
                let pad_btn = ui.style().spacing.button_padding;
                let w_yes = text_width(ui, "确认删除") + pad_btn.x * 2.0;
                let w_no = text_width(ui, "取消") + pad_btn.x * 2.0;
                let buttons_w = w_yes + w_no + ui.style().spacing.item_spacing.x;
                let pad = ((ui.available_width() - buttons_w) / 2.0).max(0.0);
                ui.allocate_exact_size(egui::vec2(pad, 0.0), egui::Sense::hover());
                if ui.button("确认删除").clicked() {
                    self.confirm_delete_platform();
                    confirmed = true;
                }
                if ui.button("取消").clicked() {
                    close = true;
                }
            });
        });
        let _ = response;
        if confirmed || close {
            self.delete_pending = None;
        }
    }

    /// 「删除远端仓库」确认窗（仓库行右键「删除」→ 本窗 → 「确认删除」才发 DELETE）。
    ///
    /// 破坏性操作的二次确认是硬要求：菜单项只置草稿、不触网，只有这里的「确认删除」派发请求。
    /// 与平台删除窗同款 Modal 范式（背景点击与 Esc 不关闭，关闭只经窗内按钮）。
    fn draw_repo_delete_confirm(&mut self, ui: &mut egui::Ui) {
        let Some(draft) = self.repo_delete_pending.clone() else {
            return;
        };
        // 文案里的平台名/类型取自当前选中平台（Modal 的 backdrop 已冻结底层，绘制期间不会变）。
        let (platform_name, is_gitlab, group_url) = {
            let st = lock_state(&self.state);
            let Some(entry) = st.selected_platform() else {
                return;
            };
            (
                entry.name.clone(),
                entry.platform_type == crate::models::PlatformType::GitLab,
                // CNB 的删除受组织「危险操作」管控，附设置页供一键跳转。
                entry.group_control_url(&draft.owner),
            )
        };
        let mut close = false;
        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new(format!(
            "repo_delete_confirm_{}",
            draft.full_name
        )))
        .backdrop_color(egui::Color32::from_black_alpha(110));
        let response = modal.show(ui.ctx(), |ui| {
            ui.set_min_width(360.0);
            ui.set_max_width(360.0);
            ui.label(egui::RichText::new("删除仓库").heading().strong());
            ui.separator();
            ui.label(format!(
                "确定删除 {} 上的仓库 {} 吗？",
                platform_name, draft.full_name
            ));
            ui.weak("仓库及其提交历史将被销毁，本应用无法恢复。");
            if is_gitlab {
                ui.weak("GitLab 会先把项目放入回收站，在彻底删除前仍可由管理员在该平台上恢复。");
            }
            // CNB 把「通过 Open API 删除组织下资源」列为危险操作、默认关闭，
            // 未开启时删除必然被平台拒绝——多给一行说明与一键跳转，省得用户对着错误文案猜。
            if let Some(url) = &group_url {
                ui.weak(
                    "若删除被拒：CNB 的组织默认关闭「危险操作 → 允许通过 Open API 删除组织下资源」，需先在组织管控中开启后再试。",
                );
                if ui.button("前往组织管控设置").clicked()
                    && let Err(e) = open_in_browser(url)
                {
                    lock_state(&self.state).transient_message = Some(e.to_string());
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                let pad_btn = ui.style().spacing.button_padding;
                let w_yes = text_width(ui, "确认删除") + pad_btn.x * 2.0;
                let w_no = text_width(ui, "取消") + pad_btn.x * 2.0;
                let buttons_w = w_yes + w_no + ui.style().spacing.item_spacing.x;
                let pad = ((ui.available_width() - buttons_w) / 2.0).max(0.0);
                ui.allocate_exact_size(egui::vec2(pad, 0.0), egui::Sense::hover());
                if ui
                    .add(egui::Button::new(
                        egui::RichText::new("确认删除").color(MIRROR_REMOVE_FG),
                    ))
                    .clicked()
                {
                    // 派发后立即关窗：执行中的反馈交给 sticky toast，失败由 `Error` 事件补提示。
                    self.dispatch_delete_repo(draft.owner.clone(), draft.name.clone());
                    close = true;
                }
                if ui.button("取消").clicked() {
                    close = true;
                }
            });
        });
        let _ = response;
        if close {
            self.repo_delete_pending = None;
        }
    }

    /// 「创建目标仓库」确认窗：镜像区「创建」检测到目标仓库不存在后打开，
    /// 在此选择新仓库可见性（默认公开）并确认建仓。
    fn draw_create_target_confirm(&mut self, ui: &mut egui::Ui) {
        let Some(draft) = self.create_target_confirm.clone() else {
            return;
        };
        let mut confirmed = false;
        let mut close = false;
        // 窗体内唯一可编辑项：可见性（每帧回写，避免输入丢失）。
        let mut private = draft.private;
        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new(format!("create_target_{}", draft.entry.id)))
            .backdrop_color(egui::Color32::from_black_alpha(110));
        let response = modal.show(ui.ctx(), |ui| {
            ui.set_min_width(360.0);
            ui.set_max_width(360.0);
            ui.label(egui::RichText::new("创建目标仓库").heading().strong());
            ui.separator();
            // 字段名加粗、取值常规字重（同行两段字重，故用 LayoutJob 拼接）。
            ui.label(field_job(ui, "目标平台", &draft.entry.name));
            ui.label(field_job(
                ui,
                "平台类型",
                draft.entry.platform_type.display_name(),
            ));
            let (shown_owner, shown_repo) = split_repo_path(&draft.path, &draft.entry.username);
            ui.label(field_job(
                ui,
                "仓库路径",
                &format!("{shown_owner}/{shown_repo}"),
            ));
            ui.horizontal(|ui| {
                ui.strong("仓库可见性：");
                ui.selectable_value(&mut private, false, "公开");
                ui.selectable_value(&mut private, true, "私有");
            });
            ui.separator();
            ui.horizontal(|ui| {
                let pad_btn = ui.style().spacing.button_padding;
                let w_yes = text_width(ui, "创建") + pad_btn.x * 2.0;
                let w_no = text_width(ui, "取消") + pad_btn.x * 2.0;
                let buttons_w = w_yes + w_no + ui.style().spacing.item_spacing.x;
                let pad = ((ui.available_width() - buttons_w) / 2.0).max(0.0);
                ui.allocate_exact_size(egui::vec2(pad, 0.0), egui::Sense::hover());
                if ui.button("创建").clicked() {
                    confirmed = true;
                }
                if ui.button("取消").clicked() {
                    close = true;
                }
            });
        });
        let _ = response;
        if confirmed {
            self.dispatch_create_target_repo(draft.entry, draft.path, private, draft.description);
            self.create_target_confirm = None;
        } else if close {
            self.create_target_confirm = None;
        } else if let Some(cur) = &mut self.create_target_confirm {
            cur.private = private;
        }
    }

    /// 拉取 AtomGit 仓库的推送镜像列表（编辑弹窗展示用）。
    fn dispatch_list_mirrors(&mut self, owner: String, repo_path: String) {
        let (entry, proxies) = {
            let st = lock_state(&self.state);
            let Some(entry) = st.selected_platform().cloned() else {
                return;
            };
            (entry, st.config.proxies.clone())
        };
        // 能力探测替代 AtomGit 硬门控：支持的平台才拉取镜像列表。
        if !crate::providers::supports_push_mirrors(entry.platform_type) {
            return;
        }
        self.push_mirrors = None;
        self.push_mirrors_loading = true;
        let provider = match crate::providers::for_entry(&entry, &proxies) {
            Ok(p) => p,
            Err(e) => {
                self.push_mirrors_loading = false;
                self.show_toast(format!("加载推送镜像失败：{e}"), true);
                return;
            }
        };
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let mirrors =
                rate_limited!(&tx, || provider.list_push_mirrors(&owner, &repo_path)).await;
            let _ = tx.send(AppEvent::MirrorsLoaded {
                owner,
                repo_path,
                mirrors: mirrors.unwrap_or_default(),
            });
        });
    }

    /// 编辑弹窗「保存」：推送元数据到源平台，成功后拉取该仓库最新详情同步列表。
    fn dispatch_repo_save(&mut self, state: RepoEditModal) {
        let (entry, proxies, editor_matches) = {
            let st = lock_state(&self.state);
            let Some(entry) = st.selected_platform().cloned() else {
                return;
            };
            let editor_matches = self.editor.open
                && self.editor.owner == state.owner
                && self.editor.name == state.name;
            (entry, st.config.proxies.clone(), editor_matches)
        };
        // 乐观更新右侧编辑器草稿（拉取结果随后覆盖）。
        if editor_matches {
            self.editor.description = state.description.clone();
            self.editor.website = state.homepage.clone();
            self.editor.private = state.private;
        }
        let meta = RepoMetadataUpdate {
            description: Some(state.description.clone()),
            // 主页：空值即清空（用户意图明确）。
            website: if state.homepage.is_empty() {
                None
            } else {
                Some(state.homepage.clone())
            },
            private: state.private,
        };
        {
            let mut st = lock_state(&self.state);
            st.transient_message = Some("正在更新到平台…".to_string());
        }
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let result = match providers::for_entry(&entry, &proxies) {
                Ok(provider) => {
                    let update = rate_limited!(&tx, || provider.update_repo_metadata(
                        &state.owner,
                        &state.name,
                        meta.clone()
                    ))
                    .await;
                    if let Err(e) = update {
                        Err(anyhow::anyhow!("推送元数据失败：{e}"))
                    } else {
                        rate_limited!(&tx, || provider.get_repo_details(&state.owner, &state.name))
                            .await
                    }
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(details) => {
                    let _ = tx.send(AppEvent::RepoUpdated {
                        platform_id: entry.id.clone(),
                        details,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!(
                        "更新仓库 {}/{} 失败：{}",
                        state.owner, state.name, e
                    )));
                }
            }
        });
    }

    /// 派发「删除远端仓库」任务（确认窗「确认删除」调用）。
    ///
    /// 与镜像增删同款互斥：`repo_deleting` 为真时直接返回，因此确认窗关闭前重复点击
    /// 不会发出第二条 DELETE；执行期间用 sticky toast 顶住底层交互，
    /// 成功走 `RepoDeleted`、失败走 `Error`——两条出口都负责复位该标记（见事件处理）。
    fn dispatch_delete_repo(&mut self, owner: String, name: String) {
        if self.repo_deleting {
            return;
        }
        let (entry, proxies) = {
            let st = lock_state(&self.state);
            let Some(entry) = st.selected_platform().cloned() else {
                return;
            };
            (entry, st.config.proxies.clone())
        };
        self.repo_deleting = true;
        self.show_toast_sticky(format!("正在删除仓库 {owner}/{name} …"));
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let result = match providers::for_entry(&entry, &proxies) {
                Ok(provider) => rate_limited!(&tx, || provider.delete_repo(&owner, &name)).await,
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => {
                    let _ = tx.send(AppEvent::RepoDeleted {
                        platform_id: entry.id.clone(),
                        owner,
                        name,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!(
                        "删除仓库 {owner}/{name} 失败：{e}"
                    )));
                }
            }
        });
    }

    /// 「添加/移除」的前置条件：已选中源平台（AtomGit 还需填了网页令牌）。
    /// 返回 (源平台条目, 代理 URL)；不满足时 `Err` 携带可直接显示的中文原因。
    fn mirror_write_context(
        &self,
    ) -> Result<(crate::models::PlatformEntry, Option<String>), String> {
        let st = lock_state(&self.state);
        let Some(entry) = st.selected_platform().cloned() else {
            return Err("请先在左侧选择源平台".to_string());
        };
        let proxy_url = entry.proxy_id.as_deref().and_then(|id| {
            st.config
                .proxies
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.url.clone())
        });
        // 网页令牌是 AtomGit 网页端内部 API 的登录态（镜像创建/删除用），
        // 其他平台走标准 API token，无此要求。
        if entry.platform_type == PlatformType::AtomGit && entry.web_token.trim().is_empty() {
            return Err("需先在编辑平台中填写「网页令牌」（浏览器 F12 复制）".to_string());
        }
        Ok((entry, proxy_url))
    }

    /// 当前已加载的推送镜像条数（列表未加载时为 0，此时「添加」按钮本就禁用）。
    fn mirror_count(&self) -> usize {
        self.push_mirrors.as_ref().map(Vec::len).unwrap_or(0)
    }

    /// 源仓库是否已有指向该平台的推送镜像：`mirror_matched` 是列表加载时的匹配结果，
    /// 这里再按 `parse_target` 复核一次主机名与归属路径，作为发起请求前的最后一道防线
    /// （平台的每分钟创建额度很紧，重复创建既白占额度又会被拒）。
    /// 弹窗内列表尚未加载（或加载失败）时改用仓库缓存里该仓库的 `push_mirrors` 快照兜底。
    fn mirror_exists_for(&self, target: &crate::models::PlatformEntry, path: &str) -> bool {
        if self.mirror_matched.contains_key(&target.id) {
            return true;
        }
        let host = target.git_host();
        let user = target.username.as_str();
        let prefix = target.team_prefix.trim().trim_matches('/');
        let norm_path = normalize_codeup_target_path(target, path, user);
        let path = norm_path.trim().trim_end_matches('/');
        let hit = |m: &crate::models::PushMirrorInfo| {
            m.parse_target()
                .map(|(mirror_host, target_path)| {
                    if mirror_host != host {
                        return false;
                    }
                    let norm_target = normalize_codeup_target_path(target, &target_path, user);
                    norm_target == path
                        || (!user.is_empty()
                            && (target_path.split('/').next() == Some(user)
                                || target_path.split('/').nth(1) == Some(user)))
                        || (!prefix.is_empty() && target_path.split('/').next() == Some(prefix))
                })
                .unwrap_or(false)
        };
        if self.push_mirrors.iter().flatten().any(hit) {
            return true;
        }
        let Some(modal) = self.repo_edit_modal.as_ref() else {
            return false;
        };
        let st = lock_state(&self.state);
        let Some(pid) = st.selected_platform_id.as_ref() else {
            return false;
        };
        st.repos_cache
            .get(pid)
            .into_iter()
            .flatten()
            .find(|r| r.owner == modal.owner && r.name == modal.name)
            .into_iter()
            .flat_map(|r| r.push_mirrors.iter())
            .any(hit)
    }

    /// 「添加」：只在源仓库为该目标平台创建一条推送镜像，完成后刷新列表。
    fn dispatch_add_mirror(
        &mut self,
        target: crate::models::PlatformEntry,
        path: String,
        source_owner: String,
        source_repo: String,
    ) {
        if self.mirror_applying || path.trim().is_empty() {
            return;
        }
        if self.mirror_exists_for(&target, path.trim().trim_end_matches('/')) {
            self.show_toast(
                format!("{} 的推送镜像已存在，无需重复创建", target.name),
                false,
            );
            return;
        }
        let (entry, _proxy_url) = match self.mirror_write_context() {
            Ok(ctx) => ctx,
            Err(reason) => {
                self.show_toast(reason, true);
                return;
            }
        };
        // 总量上限是 AtomGit 平台侧规则（单仓同时最多 5 条推送镜像），其他平台不适用。
        if entry.platform_type == PlatformType::AtomGit
            && self.mirror_count() >= crate::providers::atomgit::MIRROR_TOTAL_LIMIT
        {
            self.show_toast(
                format!(
                    "已达平台上限：单个仓库最多 {} 条推送镜像，请先移除一条再添加",
                    crate::providers::atomgit::MIRROR_TOTAL_LIMIT
                ),
                true,
            );
            return;
        }
        if let Some(reason) = mirror_target_credentials_error(&target) {
            self.show_toast(reason, true);
            return;
        }
        let mirror_url = format!(
            "https://{}:{}@{}/{}.git",
            target.username,
            target.token,
            target.git_host(),
            path.trim().trim_end_matches('/')
        );
        // 目标平台未配网页令牌时按强制推送镜像处理（与原批量流程一致）；
        // 该概念只对 AtomGit/GitLab 有意义，Gitea/Forgejo 恒按提交同步、忽略此参数。
        let force = target.web_token.trim().is_empty();
        let proxies = lock_state(&self.state).config.proxies.clone();
        let provider = match crate::providers::for_entry(&entry, &proxies) {
            Ok(p) => p,
            Err(e) => {
                self.show_toast(format!("创建推送镜像失败：{e}"), true);
                return;
            }
        };
        let tx = self.tx.clone();
        let target_name = target.name.clone();
        self.mirror_applying = true;
        self.show_toast_sticky(format!("正在为 {target_name} 创建推送镜像…"));
        self.runtime.spawn(async move {
            let added = rate_limited!(&tx, || provider.add_push_mirror(
                &source_owner,
                &source_repo,
                &mirror_url,
                force,
            ))
            .await;
            let mirrors = rate_limited!(&tx, || provider
                .list_push_mirrors(&source_owner, &source_repo))
            .await
            .unwrap_or_default();
            let _ = tx.send(AppEvent::MirrorsLoaded {
                owner: source_owner,
                repo_path: source_repo,
                mirrors,
            });
            match added {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Notice(format!("已添加 {target_name} 的推送镜像")));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!("创建 {target_name} 镜像失败：{e}")));
                }
            }
        });
    }

    /// 「移除」：只删除该目标平台对应的那条镜像记录，完成后刷新列表。
    /// `mirror_ref` 为已加载列表时记录的删除标识：Gitea/Forgejo 为 `remote_name`，
    /// AtomGit/GitLab 为数字 id 字符串（trait 统一签名 `delete_push_mirror(mirror_ref: &str)`）。
    fn dispatch_remove_mirror(
        &mut self,
        target: crate::models::PlatformEntry,
        mirror_ref: String,
        source_owner: String,
        source_repo: String,
    ) {
        if self.mirror_applying {
            return;
        }
        let (entry, _proxy_url) = match self.mirror_write_context() {
            Ok(ctx) => ctx,
            Err(reason) => {
                self.show_toast(reason, true);
                return;
            }
        };
        let proxies = lock_state(&self.state).config.proxies.clone();
        let provider = match crate::providers::for_entry(&entry, &proxies) {
            Ok(p) => p,
            Err(e) => {
                self.show_toast(format!("移除推送镜像失败：{e}"), true);
                return;
            }
        };
        let tx = self.tx.clone();
        let target_name = target.name.clone();
        self.mirror_applying = true;
        self.show_toast_sticky(format!("正在移除 {target_name} 的推送镜像…"));
        self.runtime.spawn(async move {
            let removed = rate_limited!(&tx, || provider.delete_push_mirror(
                &source_owner,
                &source_repo,
                mirror_ref.as_str()
            ))
            .await;
            let mirrors = rate_limited!(&tx, || provider
                .list_push_mirrors(&source_owner, &source_repo))
            .await
            .unwrap_or_default();
            let _ = tx.send(AppEvent::MirrorsLoaded {
                owner: source_owner,
                repo_path: source_repo,
                mirrors,
            });
            match removed {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Notice(format!("已移除 {target_name} 的推送镜像")));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!("删除 {target_name} 镜像失败：{e}")));
                }
            }
        });
    }

    /// 检测目标平台仓库是否存在（镜像区「创建」按钮的第一步）：
    /// 不存在时打开可见性确认窗，已存在时仅提示且不创建。
    /// `description` 为源仓库描述（创建时随建仓载荷写入新仓库）。
    fn dispatch_check_target_repo(
        &mut self,
        target_entry: crate::models::PlatformEntry,
        path: String,
        description: String,
    ) {
        let path = normalize_codeup_target_path(&target_entry, &path, &target_entry.username);
        let (owner, repo_name) = split_repo_path(&path, &target_entry.username);
        self.show_toast_sticky(format!(
            "正在检测 {} 的仓库 {}/{}…",
            target_entry.name, owner, repo_name
        ));
        let proxies = {
            let st = lock_state(&self.state);
            let target_proxy: Option<crate::models::ProxyEntry> = target_entry
                .proxy_id
                .as_deref()
                .and_then(|id| st.config.proxies.iter().find(|p| p.id == id).cloned());
            target_proxy.map(|p| vec![p]).unwrap_or_default()
        };
        let provider = match crate::providers::for_entry(&target_entry, &proxies) {
            Ok(p) => p,
            Err(e) => {
                lock_state(&self.state).transient_message = Some(e.to_string());
                return;
            }
        };
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            match rate_limited!(&tx, || provider.repo_exists(&owner, &repo_name)).await {
                Ok(exists) => {
                    let _ = tx.send(AppEvent::TargetRepoChecked {
                        entry: target_entry,
                        path,
                        exists,
                        description,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!(
                        "检测仓库 {}/{} 是否存在失败：{e}",
                        owner, repo_name
                    )));
                }
            }
        });
    }

    /// 在目标平台创建仓库（确认窗「创建」；owner/repo 从目标路径拆分）。
    /// 建仓载荷必须携带源仓库描述（与源仓库保持一致）；
    /// 仅建仓，不设置推送镜像——镜像同步统一经底部「保存」按勾选状态 diff 执行。
    fn dispatch_create_target_repo(
        &mut self,
        target_entry: crate::models::PlatformEntry,
        path: String,
        private: bool,
        description: String,
    ) {
        let path = normalize_codeup_target_path(&target_entry, &path, &target_entry.username);
        let (owner, repo_name) = split_repo_path(&path, &target_entry.username);
        let proxies = {
            let st = lock_state(&self.state);
            let target_proxy: Option<crate::models::ProxyEntry> = target_entry
                .proxy_id
                .as_deref()
                .and_then(|id| st.config.proxies.iter().find(|p| p.id == id).cloned());
            target_proxy.map(|p| vec![p]).unwrap_or_default()
        };
        self.show_toast_sticky(format!(
            "正在在 {} 创建仓库 {}/{}…",
            target_entry.name, owner, repo_name
        ));
        let provider = match crate::providers::for_entry(&target_entry, &proxies) {
            Ok(p) => p,
            Err(e) => {
                lock_state(&self.state).transient_message = Some(e.to_string());
                return;
            }
        };
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            match rate_limited!(&tx, || provider.create_repo(
                &owner,
                &repo_name,
                private,
                &description
            ))
            .await
            {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Notice(format!(
                        "已在 {} 创建仓库 {}/{}",
                        target_entry.name, owner, repo_name
                    )));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error(format!(
                        "在 {} 创建仓库失败：{e}",
                        target_entry.name
                    )));
                }
            }
        });
    }

    /// 仓库信息编辑弹窗：描述/主页/可见性（保存直接推送上游并同步列表）；
    /// AtomGit 平台含推送镜像区（表格行内「添加/移除」即时执行）。
    fn draw_repo_edit_modal(&mut self, ui: &mut egui::Ui) {
        let Some(mut state) = self.repo_edit_modal.clone() else {
            return;
        };
        let mut saved = false;
        let mut close = false;
        // 注意：state 为每帧副本，show 结束后必须回写，否则输入在下一帧被旧副本覆盖。
        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new(format!("repo_edit_{}", state.name)))
            .backdrop_color(egui::Color32::from_black_alpha(110));
        let response = modal.show(ui.ctx(), |ui| {
            // 宽度固定：勾选行的输入框/下拉框不得把弹窗逐次撑宽（表格列宽恒定）。
            ui.set_min_width(640.0);
            ui.set_max_width(640.0);
            // 标题行：标题 + 关闭按钮（两个标签页均可关闭）。
            ui.horizontal(|ui| {
                ui.with_layout(
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new(format!("编辑仓库：{}", state.name))
                                .heading()
                                .strong(),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(egui::RichText::new("✕").strong())
                        .on_hover_text("关闭")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
            ui.separator();

            // 源仓库网页地址（标签页行「访问」的两种页签目标都由它推导）。
            let repo_url = lock_state(&self.state)
                .selected_platform()
                .and_then(|p| p.web_repo_url(&state.owner, &state.source_path))
                .or_else(|| {
                    let st = lock_state(&self.state);
                    let pid = st.selected_platform_id.clone()?;
                    st.repos_cache
                        .get(&pid)
                        .and_then(|repos| {
                            repos
                                .iter()
                                .find(|r| {
                                    r.owner == state.owner
                                        && (r.path == state.source_path
                                            || r.name == state.source_path)
                                })
                                .and_then(|r| r.web_url.clone())
                        })
                });

            // 镜像设置页地址与支持判定（从镜像页签分支提前到共享区，供标签页行「访问」使用）；
            // 仅支持推送镜像的平台存在该页面。
            let mirror_entry = lock_state(&self.state)
                .selected_platform()
                .filter(|p| crate::providers::supports_push_mirrors(p.platform_type))
                .cloned();
            // 不支持推送镜像的源平台没有镜像页签（连同其「暂不支持」占位一并隐藏），
            // 残留的 Mirror 状态要落回信息页签，否则会显示无页签选中的空内容。
            if mirror_entry.is_none() && state.active_tab == RepoEditTab::Mirror {
                state.active_tab = RepoEditTab::Info;
            }
            let mirror_page_url = mirror_entry.as_ref().and_then(|entry| {
                // 平台特定后缀：AtomGit `/setting/mirror`、Gitea/Forgejo `/settings`、
                // GitLab `/-/settings/repository#js-push-remote-settings`。
                let suffix = match entry.platform_type {
                    PlatformType::AtomGit => "/setting/mirror",
                    PlatformType::GitLab => "/-/settings/repository#js-push-remote-settings",
                    _ => "/settings",
                };
                entry
                    .web_repo_url(&state.owner, &state.source_path)
                    .map(|u| format!("{u}{suffix}"))
            });

            // 标签页行的「访问」目标随激活页签：信息页签开仓库页面；
            // 镜像页签只在支持推送镜像的平台存在，故其目标恒为镜像设置页。
            let visit_url = match state.active_tab {
                RepoEditTab::Info => repo_url.clone(),
                RepoEditTab::Mirror => mirror_page_url.clone(),
            };
            let visit_hint = if state.active_tab == RepoEditTab::Mirror {
                "打开镜像设置页"
            } else {
                "打开仓库首页"
            };

            // 标签页行：页签保持原位（行左端不动），右侧常驻「访问」（两处页签内
            // 「访问」已并入此处）。与标题行同款**双 `with_layout` 分区**：
            // 先 `left_to_right` 写两个页签，再以 `right_to_left` 占据剩余行宽令「访问」
            // 贴行尾（标题行「✕」正下方）。不能把页签写进 `right_to_left` 区——
            // 它会把全部子控件从行尾起连续左排，把页签挤到「访问」旁边。
            // 页签悬停手型由全局 `Visuals::interact_cursor` 提供。
            ui.horizontal(|ui| {
                ui.with_layout(
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.selectable_value(&mut state.active_tab, RepoEditTab::Info, "仓库信息");
                        if mirror_entry.is_some() {
                            ui.selectable_value(&mut state.active_tab, RepoEditTab::Mirror, "仓库镜像");
                        }
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(url_is_some(&visit_url), egui::Button::new("访问"))
                        .on_hover_text(visit_hint)
                        .clicked()
                        && let Some(url) = visit_url
                            && let Err(e) = open_in_browser(&url) {
                                lock_state(&self.state).transient_message = Some(e.to_string());
                            }
                });
            });
            ui.separator();

            match state.active_tab {
                RepoEditTab::Info => {
                    egui::Grid::new("repo_edit_fields").num_columns(2).show(ui, |ui| {
                        ui.strong("描述");
                        ui.add(
                            egui::TextEdit::multiline(&mut state.description)
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();
                        ui.strong("主页");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.homepage)
                                .hint_text("https://example.com（可留空）"),
                        );
                        ui.end_row();
                        ui.strong("可见性");
                        ui.checkbox(&mut state.private, "私有");
                        ui.end_row();
                    });
                    ui.separator();
                    // 底部按钮（居中）：仅「保存」——访问在标签页行最右，关闭走标题行「✕」。
                    ui.horizontal(|ui| {
                        let pad_btn = ui.style().spacing.button_padding;
                        let w_save = text_width(ui, "保存") + pad_btn.x * 2.0;
                        let pad = ((ui.available_width() - w_save) / 2.0).max(0.0);
                        ui.allocate_exact_size(egui::vec2(pad, 0.0), egui::Sense::hover());
                        if ui.button("保存").clicked() {
                            // 推送元数据到上游平台，成功后拉取单条最新信息同步列表。
                            state.homepage = state.homepage.trim().to_string();
                            self.dispatch_repo_save(state.clone());
                            saved = true;
                        }
                    });
                }
                RepoEditTab::Mirror => {
                    // 推送镜像列表 + 每个目标平台的「添加/移除」单条操作。
                    // 支持判定与镜像设置页 URL 已提前到标签页行前的共享区（`mirror_entry`）。
                    if let Some(entry) = mirror_entry {
                        // 源仓库当前上游描述（镜像「创建」将以此描述建仓，保证与源仓库一致；
                        // 取仓库缓存行的描述而非「仓库信息」标签的未保存草稿）。
                        let source_description = {
                            let st = lock_state(&self.state);
                            st.selected_platform_id
                                .as_deref()
                                .and_then(|pid| st.repos_cache.get(pid))
                                .and_then(|repos| {
                                    repos
                                        .iter()
                                        .find(|r| r.owner == state.owner && r.name == state.name)
                                        .and_then(|r| r.description.clone())
                                })
                                .unwrap_or_default()
                        };
                        ui.horizontal(|ui| {
                            ui.strong("推送镜像");
                            if ui.small_button("刷新").clicked() {
                                let owner = state.owner.clone();
                                let repo_path = state.source_path.clone();
                                self.dispatch_list_mirrors(owner, repo_path);
                            }
                            // 「访问」已上移到标签页行最右（目标随页签）。
                            // 网页令牌由用户在平台表单里从浏览器 F12 复制填入，
                            // 窗体内不再提供任何授权采集入口。
                        });
                        // 镜像区：有数据才渲染表格；未加载/加载中/空态都用与
                        // 「表头 + 两行」等高的占位区（表格 header 22、row 24），
                        // 使点刷新前后窗体高度保持不动。
                        const MIRROR_PLACEHOLDER_HEIGHT: f32 = 22.0 + 24.0 * 2.0;
                        let loaded_mirrors = (!self.push_mirrors_loading)
                            .then_some(self.push_mirrors.as_ref())
                            .flatten()
                            .filter(|mirrors| !mirrors.is_empty());
                        if let Some(mirrors) = loaded_mirrors {
                            // 镜像列表：表格形式（表头固定）。
                            // 地址列固定吸收剩余宽度并裁剪（长 URL 不得撑破弹窗），
                            // 强制/失败列固定宽。
                            egui_extras::TableBuilder::new(ui)
                                .id_salt("mirror_list_table")
                                .striped(true)
                                .column(egui_extras::Column::remainder().clip(true))
                                .column(egui_extras::Column::exact(44.0))
                                .column(egui_extras::Column::exact(44.0))
                                .header(22.0, |mut header| {
                                    header.col(|ui| {
                                        ui.strong("地址");
                                    });
                                    header.col(|ui| {
                                        ui.strong("强制");
                                    });
                                    header.col(|ui| {
                                        ui.strong("失败");
                                    });
                                })
                                .body(|mut body| {
                                    for m in mirrors {
                                        body.row(24.0, |mut row| {
                                            row.col(|ui| {
                                                ui.weak(&m.url).on_hover_text(&m.url);
                                            });
                                            row.col(|ui| {
                                                ui.weak(if m.force { "是" } else { "否" });
                                            });
                                            row.col(|ui| {
                                                ui.weak(m.number_of_failures.to_string());
                                            });
                                        });
                                    }
                                });
                        } else {
                            reserved_space(ui, MIRROR_PLACEHOLDER_HEIGHT, |ui| {
                                if self.push_mirrors_loading {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.weak("加载中…");
                                    });
                                } else if self.push_mirrors.is_some() {
                                    ui.weak("暂无推送镜像（点击下方平台的「添加」即可创建）。");
                                } else {
                                    ui.weak("（未加载）");
                                }
                            });
                        }
                        ui.separator();

                        // 目标平台表格：**不再用勾选/复选框**——每个平台一行，行内
                        // 「添加/移除」直接操作源仓库中该平台的镜像（已有镜像=「移除」，
                        // 没有=「添加」），点一下即执行，无需底部「保存」批量提交。
                        // 独立列：平台 | 平台类型 | 目标仓库 | 添加/移除 | 访问 | 创建——
                        // 表头只写前三列，三个动作列不设表头；
                        // 可见性不在列表常驻，改由「创建」触发的确认窗选择。
                        // 目标平台不做推送镜像能力门禁：能否挂镜像只取决于源平台
                        // （上面的 `mirror_entry` 分支），Codeup/GitHub/CNB 同样可以当镜像
                        // 目标——写入请求由源平台发起，目标平台只需能被建仓与访问。
                        let platforms: Vec<_> =
                            lock_state(&self.state).config.platforms.clone();
                        // 表格闭包内不得再碰 `ui`（TableBuilder 借走它），焦点查询用提前取的 ctx。
                        let ctx = ui.ctx().clone();
                        egui_extras::TableBuilder::new(ui)
                            .id_salt("mirror_platform_table")
                            .striped(true)
                            // 除「目标仓库」外全部固定宽（exact：既不收缩也不撑大，超宽内容裁剪），
                            // 使表格总宽恒等于可用宽度——输入框/按钮不会把弹窗越撑越宽。
                            .column(egui_extras::Column::exact(120.0))
                            .column(egui_extras::Column::exact(92.0))
                            .column(egui_extras::Column::remainder().clip(true))
                            .column(egui_extras::Column::exact(56.0))
                            .column(egui_extras::Column::exact(56.0))
                            .column(egui_extras::Column::exact(56.0))
                            .header(22.0, |mut header| {
                                header.col(|ui| {
                                    ui.strong("平台");
                                });
                                header.col(|ui| {
                                    ui.strong("平台类型");
                                });
                                header.col(|ui| {
                                    ui.strong("目标仓库");
                                });
                                // 动作列无表头（占位保持列对齐）。
                                header.col(|_ui| {});
                                header.col(|_ui| {});
                                header.col(|_ui| {});
                            })
                            .body(|mut body| {
                                for p in &platforms {
                                    if p.id == entry.id {
                                        continue; // 排除源平台自身
                                    }
                                    // 目标路径初值：已有镜像匹配到的路径优先，
                                    // 否则按目标平台的路径约定生成（Codeup 带团队前缀）。
                                    let initial_path =
                                        default_mirror_target_path(p, &state.owner, &state.source_path);
                                    let target_path_entry = self
                                        .mirror_targets
                                        .entry(p.id.clone())
                                        .or_insert(initial_path);

                                    // 若为 Codeup 平台，在未获焦点时自动规范化为最新 team_prefix。
                                    #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
                                    let text_edit_id =
                                        egui::Id::new(format!("mirror_target_{}", p.id));
                                    let is_focused = ctx.memory(|m| m.has_focus(text_edit_id));
                                    if p.platform_type == PlatformType::Codeup && !is_focused {
                                        let normalized = normalize_codeup_target_path(
                                            p,
                                            target_path_entry,
                                            &state.owner,
                                        );
                                        if *target_path_entry != normalized {
                                            *target_path_entry = normalized;
                                        }
                                    }
                                    body.row(28.0, |mut row| {
                                        // 平台列：只显示名称（长名裁剪 + 悬停看全名）。
                                        row.col(|ui| {
                                            ui.label(&p.name).on_hover_text(&p.name);
                                        });
                                        let existing_ref =
                                            self.mirror_matched.get(&p.id).cloned();
                                        let adding = existing_ref.is_none();
                                        let label = if adding { "添加" } else { "移除" };
                                        let target_path = self
                                            .mirror_targets
                                            .get(&p.id)
                                            .cloned()
                                            .unwrap_or_default();
                                        let target_path = target_path
                                            .trim()
                                            .trim_end_matches('/')
                                            .to_string();
                                        let target_repo_url = if p.web_url.trim().is_empty()
                                            || target_path.is_empty()
                                        {
                                            None
                                        } else {
                                            Some(format!(
                                                "{}/{}",
                                                p.web_url.trim().trim_end_matches('/'),
                                                target_path
                                            ))
                                        };
                                        // 平台类型列：所有行都显示（加粗）。
                                        row.col(|ui| {
                                            ui.strong(p.platform_type.display_name());
                                        });
                                        // 目标仓库列：路径输入框（每行都可编辑）。
                                        row.col(|ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(
                                                    self.mirror_targets
                                                        .get_mut(&p.id)
                                                        .expect("本行上面已初始化"),
                                                )
                                                .id(text_edit_id)
                                                .desired_width(f32::INFINITY),
                                            );
                                        });
                                        // 添加/移除列：列表未加载时禁用——那时无法判断
                                        // 该镜像是否已存在，盲目创建会白占每分钟限额并被平台拒；
                                        // 已达单仓总量上限时「添加」同样禁用，但「移除」仍可用
                                        // （否则腾不出额度）。
                                        row.col(|ui| {
                                            let loaded =
                                                self.push_mirrors.is_some()
                                                    && !self.push_mirrors_loading;
                                            // 总量上限是 AtomGit 平台侧规则（单仓最多 5 条
                                            // 推送镜像），其他平台无此门槛。
                                            let at_total_limit = entry.platform_type
                                                == PlatformType::AtomGit
                                                && self.mirror_count()
                                                    >= crate::providers::atomgit::MIRROR_TOTAL_LIMIT;
                                            let limit_hint = format!(
                                                "该仓库已有 {} 条推送镜像（平台上限），先移除一条再添加",
                                                crate::providers::atomgit::MIRROR_TOTAL_LIMIT
                                            );
                                            let hint = if !loaded {
                                                "镜像列表尚未加载，请先点上方「刷新」"
                                            } else if adding && at_total_limit {
                                                limit_hint.as_str()
                                            } else if existing_ref.is_some() {
                                                "删除源仓库指向该平台的推送镜像"
                                            } else {
                                                "在源仓库创建指向该平台的推送镜像"
                                            };
                                            let actionable = loaded
                                                && !self.mirror_applying
                                                && !(adding && at_total_limit);
                                            let mut text = egui::RichText::new(label);
                                            // 动作语义靠语义前景色区分（已有镜像=破坏性的红色系
                                            // 「移除」，没有=强调色「添加」）。只在可用时覆写颜色：
                                            // 显式前景色不会被 egui 的 disabled visuals 变暗，
                                            // 禁用态覆写会让不可点的按钮看起来仍可点。
                                            if actionable {
                                                let fg = if adding {
                                                    ui.visuals().strong_text_color()
                                                } else {
                                                    MIRROR_REMOVE_FG
                                                };
                                                text = text.color(fg);
                                            }
                                            let clicked = ui
                                                .add_enabled(actionable, egui::Button::new(text))
                                                .on_hover_text(hint)
                                                .clicked();
                                            if clicked {
                                                let owner = state.owner.clone();
                                                let repo = state.source_path.clone();
                                                match existing_ref {
                                                    Some(mref) => self.dispatch_remove_mirror(
                                                        p.clone(),
                                                        mref,
                                                        owner,
                                                        repo,
                                                    ),
                                                    None => {
                                                        let target_path = normalize_codeup_target_path(
                                                            p,
                                                            &target_path,
                                                            &owner,
                                                        );
                                                        self.mirror_targets
                                                            .insert(p.id.clone(), target_path.clone());
                                                        self.dispatch_add_mirror(
                                                            p.clone(),
                                                            target_path,
                                                            owner,
                                                            repo,
                                                        );
                                                    }
                                                }
                                            }
                                        });
                                        // 访问列：打开目标仓库页面（无站点地址或路径为空时禁用）。
                                        row.col(|ui| {
                                            if ui
                                                .add_enabled(
                                                    url_is_some(&target_repo_url),
                                                    egui::Button::new("访问"),
                                                )
                                                .clicked()
                                                && let Some(url) = target_repo_url
                                                    && let Err(e) = open_in_browser(&url) {
                                                        lock_state(&self.state)
                                                            .transient_message =
                                                            Some(e.to_string());
                                                    }
                                        });
                                        // 创建列：先检测目标仓库是否存在，
                                        // 不存在才弹出确认窗选择可见性后建仓（载荷携带源描述）。
                                        row.col(|ui| {
                                            if ui.button("创建").clicked() {
                                                let target_path = normalize_codeup_target_path(
                                                    p,
                                                    &target_path,
                                                    &state.owner,
                                                );
                                                self.mirror_targets
                                                    .insert(p.id.clone(), target_path.clone());
                                                self.dispatch_check_target_repo(
                                                    p.clone(),
                                                    target_path,
                                                    source_description.clone(),
                                                );
                                            }
                                        });
                                    });
                                }
                            });
                    }
                }
            }

            if let Some(msg) = &self.form_message {
                ui.separator();
                ui.colored_label(egui::Color32::from_rgb(200, 60, 20), format!("⚠ {msg}"));
            }
        });
        let modal_rect = response.response.rect;
        // 行内「添加/移除」执行期间锁定弹窗：在弹窗矩形上盖一层拦截区，吃掉全部点击与滚轮
        // （含标题行「✕」、刷新与表格控件），并轻微压暗；mirror_applying 复位后自动解锁。
        if self.mirror_applying {
            #[allow(deprecated)] // Id::new 为 0.37 中构造静态 id 的唯一方式
            egui::Area::new(egui::Id::new("repo_edit_lock"))
                .fixed_pos(modal_rect.min)
                .order(egui::Order::Foreground)
                .interactable(true)
                .show(ui.ctx(), |ui| {
                    let blocker = ui.allocate_rect(modal_rect, egui::Sense::click_and_drag());
                    ui.painter()
                        .rect_filled(modal_rect, 0.0, egui::Color32::from_black_alpha(45));
                    // 全弹窗唯一的进行中指示：落在弹窗底边留白内（表格下方），
                    // 既不与居中 toast 重叠，也不再压在已删除的底部按钮行位置。
                    let spinner_center = egui::pos2(
                        modal_rect.center().x,
                        (modal_rect.max.y - 22.0).max(modal_rect.min.y + 40.0),
                    );
                    let spinner_rect =
                        egui::Rect::from_center_size(spinner_center, egui::vec2(26.0, 26.0));
                    egui::Spinner::new().size(26.0).paint_at(ui, spinner_rect);
                    blocker.ctx.request_repaint();
                });
        }
        // 回写编辑状态（否则输入在下一帧被旧副本覆盖）。
        self.repo_edit_modal = Some(state);
        if saved || close {
            self.repo_edit_modal = None;
            self.push_mirrors = None;
            self.push_mirrors_loading = false;
            self.mirror_targets.clear();
            self.mirror_matched.clear();
            self.create_target_confirm = None;
            self.mirror_applying = false;
        }
    }

    /// 代理管理窗体：列出代理（删除）与新增（名称 + 含协议的 URL）。
    fn draw_proxy_manager(&mut self, ui: &mut egui::Ui) {
        if !self.proxy_manager_open {
            return;
        }
        let mut close = false;
        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new("proxy_manager"))
            .backdrop_color(egui::Color32::from_black_alpha(110));
        let response = modal.show(ui.ctx(), |ui| {
            ui.set_min_width(440.0);
            ui.heading("代理管理");
            ui.separator();
            let proxies = lock_state(&self.state).config.proxies.clone();
            if proxies.is_empty() {
                ui.weak("暂无代理，全部平台直连。");
            }
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    for proxy in &proxies {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}（{}）", proxy.name, proxy.url));
                            if ui.small_button("删除").clicked() {
                                let id = proxy.id.clone();
                                let snapshot = {
                                    let mut st = lock_state(&self.state);
                                    st.config.proxies.retain(|p| p.id != id);
                                    // 解除平台绑定。
                                    for p in &mut st.config.platforms {
                                        if p.proxy_id.as_deref() == Some(id.as_str()) {
                                            p.proxy_id = None;
                                        }
                                    }
                                    st.config.clone()
                                };
                                let message = match self.persist_config(snapshot) {
                                    Ok(()) => format!("代理 \"{}\" 已删除", proxy.name),
                                    Err(e) => format!("保存配置失败：{e}"),
                                };
                                lock_state(&self.state).transient_message = Some(message);
                            }
                        });
                    }
                });
            ui.separator();
            egui::Grid::new("proxy_add_fields")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("名称");
                    ui.text_edit_singleline(&mut self.proxy_draft.name);
                    ui.end_row();
                    ui.label("代理地址");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.proxy_draft.url)
                            .hint_text("socks5://127.0.0.1:1080 或 http://127.0.0.1:7890"),
                    );
                    ui.end_row();
                });
            // 操作按钮整体水平居中。
            ui.horizontal(|ui| {
                let pad_btn = ui.style().spacing.button_padding;
                let w_add = text_width(ui, "添加") + pad_btn.x * 2.0;
                let w_close = text_width(ui, "关闭") + pad_btn.x * 2.0;
                let buttons_w = w_add + w_close + ui.style().spacing.item_spacing.x;
                let pad = ((ui.available_width() - buttons_w) / 2.0).max(0.0);
                ui.allocate_exact_size(egui::vec2(pad, 0.0), egui::Sense::hover());
                if ui.button("添加").clicked() {
                    let name = self.proxy_draft.name.trim().to_string();
                    let url = self.proxy_draft.url.trim().to_string();
                    if name.is_empty() || url.is_empty() {
                        lock_state(&self.state).transient_message =
                            Some("代理名称与地址均不能为空".to_string());
                    } else if !url.contains("://") {
                        lock_state(&self.state).transient_message = Some(
                            "代理地址需含协议前缀，如 socks5://、http://、https://".to_string(),
                        );
                    } else {
                        let entry = crate::models::ProxyEntry {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: name.clone(),
                            url: url.clone(),
                        };
                        let snapshot = {
                            let mut st = lock_state(&self.state);
                            st.config.proxies.push(entry);
                            st.config.clone()
                        };
                        match self.persist_config(snapshot) {
                            Ok(()) => {
                                lock_state(&self.state).transient_message =
                                    Some(format!("代理 \"{name}\" 已添加"));
                                self.proxy_draft = ProxyDraft::default();
                            }
                            Err(e) => {
                                lock_state(&self.state).transient_message =
                                    Some(format!("保存配置失败：{e}"))
                            }
                        }
                    }
                }
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
        });
        let _ = response;
        if close {
            self.proxy_manager_open = false;
        }
    }

    /// 关于弹窗：显示应用名称、版本与说明；纯本地信息，无网络请求、无令牌。
    fn draw_about(&mut self, ui: &mut egui::Ui) {
        if !self.about_open {
            return;
        }
        let mut close = false;

        #[allow(deprecated)] // Id::new 为 0.37 中携带动态内容 id 的惯用构造
        let modal = egui::Modal::new(egui::Id::new("about_dialog"))
            .backdrop_color(egui::Color32::from_black_alpha(110));
        modal.show(ui.ctx(), |ui| {
            ui.set_min_width(320.0);
            ui.heading("关于");
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.strong("名称：");
                ui.label(env!("CARGO_PKG_NAME"));
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.strong("版本：");
                ui.label(format!("v{}", env!("CARGO_PKG_VERSION")));
            });
            ui.add_space(4.0);
            ui.label("多平台 Git 仓库纯 API 管理器");
            ui.add_space(10.0);
            ui.separator();
            ui.vertical_centered(|ui| {
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
        });

        if close {
            self.about_open = false;
        }
    }
}

/// 单帧绘制用状态快照（帧首一次性锁定生成）。
struct UiSnapshot {
    selected_id: Option<String>,
    selected: Option<PlatformEntry>,
    loading: bool,
    message: Option<String>,
    repos: Vec<RepoSummary>,
    platforms: Vec<PlatformEntry>,
}

impl eframe::App for MyApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 首次调用且存在托盘时启动托盘后台事件泵
        if self.tray.is_some() && !self.tray_pump_started {
            tray::spawn_event_pump(ctx.clone(), Arc::clone(&self.tray_actions));
            self.tray_pump_started = true;
        }

        // 处理托盘动作队列
        let actions = {
            if let Ok(mut q) = self.tray_actions.lock() {
                std::mem::take(&mut *q)
            } else {
                Vec::new()
            }
        };
        for action in actions {
            match action {
                TrayAction::Show => {
                    self.window_visible = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    window_control::restore_from_tray();
                    ctx.request_repaint();
                }
                TrayAction::Toggle => {
                    let is_minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
                    if !self.window_visible || is_minimized {
                        self.window_visible = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        window_control::restore_from_tray();
                        ctx.request_repaint();
                    } else {
                        self.window_visible = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        window_control::hide_to_tray();
                    }
                }
                TrayAction::Quit => {
                    self.quit_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // 窗口关闭事件拦截：有托盘且非托盘退出时最小化隐藏到托盘，否则放行退出
        if ctx.input(|i| i.viewport().close_requested())
            && should_hide_on_close(self.tray.is_some(), self.quit_requested)
        {
            self.window_visible = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            window_control::hide_to_tray();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.window_visible = true;
        if !self.theme_applied {
            // 亮色主题：仅首帧设置，避免每帧触发重绘。
            ui.ctx().set_visuals(egui::Visuals::light());
            // 悬停任意可点击控件（Button / SelectableLabel / ComboBox 等，均走 Button 绘制路径）
            // 时显示手型光标——egui 的 `interact_cursor` 默认为 None（原生工具包风格）。
            // 必须在 `set_visuals` 之后设置：它会整体替换 visuals，把该字段清回 None。
            ui.ctx().style_mut_of(ui.ctx().theme(), |style| {
                style.visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
            });
            self.theme_applied = true;
        }
        // 光标图标在帧间是 sticky 的（egui 不会自动复位），因此每帧先复位为箭头，
        // 再由本帧被 hover 的按钮按 `interact_cursor` 改写为手型——鼠标移出按钮即可恢复。
        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
        self.drain_events(ui.ctx());
        self.draw(ui);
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
    fn github_has_official_api_base() {
        assert_eq!(
            official_api_base(PlatformType::GitHub),
            Some("https://api.github.com")
        );
        assert_eq!(
            official_api_base(PlatformType::AtomGit),
            Some("https://api.atomgit.com/api/v5")
        );
        assert_eq!(official_api_base(PlatformType::Gitea), None);
    }

    #[test]
    fn known_official_bases_are_recognized() {
        assert!(is_known_official_base("https://api.github.com"));
        assert!(is_known_official_base("https://api.github.com/"));
        assert!(is_known_official_base("https://api.atomgit.com/api/v5"));
        assert!(!is_known_official_base("https://git.example.com/api/v1"));
        assert!(!is_known_official_base(""));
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
        assert!(repo_matches_search(&r1, "MIRRORD"));
        assert!(repo_matches_search(&r1, "jetsung"));
        assert!(!repo_matches_search(&r2, "MIRRORD"));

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

        // 5. 状态转换 toggle_repo_sort：正序（升序）→ 倒序（降序）→ 原来的排序（None）三态循环
        let s0 = None;
        let s1 = toggle_repo_sort(s0, RepoSortColumn::Path);
        assert_eq!(s1, Some((RepoSortColumn::Path, true)), "首次点击：正序");

        // 再次点击同列：倒序
        let s2 = toggle_repo_sort(s1, RepoSortColumn::Path);
        assert_eq!(s2, Some((RepoSortColumn::Path, false)), "二次点击：倒序");

        // 第三次点击同列：原来的排序（None）
        let s3 = toggle_repo_sort(s2, RepoSortColumn::Path);
        assert_eq!(s3, None, "三次点击：原来的排序");

        // 第四次点击同列：重新回到正序
        let s4 = toggle_repo_sort(s3, RepoSortColumn::Path);
        assert_eq!(s4, Some((RepoSortColumn::Path, true)), "四次点击：再次正序");

        // 从倒序点击另一列：切到新列正序
        let s5 = toggle_repo_sort(s2, RepoSortColumn::Description);
        assert_eq!(
            s5,
            Some((RepoSortColumn::Description, true)),
            "换列点击：新列正序"
        );
    }

    #[test]
    fn should_hide_on_close_matrix() {
        // 1. 有托盘且未请求退出：拦截关闭并隐藏到托盘
        assert!(should_hide_on_close(true, false));
        // 2. 有托盘但托盘菜单已请求退出：放行退出
        assert!(!should_hide_on_close(true, true));
        // 3. 无托盘降级模式且未请求退出：放行退出，保证始终可关闭
        assert!(!should_hide_on_close(false, false));
        // 4. 无托盘且请求退出：放行退出
        assert!(!should_hide_on_close(false, true));
    }
}
