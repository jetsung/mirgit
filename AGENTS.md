# mirrord 项目约束与开发指南

面向 AI Agent 与后续开发者。本文件描述 mirrord（多平台 Git 仓库纯 API 管理器）的固定约束、
UI 摆放约定，以及**新增平台 provider 的标准清单**。

## 核心约束（不可违反）

1. **纯 API 管理器**：绝不执行本地 `git` 命令（clone/push/…）；所有仓库操作仅通过远程平台 REST API。
   唯一允许的子进程调用是 `open_in_browser()`（xdg-open/open/cmd start）。
2. **令牌脱敏**：UI 显示与 `tracing` 日志中的令牌必须经 `mask_token()`/`PlatformEntry::masked_token()`
   （仅末 4 位可见）；provider 的 `Debug` 手动实现且不得输出裸令牌；`authenticated_clone_url()`
   含明文令牌，仅供导出，禁止写入日志或 UI 常驻文本。
3. **UI 渲染永不阻塞**：网络操作一律 `runtime.spawn`，结果经 `std::sync::mpsc` 回传，`update()` 帧内
   `try_recv` 排空；共享状态为 `Arc<Mutex<AppState>>`，任务体内不持锁。
4. **配置原子写盘**：经 `craft_atomic`（staging 同目录 + fsync + 私有权限 0600），
   配置与缓存统一（见 `config.rs`/`cache.rs`）。
5. **强类型、零 unwrap**：错误经 `anyhow` 上抛并在 UI 顶栏/窗体内显示；不用 `unwrap()`。
6. **配置向后兼容**：`PlatformEntry` 新增字段必须 `#[serde(default)]`。
7. **仓库列表语义**：`fetch_repos` 只返回**当前令牌用户拥有的仓库**——owner 必须来自配置的
   用户名或令牌本身（CNB 的 `/{owner}/-/repos` 填错用户名会拉到他人/官方组织的仓库）。
   列表展示使用 `path`（`org/repo` 格式，含子孙级，如 GitLab/Codeup 子群组）；
   **Codeup 例外**：`pathWithNamespace` 需剥离首段组织名（组织与内部群组常同名，显示冗余，
   仅剥离显示层，数据层保留完整归属路径供详情/更新 API 使用）。
8. **限流自动退避**：所有 provider 调用点必须包在 `rate_limited!(&tx, || provider.…)` 里
   （`app.rs` 顶部的宏，转调 `providers::retry_on_rate_limit`）：命中 429/限流文案时
   3s→20s 指数退避、累计不超过 120s 窗口，等待期间经 `AppEvent::Progress` 回推 UI 提示；
   判定函数 `providers::is_rate_limited` 只认限流，其他错误（401/403/404/网络）直接上抛不重试。
   `retry_on_rate_limit` 与 AtomGit 的镜像排队都依赖 `tokio::time::sleep`，
   故 `Cargo.toml` 的 tokio features **必须含 `"time"`**。
9. **AtomGit 镜像写入节流与总量上限**：平台另有「单个仓库同时最多 5 条推送镜像」的
   总量限制（`MIRROR_TOTAL_LIMIT`，与速率上限是两个独立数字），已达 5 条时 UI 禁用该行的
   「添加」（「移除」仍可用）且 `dispatch_add_mirror` 用 `mirror_count()` 在发请求前再拦一道；
   条数只按已加载的 `push_mirrors` 统计（未加载时按钮本就禁用）。
   速率限制：「滑动一分钟内最多创建 5 个推送镜像」，
   `providers/atomgit.rs` 在 `add_push_mirror` 发起前 `acquire_mirror_write_slot().await`
   主动排队（等到最早一次移出窗口再发，`MIRROR_WRITE_LIMIT`/`MIRROR_WRITE_WINDOW`）。
   计数状态是**模块级 `static MIRROR_WRITES: Mutex<Vec<Instant>>` 而非 provider 字段**——
   provider 每次派发都新建实例，实例字段无法跨仓库/跨批次累计。判定拆成纯函数
   `mirror_write_wait(ages, limit, window)`（入参是「距今时长」而非 `Instant`，
   无需 `tokio-test-util` 即可单测），`take_mirror_write_slot` 负责加锁清理过期项、
   放行时记录本次时刻；窗口将满时给出 200ms 下限避免空转；
   **锁守卫不得跨 `await`**（先算等待时长并释放锁，再 `sleep`）。
   UI 侧不再自己分块（镜像增删已改为行内单条即时执行），限额内的等待全部由 provider
   在请求发起前完成，UI 不重复实现计时逻辑；`MIRROR_WRITE_LIMIT` 因此收回模块私有。
10. **删除仓库只走远端 API**：`GitProvider::delete_repo` 是**必选方法**（无默认拒绝实现）——
    删除是仓库管理的基本操作，每个平台必须各自表态端点形态；实现侧一律
    `status_err_with_body` 透传平台原文 + `scope_hint`（**401 与 403 都追加权限提示**，
    CNB 实测 scope 不足回 **401** 而非 403），**不得吞掉响应体**；
    `body_reason` 认 `message`/`detail`/`error`/`error_message` 四种字段名
    （CNB 用 `detail`、GitHub 用 `error`、AtomGit 用 `error_message`），非 JSON 时退回原文。
    **CNB 删除被拒的真实原因不是代码/令牌，而是组织管控**：CNB 把「通过 Open API 删除组织下资源」
    归入「危险操作」且**默认关闭**，设置页 `{站点}/{组织}/-/settings/groupControl`
    （`PlatformEntry::group_control_url(owner)`，多级归属取路径**首段**的顶层组织，非 CNB 返回 `None`）。
    约定：provider **照常发请求**（scope 提示里点名该开关），UI 在**删除确认窗**为该平台
    多渲染一行说明 + 「前往组织管控设置」按钮（经 `open_in_browser` 跳转，失败写 `transient_message`）；
    **不要改成零请求拒绝、也不要给入口加能力门禁**，更不要删掉 `IDENTITY_TICKET_HEADER`。

## UI 摆放约定

> [SPEC.md](SPEC.md) 是**语言无关的完整功能规范**（依据它可用任何语言复刻本项目）；
> 本节为 Rust/egui 实现侧约束，与 SPEC.md 同步维护，功能行为冲突时以 SPEC.md 为准。

- **左侧平台栏**（`Panel::left`，宽度限制：最小 200、最大为主窗体宽度的 1/3——按视口宽度动态计算）：
  - 平台条目为一行 `selectable_label`（文本 `名称 (类型)`），**无常显按钮**；
    右键菜单：访问（web_url 为空时置灰）/ 编辑 / 删除。
  - 选中平台后下方显示：站点 / API / Token（脱敏，`ui.strong` 字段名加粗 + `ui.weak` 弱化值，`horizontal_wrapped` 允许换行）。
  - 「添加平台」移至滚动区内容末尾：平台列表（含空态提示）→ 选中平台信息块 → 分隔线 → 「添加平台」（无选中平台时紧跟列表/空态之后）。
  - **底部（左下角）按钮区**：仅保留「设置」入口，以 `Layout::bottom_up` 固定在左下，不随列表长度移动。
    入口是**三横图标**（`Painter::hline` 手绘三条水平线，`Button::new("").min_size(vec2(30.0, 22.0))`
    占位防布局抖动；悬停/菜单展开时线条换为 `strong_text_color()`），**不再显示「设置」文字**
    （egui 自带字体不保证有 U+2261，故用绘制而非字符）。
    点击后原位浮出菜单：`egui::Popup::menu(&response).align(RectAlign::TOP_START).width(160.0)`
    ——`PopupKind::Menu` 为 `Order::Foreground`（低于 toast 的 `Order::Tooltip` 拦截层，
    因此 toast 期间菜单不可点，**不给它开例外**）、**无遮罩**、默认 `PopupCloseBehavior`
    已满足「点条目收起 + 点外收起 + Esc 收起」，`OpenKind::Memory{Toggle}` 满足「再点图标切换开合」。
    **开合状态唯一来源是 egui Memory**（`Popup::default_response_id(&response)` +
    `Popup::is_id_open(ctx, id)`，用于图标高亮）：曾有的 `settings_open: bool` 字段与
    `draw_settings_menu`（居中 Modal + 「关闭」条目）已删除，不要再加回来。
    菜单项「代理设置」「关于」点击后收起菜单并打开对应 `Modal`。
- **鼠标光标**：所有可点击控件（`egui::Button` 及其派生的 `selectable_label`/`selectable_value`
  页签、`ComboBox` 等）悬停时统一显示**手型**：在 `App::ui` 首帧（`set_visuals` **之后**，
  因 `set_visuals` 会整体替换 visuals 把字段清回 `None`）设置
  `style_mut_of(ctx.theme(), |s| s.visuals.interact_cursor = Some(CursorIcon::PointingHand))`；
  因 egui 的 `cursor_icon` 在帧间是 sticky 的（`Output::take` 注释：除 cursor 外全部清空，
  光标不自动复位），**每帧绘制前必须** `ctx.set_cursor_icon(CursorIcon::Default)` 复位，
  否则鼠标离开按钮后手型会残留。**勿逐控件写 `on_hover_cursor`**（重复且易漏）。
- **toast 浮动提示**（`show_toast`：Notice/Error/操作完成事件触发）：主窗体相对居中浮层；
  停留时长用**单一**模块级常量 `TOAST_LIFETIME = 4s`——错误与普通提示一律用它，
  **不再为错误单独延长**（曾设 `ERROR_TOAST_LIFETIME = 12s`，因拦截层冻结底层交互同样久，已删）；
  **全屏拦截层**：只要 `self.toast.is_some()` 就绘制（**不设「前 2 秒」之类的放宽**——
  约束是「提示期间底层不可点击与激活」，停留多久就冻结多久，两者同源）。
  层级必须取 `Order::Tooltip`：egui 0.37 的 `Order` 只有
  `Background/Middle/Foreground/Tooltip/Debug`，Modal 与所有前景窗体都在 `Foreground`，
  旧的 `Order::Middle` 只盖住 panels，会留下「提示挂着、编辑弹窗照旧可点」的漏洞。
  交互范围用 `Sense::click_and_drag()`（点击 + 拖拽 + 滚轮，并吃掉 hover，
  底层控件不再高亮），`interactable(true)`；该层不绘制像素，与同层的 toast 浮层先后无关。
  外观：`Frame::popup(style)` 之上覆写 `.fill(底色).stroke(Stroke::new(1.5, 描边色))
  .corner_radius(8.0).inner_margin(Margin::symmetric(18, 12))`（四边框 + 圆角 + 留白）；
  内容区先 `ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap)` 再
  `ui.set_min_width((视口宽 * 0.32).clamp(320.0, 560.0))` +
  `ui.set_max_width((视口宽 * 0.8).clamp(min, 980.0))`——
  **下限**防短提示被拆成窄窄两三行，**上限**防长错误用 `TextWrapMode::Extend` 单行延伸时
  一路撑出屏幕外（右边框与折行都看不见，用户正是于此反馈「一行塞完」）。
  `AppEvent::Progress` 走 `show_toast_sticky`（长消息保持显示，直到后续结果事件顶替）。
  **手动关闭（「✕」圆钮）**：三形态（成功/错误/sticky）一律在浮层**右上角**悬挂圆形关闭钮
  ——**半悬出框外**（圆心 = 浮层矩形 `right_top()`）、深色底（复用该形态的描边色）+ 白色「✕」、
  悬停提示「关闭」、悬停/按下覆一层淡白提亮。**不用 egui `Button` 放行内**：Button 自带浅色
  填充在深色 toast 上很突兀（用户反馈「白色背景很不直观」，不要改回去），故画完浮层后按
  `Area::show` 返回的 `response.rect.right_top()` 用**独立 Area**（同 `Order::Tooltip`、
  后绘制在上）`fixed_pos` 定位并 `painter.circle_filled` 自绘；悬出框外的部分不在浮层矩形内，
  不用独立 Area 会被 frame 裁剪。消息文本保持单个 `ui.label`（Wrap + min/max 宽度不变）。
  `toast_area` 仍须 `interactable(true)`：点浮层本体（含消息文本）被浮层吸收不穿透，
  与拦截层冻结语义一致。
  **点击处理必须经局部 bool 中转**：按钮与浮层绘制都处于 `if let Some(toast) = &self.toast`
  的借用中，闭包内只记 `close_clicked = true`；且 `request_repaint_after` 块（toast 的最后
  使用点）要在清空判断**之前**，随后才 `if close_clicked { self.toast = None; }`（NLL 借用已
  结束），闭包内直接写 `self` 即 E0506。拦截层与浮层同源（都看 `toast.is_some()`），
  手动关闭即一并消失，**不得为按钮给拦截层开任何豁口**；
  提前关闭 sticky 只失去「执行中」视觉反馈，后台任务与后续结果提示照常。
- **弹出窗体**（添加/编辑平台、代理管理、关于、平台删除确认、仓库删除确认、仓库信息编辑）：
  - **编辑模式“平台类型”只读**（改类型与既有 URL/令牌冲突，需删除重建）；添加模式为下拉可选。
  - 一律使用 **egui `Modal` 容器**：自带居中锚点（每次打开相对主窗体居中）、半透明 backdrop
    （拦截底层一切点击）、`Frame::popup` 样式；自绘标题行；**背景点击与 Esc 不关闭**
    （避免误触丢失输入），关闭仅经窗体内按钮。
    **唯一例外是左下角设置菜单**——它是 `egui::Popup`（浮出列表、无遮罩、不居中，见上节），
    不要再把它改回居中 `Modal`。
  - **多层弹窗层级与逐层冻结**：绘制顺序固定为「代理管理 → 关于」，后绘制的子 Modal
    位于最上层，其 backdrop 自动冻结下层交互；全局 toast 拦截层（`Order::Tooltip`）
    始终覆盖在所有 Modal 与 `Popup` 之上（`Popup` 属 `Foreground`，天然被 toast 冻结）。
  - **关于弹窗**：显示应用名称 `mirrord`、版本号（`CARGO_PKG_VERSION`）与纯 API 管理器说明；
    纯本地展示，无网络请求、无令牌。
  - **仓库编辑弹窗为标签页方式**（`selectable_value` 切换）：「仓库信息」（描述/主页/可见性 +
    保存）与「仓库镜像」两个标签页。页签**保持 `selectable_value` 原样**（曾试过自绘带边框圆角、
    选中填充高亮的页签按钮，用户反馈更不直观，已回退），可点击性由**全局手型光标**提示（见下）；
    **标题加粗**（`RichText::heading().strong()`），「仓库信息」标签的**字段名（描述/主页/可见性）
    用 `ui.strong`**。（注意 egui 0.37 **无字重**：`FontId` 只有 size/family，`strong()`/`ui.strong`
    仅切到 `Visuals::strong_text_color()`。）**弹窗宽度固定**（`set_min_width == set_max_width`），
    行内出现的输入框/按钮不得逐次撑宽窗体：**撑宽根因是 egui_extras 表格的非裁剪列会
    长到内容完美宽**（`Column::auto()`/未 `clip` 的 `remainder()` 都算），一旦溢出
    `Modal` 的 `max_rect`，Area 每帧用内容 `min_size` 覆写自身尺寸且 `set_max_width` 的
    `max_rect |= min_rect` 使其永不回缩，remainder 列又把新宽度吸收住（棘轮效应）。
    因此**表格列一律用 `Column::exact(w)`（宽度恒定 + 裁剪），仅吸收剩余宽度的那一列
    用 `Column::remainder().clip(true)`**；被裁剪的长文本（平台名、镜像 URL）加悬停 tooltip。
  - **「仓库镜像」标签**：推送镜像列表表格固定表头 **地址 / 强制 / 失败**（**无「创建时间」**，
    `created_at` 仅存数据层；地址列 `remainder().clip(true)`，强制/失败 `exact(44)`）；
    **镜像区高度恒定**：未加载 / 加载中 / 空态三种占位一律用模块级
    `reserved_space(ui, 22.0 + 24.0 * 2.0, |ui| …)`（表格 header 22、row 24，故取「表头 + 两行」
    高度）绘制——文字贴区域顶部、下方 `add_space` 补足留白，使点「刷新」前后弹窗高度不变
    （`reserved_space` 以 `ui.cursor().min.y` 前后差值算已用高度）；
    「访问」按钮**不在镜像工具行**——它常驻**标签页行最右侧**（标题行「✕」的正下方），
    目标随激活页签：信息页签开仓库页面；镜像页签开镜像设置页（AtomGit
    `/setting/mirror`、Gitea/Forgejo `/settings`、GitLab `/-/settings/repository#js-push-remote-settings`），
    悬停提示随目标；`add_enabled` 按目标 URL 是否可推导判定；
    **「仓库镜像」页签只在源平台支持推送镜像时渲染**（`mirror_entry.is_some()`）——
    不支持的平台（GitHub/CNB/Codeup）页签行只有「仓库信息」，也不再显示
    「该平台暂不支持推送镜像配置。」占位；`state.active_tab` 残留 Mirror 时在页签行之前
    落回 Info，所以「访问」不存在「不支持时回退开仓库页面」的分支，不要再加回来；
    页签行与标题行同款**双 `with_layout` 分区**（核心约束：**只右移「访问」、两个页签
    保持原位不动**）：先 `left_to_right` 区写两个页签（自行左端起、原顺序原样式），
    再 `right_to_left` 区只放「访问」（区占剩余行宽、首个子控件贴区右缘=行尾，
    即标题行「✕」正下方）；**不能把页签写进 `right_to_left` 区**——egui 会把区内
    全部子控件从行尾起连续左排，把页签挤到「访问」旁；
    目标平台为固定表头表格 **平台（仅名称）/ 平台类型（所有行 `ui.strong` 加粗）/
    目标仓库（输入）/ 添加·移除 / 访问 / 创建** 六列，**表头只写前三列**（三个动作列留空占位
    `header.col(|_ui| {})`）；数据源是**全量平台**（`config.platforms.clone()`，循环内 `continue`
    跳过源平台自身）——**能力门禁只判源平台，不得在目标侧过滤**：整张表格画在
    `if let Some(entry) = mirror_entry`（`mirror_entry` = 选中平台经 `supports_push_mirrors`
    过滤）分支里，源平台不支持时该页签本身就不渲染（见上），表格自然不出现；
    Codeup/GitHub/CNB **可以当镜像目标**（写入由源平台发出，目标侧只需可访问/可建仓），
    曾在目标侧加过 `.filter(supports_push_mirrors)` 属误解需求——会把 Codeup 三段路径彻底废掉，
    用户已纠正，不要再加回来；
    列宽恒定：平台 `exact(120)` / 平台类型 `exact(92)` /
    目标仓库 `remainder().clip(true)` / 添加·移除 `exact(56)` / 访问 `exact(56)` / 创建 `exact(56)`。
    **无勾选框、无全选开关、无底部「保存」**（`mirror_selection` 字段与 `apply_mirror_requested`
    局部变量已删除；曾按「勾选 + 批量 diff 保存」实现，用户改要行内即时操作）：
    「添加·移除」列文案由 `mirror_matched.get(&p.id)` 决定（命中=「移除」，未命中=「添加」）——
    两态曾共用同一个默认按钮外观，用户反馈「同一个背景色，非常不直观」，故现在**用语义前景色区分**
    （添加=`ui.visuals().strong_text_color()`，移除=模块常量 `MIRROR_REMOVE_FG`，其值复用既有
    错误提示色 `from_rgb(200, 60, 20)`，勿再造一种红；egui 0.37 的 `Visuals` 已无 `error_color`
    字段，危险色只能显式给定）。**曾加过 `＋`/`－` 符号前缀，用户以「已有配色就不必再加符号」
    要求删除，不要再加回来**（配色只覆写文字，按钮底色仍随主题，故宽度无需变化）。
    **颜色只在按钮可用时经 `RichText::color()` 覆写，禁用时必须不传色**——显式前景色不会被
    egui 的 disabled visuals 变暗（`Ui::disable()` 只改 `override_text_color`，而 atom 自带的
    颜色优先），否则不可点的按钮看起来仍可点。不改 `fill`：自填色块要为深浅两主题各挑一色并
    处理 hover/active 三态，回归面远大于只换前景色。
    `body` 每行先 `mirror_targets.entry(..).or_insert_with(|| default_mirror_target_path(p, &state.owner, &state.source_path))`
    初始化路径，使每行都可直接编辑。**路径初值按平台分叉**（`default_mirror_target_path`，
    `app.rs` 顶部与 `split_repo_path` 相邻）：Codeup 用 `<团队前缀>/<源owner>/<仓库名>`
    三段（平台真实路径首段是团队名，两段地址不存在；前缀取 `PlatformEntry::team_prefix`，
    **留空退回两段**，绝不拼出前导/尾随斜杠），其余平台为 `<源仓库归属>/<源仓库路径段>`
    （**目标行跟随源仓库转移**，不再固定用目标平台用户名；源归属为空时才退回目标用户名）；
    **源仓库路径段取 `RepoEditModal.source_path`**（`mirror_source_path`：AtomGit 响应 `path` 优先、
    缺失回退 `name`；其他平台 `path` 为空，等价于 `name`）。AtomGit 的 `name` 与 `path` 可不同
    （`UniDNS`/`unidns`），用 `name` 建镜像仓库会生成以该名字作为域名的仓库，故镜像相关的
    目标路径、镜像 URL、推送镜像 list/add/delete 的源项目标识、源仓库网页地址与镜像设置页 URL
    全部用 `source_path`；`MirrorsLoaded { owner, repo_path }` 按 `source_path` 匹配弹窗，
    缓存回写按 `row.path == repo_path || row.name == repo_path` 命中行。
    仓库标题、详情、元数据更新与删除等非镜像操作仍用 `name`；
    这一份值同时喂「添加」的 `mirror_url`、「创建」的 `split_repo_path`（末段为仓库名，
    其余全为 owner，天然支持三段）、「访问」的 `web_repo_url`、以及 `mirror_exists_for` 去重，
    **不得在下游各自重新拼**；`split_repo_path` 已有三段拆分单测，改公式时别动它；
    **Codeup 行的路径在「输入框未获焦点」时自动补正团队前缀**（`normalize_codeup_target_path`，
    焦点 id 即 `TextEdit::id_salt` 后那个 `mirror_target_<平台 id>`，用户手敲到一半不被覆盖；
    注意 `egui_extras::TableBuilder::new(ui)` 会借走 `ui`，**`body` 闭包内不得再取 `ui.ctx()`**——
    先在外层 `let ctx = ui.ctx().clone();` 再用，否则 E0502）。
    点击时按已有镜像 id 分流到 `dispatch_remove_mirror` 或
    `dispatch_add_mirror`（两者各自 `mirror_applying = true` + sticky toast 后 spawn 单条请求，
    成功/失败发 `Notice`/`Error`，并总是追加一次 `list_push_mirrors` → `MirrorsLoaded` 刷新列表与缓存）。
    **按钮仅在镜像列表已加载时可点**（`loaded = push_mirrors.is_some() && !push_mirrors_loading`，
    且 `!mirror_applying`）：列表为空态时无法判断镜像是否已存在，盲目创建既白占每分钟限额又被平台拒。
    `dispatch_add_mirror`/`dispatch_remove_mirror` 开头都对 `mirror_applying` 短路，
    因此拦截区之外的重复点击不会并发第二条请求。
    注意行闭包内 `target_path` 同时被「添加」和「创建」两个 `row.col` 闭包使用——
    前者传 `target_path.clone()`（否则后一个闭包遇到 E0382）。
    **「可见性」不进列表**（只在建仓时有意义）：「创建」→ `dispatch_check_target_repo` 异步检测
    存在性（`AppEvent::TargetRepoChecked`），已存在仅提示不创建，不存在才打开
    `draw_create_target_confirm` 确认窗（**标题加粗**，正文按「字段名：值」逐行且**字段名加粗**
    （`field_job`：egui 0.37 无字重，strong = 更强文字颜色，与 `Ui::strong` 同源），字段名为
    目标平台 / 平台类型 / 仓库路径 `owner/repo` / 仓库可见性（同行 `selectable_value` 公开·私有，默认公开），
    居中「创建」「取消」；`create_target_confirm` 草稿每帧回写可见性）→
    `dispatch_create_target_repo` 按所选可见性建仓，**建仓载荷必须同时携带源仓库描述**
    （取当前选中仓库的 `description` 作为新仓库的 description，各平台 `create_repo` 直传，
    不得留空——镜像仓库描述与源仓库保持一致）；
    检测/建仓**都不自动设置镜像**；
    **发起创建前的重复判定**：`mirror_exists_for(target, path)` 先查 `mirror_matched`，
    再对 `push_mirrors` 逐条用 `parse_target()` 复核「主机名一致 + 路径相同或首段等于该平台用户名」，
    命中则只提示「已存在，无需重复创建」不发请求。
     **已有镜像的匹配判据是 `PushMirrorInfo::parse_target()` + `mirror_belongs_to()`**：URL 的
     authority 段必须先 `rsplit('@').next()` **剥掉 `user:token@` 凭据**再与
     `PlatformEntry::git_host()` 比较——创建时写入的就是带凭据的克隆 URL，漏掉这一步会让任何
     已存在镜像永不匹配（`mirror_matched` 全空 → 每次点「添加」都重复创建并白吃每分钟限额）。
     主机一致后，路径**等于该平台的期望目标路径**（`default_mirror_target_path`，随源仓库归属）
     即命中；只按「首段等于平台用户名」判会让跟随源归属的目标行（如 `flowanvil/.github` 对
     username=`jetsung` 的 GitHub）永远显示「添加」。用户名/团队前缀命名空间作为兼容条件保留。
    弹窗列表尚未加载（或加载失败）时，同一判定再退一层：用 `st.repos_cache` 中该仓库的
    `push_mirrors` 快照按同样规则比对（`mirror_exists_for` 内完成，不写回 `mirror_matched`）。
    **单次操作执行期间锁定弹窗**：`mirror_applying` 为真时在 `draw_repo_edit_modal` 末尾
    以 `Area::new(Id::new("repo_edit_lock")).fixed_pos(modal_rect.min)
    .order(Order::Foreground)` 盖一层 `allocate_rect(modal_rect, Sense::click_and_drag())`
    拦截区（含标题「✕」、刷新与表格控件全部不可用），并 `rect_filled` 压暗 +
    `Spinner::new().size(26.0).paint_at(ui, rect)` 显示进度（egui 0.37 **无 `Order::Modal`**，
    Modal 自身即 Foreground，同 order 后绘制者在上；`Response` 无 `request_repaint()`，
    用 `blocker.ctx.request_repaint()` 保动画）。**进行中转圈全弹窗只此一个**，位置取
    `modal_rect.center().x` 与 `modal_rect.max.y - 22.0`（表格下方的弹窗底边留白内）——
    底部按钮行删掉后不能再按旧坐标 `- 64.0` 画（会盖住表格最后一行），也不放在弹窗正中
    （那里正是居中 toast 的位置，两者会叠在一起）。
    **复位依赖增删任务的所有出口都发 `MirrorsLoaded`**（镜像列表拉取失败被
    `unwrap_or_default()` 吞掉），handler 统一 `mirror_applying = false`（并就地
    `show_toast("镜像列表已更新")` 顶替执行中的 sticky 提示，
    否则该提示永不消失；紧随其后的 `AppEvent::Error` 再覆盖为红色），不会永久锁死；
    仓库信息 tab 的「保存」走 `saved`→直接关窗，不受此锁定影响。
- **顶栏**：`平台：X` | 加载中（spinner，仅刷新时）| 刷新 | 瞬时消息。
  状态词使用中文；选择平台**不自动拉取**，仅点“刷新”时加载；
  瞬时消息超出可用宽度时截断显示（`truncate()`），鼠标悬停以 tooltip 显示完整内容（类似 HTML `title`）。
- **中央仓库表**（egui_extras TableBuilder，4 列；**列标题加粗且固定**——滚动不随内容移动）：仓库 / 描述 / 可见性 / 最后更新；
  表格上方提供搜索框（支持仓库路径、描述与公开/私有/public/private 过滤，显示匹配计数，无匹配提示「没有匹配的仓库」；切平台清空）；
  四个列标题支持单列点击排序（首次升序 `▲`、再次降序 `▼`、点击其他列转移唯一优先级；描述与更新时间缺失值恒排在末尾；可见性升序公开在前；更新时间按 ISO 字典序；稳定排序）；
  **「仓库」列 `Column::auto().at_least(220.0).resizable(true)`**——`auto()` 按内容增长、
  `at_least` 把下限降到 220.0 给描述列留出空间，仍受拖拽下限约束，
  窗口收窄时压的是吸收剩余宽度的「描述」列，**不得再用裸 `auto()`**（会把仓库名挤成竖排）；
  注意 `Column::exact(w)` 是 `range(w..=w).clip(true)`，既不增长也裁剪长名，此处不可用；
  **「仓库」列悬停详情卡片（tooltip）**：通过 `on_hover_ui` 渲染结构化浮层（严禁多字段挤叠成单行）；
  内容包含加粗仓库全名、可见性标签、未截断描述（支持折行）、主页/网站、网页地址、更新时间与分隔线；
  分隔线下方展示推送镜像区块：若有镜像则逐条展示（地址优先经 `parse_target` 剥除凭据，兜底脱敏，绝不暴露裸令牌；
  标明强制状态及失败计数，失败大于 0 用警示色），无镜像或源平台不支持时展示友好弱化提示；
  浮层限制最大宽度（420 点）并控制间距，移开自动隐藏，不干扰原本的单击选中与右键上下文菜单；
  **最后更新列设 `TextWrapMode::Extend`**（单行完整显示，列宽自动撑开）；
  描述列默认截断 30 字符（`...` 结尾）+ 悬停 tooltip 显示完整内容（多行），
  **窗口最大化时不截断**（完整显示并自动折行）；
  仓库名右键菜单：访问 / 编辑（Modal 弹窗编辑描述/可见性）/ 删除（同下条，但**只打开确认窗**）。
- **仓库删除（远端，不可逆）**：「删除」排在「编辑」下方，`!snapshot.loading && !self.repo_deleting`
  才启用（禁用时经 `Response::on_disabled_hover_text` 说明「仓库删除/刷新进行中」；
  **不设平台能力门禁**——CNB 只是组织管控默认关闭，请求形态照常保留）；
  它**只打开二次确认窗** `draw_repo_delete_confirm`，**不得在该菜单项里直接发 DELETE**。
  确认窗是 `Modal`（`Id::new(format!("repo_delete_confirm_{}", draft.full_name))`，
  宽 `set_min_width == set_max_width == 360.0`）：标题「删除仓库」（`RichText::heading().strong()`）、
  正文「确定删除 {平台名} 上的仓库 {full_name} 吗？」+ weak 不可恢复说明，
  **平台专有的前置说明各占一行**（GitLab 追加回收站提示；CNB 追加「危险操作」开关未启用的说明行 +
  「前往组织管控设置」按钮，URL 取 `PlatformEntry::group_control_url(&draft.owner)`（仅 CNB 非空，
  owner 取首段组织），经 `open_in_browser` 跳转、失败写 `transient_message`；
  **不得把这行改成「删除前先探测开关」**——开关无 API 可查，只能由用户在网页侧开启），
  按钮**用 `text_width` 水平居中**：「确认删除」（前景 `MIRROR_REMOVE_FG`，与镜像「移除」同危险色）
  +「取消」，确认后 `dispatch_delete_repo` 并关窗。
  草稿结构 `RepoDeletePending { owner, name, full_name }`——**删除只按 owner/name 调 API，
  full_name 仅用于文案**（Codeup 的显示路径剥过首段，不能当请求参数）。
  **删除与刷新互斥**：`repo_deleting` 为真时顶栏「刷新」禁用（悬停说明「仓库删除进行中，完成后可刷新」，
  注意 `on_hover_text` 消费 `Response`，必须先判 `clicked()` 再挂提示，否则 E0382），
  防止晚到的 `ReposLoaded` 整表覆盖把已删行拉回；`dispatch_delete_repo` 开头对 `repo_deleting` 短路。
  **复位有两条出口**：`AppEvent::RepoDeleted` 与 `AppEvent::Error` 都置 `false`，漏一条即永久锁死。
  成功后：内存删行 → `cache::save_platform_repos` + `persist_config` **一并落盘**；
  **任一写盘失败即回滚内存列表并提示**（不留半删状态）；成功再清理指向该仓库的
  `editor`/`repo_edit_modal`/`push_mirrors`/`mirror_matched`/`mirror_targets` 草稿并提示。
  **编辑弹窗「保存」直接推送元数据到上游**（主页字段原样回传防清空），成功后拉取单条最新
  详情同步列表行（身份字段不变、仅更新内容字段）并落盘缓存；
  编辑弹窗打开期间，该仓库的详情响应不覆盖正在编辑的草稿；
  **Modal 内编辑状态每帧结束必须回写**（show 用的是状态副本，漏回写会导致输入丢失）。
- **右侧编辑器**（选中仓库后出现）：Description / Homepage / Private + 镜像目标区。
- **添加/编辑平台窗体**（`min_size 360×240`），字段顺序：
  1. 名称（全局唯一，保存时校验）
  2. 平台类型（下拉）
  3. 访问地址（站点首页；GitHub/AtomGit/CNB/Codeup 自动补全官方值）
  4. API 基址（官方 API 地址自动补全）
  5. 用户名（可留空；用于建仓 user/orgs 端点判定与克隆凭据。**作为镜像目标时不可留空**——
     镜像推送的用户名取自此字段，留空会被 `dispatch_add_mirror` 的
     `mirror_target_credentials_error` 前置拦截并提示补填，按钮不禁用）
  6. 团队前缀（**仅 Codeup 显示**，可留空：镜像目标路径/建仓路径的首段组织-团队名；
     留空时 `default_mirror_target_path` 退回 `<源仓库归属>/<仓库名>`，不拼空段）
  7. 令牌（password 框）
  8. 网页令牌（仅 AtomGit 显示；**唯一取法是浏览器 F12 从 web-api 请求头复制后粘贴**——
     应用内不做 OAuth 授权、不监听本地回调，镜像页签也没有「登录采集令牌」按钮）
  - 保存成功 → 提示并**关闭窗体**；失败 → 窗体内橙红提示并保持打开。
- **删除平台**：确认窗（提示关联映射一并清理），删除后同时清理缓存文件。
- **应用图标与系统托盘（桌面集成）**：
  - **资产路径**：`assets/icons/mirrord.svg` 为源矢量，入库预渲染的 `mirrord-128.png`、`mirrord-256.png`；附带 `assets/linux/mirrord.desktop`（`Icon=mirrord`、`StartupWMClass=mirrord`）。
  - **窗口图标**：`main.rs` 通过 `icon::load_app_icon()` 解码内嵌 256 PNG 为 `egui::IconData`，在 `ViewportBuilder` 中设置 `.with_icon(icon)` 与 `.with_app_id("mirrord")`；解码失败安全退回 `IconData::default()` 并记 `tracing::warn!`。
  - **托盘库选型**：使用 `tray-icon = { version = "0.26.1", default-features = false, features = ["ksni", "muda-snapshot"] }`，在 Linux 走纯 Rust 的 D-Bus StatusNotifierItem，不依赖 GTK 事件循环与运行时。
  - **线程与生命周期模型**：`TrayIcon` **必须在主线程创建并在主线程 Drop**（放入 `MyApp` 的 `tray: Option<TrayState>`）；事件泵通过 `std::thread` 独立运行（100ms 轮询全局 `TrayIconEvent::receiver()` 与 `MenuEvent::receiver()`），**线程闭包严禁捕获或持有 TrayState / TrayIcon**，提取事件并推入 `Arc<Mutex<Vec<TrayAction>>>` 队列后调用 `ctx.request_repaint()` 唤醒 UI。
  - **逻辑执行与隐藏态维护**：`main.rs` 改用 `eframe::run_native`；`MyApp` 实现 `eframe::App::logic`（隐藏态下重绘时仍会被调用且不绘制 UI），在 `logic` 中首次启动事件泵、排空处理托盘动作（`Toggle`/`Show`/`Quit`）。**可见性状态由 `MyApp.window_visible: bool` 本地显式维护**（egui 的 `ViewportInfo::visible()` 在缺省 occlusion 事件的 Linux/桌面下恒返回 `None`，若用 `unwrap_or(true)` 会导致隐藏后误判为可见而反复发送 `Visible(false)`）：窗口关闭拦截时置 `false`，进入 `MyApp::ui` 时复位 `true`；切换时若隐藏或最小化则发 `Visible(true)` + `Minimized(false)` + `Focus` 并 `request_repaint()`。
  - **关闭到托盘与退出放行**：在 `logic()` 中拦截 `ctx.input(|i| i.viewport().close_requested())`：由纯函数 `should_hide_on_close(has_tray, quit_requested) -> bool` 判定；托盘有效且未收到托盘退出请求时发送 `CancelClose` + `Visible(false)` 隐藏到托盘；托盘菜单「退出」（`Quit`）先置位 `quit_requested = true` 再发 `ViewportCommand::Close`，从而绕过关闭拦截放行退出。
  - **安全降级**：无托盘宿主、D-Bus 不可用或托盘创建失败时，记录 `tracing::warn!`，`tray = None`，不弹窗也不阻塞启动；`should_hide_on_close(false, false) == false`，关闭按钮直接退出，避免应用关不掉。

## 缓存与配置

- 配置：`~/.config/mirrord/config.json`（JSON pretty；`config.rs`；craft-atomic 原子写、私有权限 0600）。
  历史注：曾短暂使用 craft-settings（config.toml），已回退 JSON；启动时自动导入并废弃遗留
  `config.toml`（改名为 `config.toml.bak`）。
- 仓库缓存：`~/.cache/mirrord/平台名称.json`，内容 `{"platform_id", "repos"}`（`cache.rs`；
  craft-atomic 原子写）；名称净化非法字符；平台改名时同步重命名，删除平台时删除文件；损坏文件跳过。

## 新增平台 provider 清单（按顺序）

以 `providers/atomgit.rs`、`providers/github.rs`、`providers/cnb.rs`、`providers/codeup.rs` 为模板。

1. **`src/models.rs`**：`PlatformType` 加变体 + `ALL` 数组 + `display_name()`；
   官方 API 主机与 git 主机不同时，在 `PlatformEntry::git_host()` 加映射（如 `api.github.com → github.com`）。
2. **`src/app.rs`**：`official_api_base()` 与 `official_web_url()` 加官方地址（用于表单自动补全）。
3. **`src/providers/<platform>.rs`** 新文件，实现 `GitProvider` 六方法：
   - `fetch_repos`：分页拉取直到空页；**只返回当前令牌用户拥有的仓库**（owner 来自配置用户名
     或令牌，不得拉取他人/官方组织的仓库）；**只保留 admin 权限仓库**
     （Gitea/GitHub 为 `permissions.admin`，AtomGit 为单数 `permission.admin`，GitLab 服务端
     `min_access_level=40`；权限字段缺失时保守保留）；
     展示用 `full_name` 一律为 `org/repo` 全路径（含子孙级；Codeup 剥离首段组织名）；
   - `get_repo_details` / `repo_exists`：详情 200/404 判定；owner 一律可能是**多段路径**
     （末段为仓库名、其余全为归属，Codeup 可为 `<组织>/<团队>`），不得假设只有一段；
   - `update_repo_metadata`：description / website(或 homepage) / 可见性；
   - `create_repo`：owner 等于配置用户名走 user 端点，否则 orgs 端点（Codeup 为组织/群组匹配，
      **多段 owner 查不到群组时直接报错**，不得带空 `namespace_id` 静默建到组织根）；
      载荷必须携带源仓库描述（镜像「创建」确认窗与编辑器自动建仓均传入，不得留空）；
   - `delete_repo`：**必选、无默认拒绝**，路径段经 `encode_repo_path(owner, name)` 转义
     （`Codeup` 例外——要的是**内部数字 id**，先按「名字 + 完整归属路径」解析，未命中即报错且零 DELETE）；
     **成功判据随平台**（Gitea/Forgejo/GitHub 204、GitLab **202**、AtomGit 2xx、
     Codeup 还须 2xx 响应体 `result == true`——权限不足时平台回 200 + false）；
     非成功一律 `status_err_with_body(..., resp, &[token])` 透传平台原文，
     再经 `scope_hint` 在 **401/403** 追加所需权限说明（拼成单条消息）；
     **CNB 必须额外 `.header("x-cnb-identity-ticket", "")`**（空值也发，缺头即无法删除）；
   - **鉴权头格式随平台**（见下表）；`Client::builder().timeout(30s)`；
   - `Debug` 手动实现（token 脱敏）；base_url 归一化函数（含版本后缀处理）。
4. **`src/providers/mod.rs`**：`pub mod` 注册 + `for_entry` 分发 + `for_entry_maps_*` 工厂测试。
5. **mockito 单测**（放在同文件 `#[cfg(test)]`）：
   - 列表分页两页 + 空页停止（校验 query 与鉴权头）；
   - admin 过滤（一仓 admin=true 保留、admin=false 排除）；
   - 建仓载荷（user 与 orgs 各一例，PartialJson 校验；多段 owner 另有「群组未命中→报错且
     零 POST」「单段 owner 不查 namespaces」两例）；
   - repo_exists 404/200，并补一条「归属路径不同不得误判为存在」的多段 owner 用例；
   - `delete_repo` 两条：成功（断言方法/路径/**平台专有必带头**，如 CNB 的
     `x-cnb-identity-ticket` 空值、GitHub 的重定向跟随）+ 权限不足（断言**平台原文透传**、
     追加的 scope 提示存在、且**不含裸令牌**）；Codeup 另需「解析不到目标 → `expect(0)` 零 DELETE」
     与「200 + `result:false` → 上抛」两例；**CNB 三条用例（204 带头 / 401 `detail` / 403 票据文案）
     即使组织管控默认关闭、删除当前会被拒也保留**，锁定请求形态；
   - **不支持推送镜像的平台**（GitHub/CNB/Codeup，指**作为镜像载体**；不影响它们当其他平台的镜像目标）：
     `list/add/delete_push_mirror`
     三条都返回「不支持推送镜像」且 `expect(0)` 无任何请求发出；
   - base_url 归一化（官方/自建两种形态）；
   - `Debug` 不含裸令牌。
6. **表单自动补全**：若平台有官方 API/站点地址，在第 2 步补齐即自动生效。
7. **工件**：`openspec/changes/init-mirrord-app/specs/platform-providers/spec.md` 加 requirement
   （鉴权头 + 建仓端点场景）；`tasks.md` 加任务并勾选。

## serde 反序列化陷阱（重要教训）

- **alias 不能用于响应中会并存的同义字段**：Codeup 实测响应同时包含 `lastActivityAt` 与
  `updatedAt`、`path` 与 `pathWithNamespace`——把它们设为同一字段的别名会触发
  serde `duplicate field` 错误。同义字段一律声明为**独立字段**（取值时 `.or()` 合并）。
- **数值/字符串/布尔类型要按真实响应校准**（Codeup 组织 `id` 是 ObjectId 字符串而非数字；
  可见性是字符串 `"private"` 而非数字）。写 provider 前先用真实令牌 curl 一份响应样本核对。
- **响应可能同时出现蛇形与驼峰字段**（Codeup 的 `webUrl` 与 `httpUrlToRepo` 并非互斥），
  alias 仅用于单一形态的变体。

## 已有平台参考表

| 平台 | 类型值 | 鉴权头 | API 根（官方） | 建仓端点 | 删除端点 | 备注 |
| --- | --- | --- | --- | --- | --- | --- |
| Gitea/Forgejo | `gitea`/`forgejo` | `Authorization: token <t>` | 用户配置（如 `…/api/v1`） | `/api/v1/user/repos` 或 `/api/v1/orgs/{o}/repos` | `DELETE /api/v1/repos/{owner}/{repo}`（204；**端点形态推导，未实测**） | 同一实现；**推送镜像创建必带 `interval`（本项目恒发 `"0"` = 不进周期队列）+ `sync_on_commit` 恒真，勿再透传 AtomGit 的 `force` 概念**（漏 `interval` 必 400，两者皆假会得到永不推送的镜像） |
| GitHub | `github` | `Authorization: token <t>` + `Accept: application/vnd.github.v3+json` | `https://api.github.com` | `/user/repos` 或 `/orgs/{o}/repos` | `DELETE /repos/{owner}/{repo}`（需 `delete_repo` scope；改名后回 307 须跟随；**未实测**） | GHE 补 `/api/v3` |
| AtomGit | `atomgit` | `Authorization: Bearer <t>` | `https://api.atomgit.com/api/v5` | `/api/v5/user/repos` 或 `/api/v5/orgs/{o}/repos` | `DELETE /api/v5/repos/{owner}/{repo}`（**已实测有效**） | 建仓载荷 `public` 为数字；**更新载荷 `name` 必填、`private` 布尔、主页为 `homepage`**；推送镜像列表 `GET /repos/{o}/{r}/push_remote_mirrors`（**创建/删除走 `web-api/api/v2` + 网页令牌**，网页令牌**只能由用户从 F12 复制填入**，provider 内不留 OAuth 授权/换令牌代码；镜像 URL 为 base64 的带凭据目标地址）；**网页端内部 API 的项目寻址必须用数字 id**（`/api/v2/projects/{id}/…`，载荷 `project_id` 也是数字，id 取 `GET /repos/{o}/{r}` 的 `id`）——路径形式 `{owner}%2F{repo}` 在仓库名含点（如 `.github`）时会被 CloudWAF 拦成 **418 teapot**；**`name` 是显示名（如 `FlowAnvil`）、`path` 才是 API 寻址段（如 `.github`）：所有按仓库寻址的端点（详情/更新/删除/推送镜像）与网页地址一律用 `path`（缺失回退 `name`），`RepoSummary.name`/`RepoDetails.name` 也存 `path`**（用显示名会 404）；**更新载荷的 `name` 字段是显示名**，provider 先 GET 详情取回显示名再 PATCH，避免把显示名改成路径段；**归属一律取 `namespace.path`（`full_name` 首段），`owner.login` 是创建者——仓库转移到其他用户/组织后它不变，不得用于寻址或镜像目标初值**（用创建者路径可能命中同名的旧项目）；旧缓存启动时按 `full_name` 归一化 owner、按 `path` 归一化 name，刷新后写回 |
| CNB | `cnb` | `Authorization: <t>`（无前缀）+ `Accept: application/vnd.cnb.api+json` | `https://api.cnb.cool` | `/{owner}/-/repos` | `DELETE /{owner}/{repo}`（**无 `/-/`**；**必带 `x-cnb-identity-ticket`，空值也要发**；scope 不足回 **401** `detail` 而非 403；需 `repo-delete:rw`；**删除受组织「危险操作 → 允许通过 Open API 删除组织下资源」管控，默认关闭**，开关页见 `group_control_url`；实现按官方 curl 形态保留，开启后即生效） | 列表 `/{owner}/-/repos` |
| Codeup | `codeup` | `x-yunxiao-token: <t>` + `Referer`/`Origin: https://codeup.aliyun.com` | `https://openapi-rdc.aliyuncs.com` | `/oapi/v1/codeup/organizations/{orgId}/repositories` | `DELETE /oapi/v1/codeup/organizations/{orgId}/repositories/{repoId}`（**内部 id**；2xx 还要 `result==true`；**未实测**） | 三步：组织→群组→建仓（**多段 owner 未命中群组即报错**，不带空 `namespace_id`）；**更新用 PUT** `/repositories/{repoId}`（PATCH 404）；仓库列表为直接数组；**不能作为推送镜像的载体**（其仓库无镜像配置能力，provider 三条镜像操作直接拒绝），但**可作为其他平台仓库的镜像目标**；镜像路径首段用平台条目的「团队前缀」补全 |
| GitLab | `gitlab` | `PRIVATE-TOKEN: <t>` | `https://gitlab.com/api/v4` | `/api/v4/projects`（owner≠用户名时经 `/namespaces?search=` 取 namespace_id） | `DELETE /api/v4/projects/{url-encoded path}`（**202 即成功**，进回收站；需 `api` scope + Owner；**未实测**） | 列表用 `min_access_level=40` 服务端过滤；路径参数 `/` 编码 `%2F`；**令牌需 `api` scope**（只读 scope 会导致写操作 403） |

## 未实现 / 待验证清单

- **AtomGit 的 `owner` 是创建者**：真实响应 `owner.login` 与 `namespace.path` 可不同（如 `servless/filetas` 的 `owner.login=jetsung`），仓库转移后前者不变；归属一律取 `namespace.path`，缺失时取 `full_name` 去掉末段。已用只读探测确认 `/repos/{namespace}/{path}` 的详情与推送镜像列表端点均可用（`/repos/{creator}/{path}` 可能命中同名旧项目）。
- CNB 的列表端点已实测（`/user/repos`），详情/更新端点为**推导假设**（实测 `/{owner}/{repo}` 路由
  存在，403 为令牌 scope 缺 `repo-basic-info:r`）；Codeup 建仓载荷为推导、**更新端点已实测（PUT）**。
- **令牌 scope 是常见故障源**：CNB 需 `repo-basic-info:r` 等；GitLab 需 `api`（写操作）；
  403 时错误信息已附带提示，用户需重新生成对应权限的令牌。
  **CNB 的 scope 不足回 401 而非 403**（`{"detail":"…Not enough scope. Required permissions: repository:rw","status":401}`），
  删除还需 `repo-delete:rw`；`scope_hint` 已同时认 401/403。
- **删除端点仅 AtomGit 实测**（真实删除成功，返回 2xx）：GitHub/GitLab/Gitea/Forgejo/Codeup
  形态为文档推导。**CNB 的删除路径已按官方 curl 实现，但实测仍被拒——根因是组织「危险操作 →
  允许通过 Open API 删除组织下资源」默认关闭**（不是代码、也不是令牌问题）：
  该开关无查询 API，需用户到 `{站点}/{组织}/-/settings/groupControl` 手动开启；
  删除确认窗已给出说明行与一键跳转，开启后当前实现即正常生效。
  首次使用请拿一次性测试仓库验证。
- **验证红线（事故教训）**：**不得**在用户真实桌面（`DISPLAY=:0`）启动本应用并模拟点击来做「端到端验证」——
  应用加载的是真实令牌，误点删除即真实销毁远端仓库且不可恢复。验证一律以
  `cargo test` + `cargo clippy --all-targets` 的 mockito 断言为准，GUI 交给用户自测。
- `openapi/atomgit.json` 内容有误（实为无关的 unidns 规范），待替换。
