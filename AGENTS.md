# mirrord 项目约束与开发指南

面向 AI Agent 与后续开发者。本文件描述 mirrord（多平台 Git 仓库纯 API 管理器）的固定约束、
技术栈与 UI 约定，以及**新增平台 provider 的标准清单**。

## 技术栈（Tauri 2 迁移后）

- **架构**：Rust 后端（`src/`）+ Web 前端（`frontend/`，Vite + React + TypeScript）。
  UI 渲染栈为 WebView（Linux webkit2gtk），Rust 侧专注平台 API、配置/缓存与异步任务。
- **后端模块**：`main.rs`（tauri::Builder 入口、托盘、关闭拦截）、`commands.rs`（全部
  `#[tauri::command]` 薄壳，`Result<T, String>`）、`tasks.rs`（tokio 异步任务 + 事件发射）、
  `events.rs`（事件载荷，禁止携带裸令牌）、`logic.rs`（纯函数：路径推导/搜索排序/官方地址）、
  `providers/**`、`models.rs`、`config.rs`、`cache.rs`、`tray.rs`（Tauri 托盘 + TrayFlags 降级标志）。
- **IPC 边界**：命令走请求/响应（前端 `invoke`），后台进展走事件（后端 `emit` → 前端 `listen`）：
  `progress`、`repos-loaded`、`repo-details-loaded`、`repo-updated`、`repo-deleted`、
  `mirrors-loaded`、`target-repo-checked`、`operation-result`。事件载荷定义以 `events.rs` 为准，
  前端 `types.ts` 手写对应 interface（snake_case），以契约测试（`contract.test.ts`）对齐。
- **前端结构**：`api.ts`（invoke/listen 封装）、`types.ts`（线缆类型）、`components/`
  （Modal、Toast、PopoverMenu、PlatformSidebar、TopBar、RepoTable、RepoTooltipCard、
  RepoTooltipCard、PlatformDialog、ProxyManagerDialog、AboutDialog、RepoEditDialog、MirrorTab、
  CreateTargetConfirm、RepoDeleteConfirm）、`utils/`（repo-filter、mirror-path、display）。
- **类型对齐**：Rust serde 结构即线缆格式；后端新增字段时同步更新 `types.ts` 与契约测试。

## 核心约束（不可违反）

1. **纯 API 管理器**：绝不执行本地 `git` 命令（clone/push/…）；所有仓库操作仅通过远程平台 REST API。
   唯一允许的子进程调用是 `commands::open_in_browser`（xdg-open/open/cmd start）；
   前端一律 `invoke("open_in_browser", …)`，**不得**用 `<a target="_blank">`、`window.open` 等
   WebView 通道自行唤起浏览器。
2. **令牌脱敏**：UI 显示与 `tracing` 日志中的令牌必须经 `mask_token()`/`PlatformEntry::masked_token()`
   （仅末 4 位可见）；provider 的 `Debug` 手动实现且不得输出裸令牌；`authenticated_clone_url()`
   含明文令牌，仅供导出，禁止写入日志或 UI 常驻文本。前端 `PlatformView` 不含明文令牌；
   事件载荷推送到前端前镜像 URL 必须经 `events::sanitize_mirrors` 剥除凭据段。
3. **界面渲染永不阻塞**：所有平台 API 请求在 Rust 后端异步任务（`tauri::async_runtime::spawn`）
   中执行，结果经事件推送到前端；共享状态 `commands::SharedState`（`Arc<Mutex<AppStateHolder>>`），
   **任务体内不持锁**（只在读写快照的短临界区内加锁）。前端不直接接触令牌组装/镜像 URL 生成。
4. **配置原子写盘**：经 `craft_atomic`（staging 同目录 + fsync + 私有权限 0600），
   配置与缓存统一（见 `config.rs`/`cache.rs`）。
5. **强类型、零 unwrap**：错误经 `anyhow` 上抛，命令层转 `Result<T, String>` 透传中文文案与
   平台原文；前端在 toast/窗体内显示错误。
6. **配置向后兼容**：`PlatformEntry` 新增字段必须 `#[serde(default)]`。
7. **仓库列表语义**：`fetch_repos` 只返回**当前令牌用户拥有的仓库**——owner 必须来自配置的
   用户名或令牌本身（CNB 的 `/{owner}/-/repos` 填错用户名会拉到他人/官方组织的仓库）。
   列表展示使用 `path`（`org/repo` 格式，含子孙级，如 GitLab/Codeup 子群组）；
   **Codeup 例外**：`pathWithNamespace` 需剥离首段组织名（组织与内部群组常同名，显示冗余，
   仅剥离显示层，数据层保留完整归属路径供详情/更新 API 使用）。
8. **限流自动退避**：所有 provider 调用点必须包在 `rate_limited!(&app, || provider.…)` 里
   （`tasks.rs` 顶部的宏，转调 `providers::retry_on_rate_limit`）：命中 429/限流文案时
   3s→20s 指数退避、累计不超过 120s 窗口，等待期间经 `progress` 事件回推 UI 提示；
   判定函数 `providers::is_rate_limited` 只认限流，其他错误（401/403/404/网络）直接上抛不重试。
   `retry_on_rate_limit` 与 AtomGit 的镜像排队都依赖 `tokio::time::sleep`，
   故 `Cargo.toml` 的 tokio features **必须含 `"time"`**。
9. **AtomGit 镜像写入节流与总量上限**：平台另有「单个仓库同时最多 5 条推送镜像」的
   总量限制（`MIRROR_TOTAL_LIMIT`，与速率上限是两个独立数字），已达 5 条时前端禁用该行的
   「添加」（「移除」仍可用）且后端 `spawn_add_mirror` 在发请求前再拦一道；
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
   前端不自己分块（镜像增删为行内单条即时执行），限额内的等待全部由 provider
   在请求发起前完成，前端不重复实现计时逻辑；`MIRROR_WRITE_LIMIT` 因此收回模块私有。
10. **删除仓库只走远端 API**：`GitProvider::delete_repo` 是**必选方法**（无默认拒绝实现）——
    删除是仓库管理的基本操作，每个平台必须各自表态端点形态；实现侧一律
    `status_err_with_body` 透传平台原文 + `scope_hint`（**401 与 403 都追加权限提示**，
    CNB 实测 scope 不足回 **401** 而非 403），**不得吞掉响应体**；
    `body_reason` 认 `message`/`detail`/`error`/`error_message` 四种字段名
    （CNB 用 `detail`、GitHub 用 `error`、AtomGit 用 `error_message`），非 JSON 时退回原文。
    **CNB 删除被拒的真实原因不是代码/令牌，而是组织管控**：CNB 把「通过 Open API 删除组织下资源」
    归入「危险操作」且**默认关闭**，设置页 `{站点}/{组织}/-/settings/groupControl`
    （`PlatformEntry::group_control_url(owner)`，多级归属取路径**首段**的顶层组织，非 CNB 返回 `None`）。
    约定：provider **照常发请求**（scope 提示里点名该开关），前端在**删除确认窗**为该平台
    多渲染一行说明 + 「前往组织管控设置」按钮（经 `invoke("open_in_browser")` 跳转）；
    **不要改成零请求拒绝、也不要给入口加能力门禁**，更不要删掉 `IDENTITY_TICKET_HEADER`。

## UI 约定（Tauri/React 实现侧）

> [SPEC.md](SPEC.md) 是**语言无关的完整功能规范**（依据它可用任何语言复刻本项目）；
> 本节为 Tauri/React 实现侧约束，与 SPEC.md 同步维护，功能行为冲突时以 SPEC.md 为准。

- **布局**：两栏 + 顶栏——左侧平台栏（`PlatformSidebar`，宽度拖拽 200~1/3 窗宽；
  平台条目 HTML5 拖拽排序，drop 后经 `reorder_platforms` 命令重排落盘，乐观更新失败回滚）+ 顶栏（`TopBar`）+
  中央仓库表（`RepoTable`，`table-layout: fixed`；仓库列 `min-width: 220px`、最后更新列
  `white-space: nowrap`、描述默认截断 30 字符 + 最大化完整折行——最大化状态由父层监听窗口给出）；
  **没有独立的右侧编辑器面板**——仓库编辑唯一入口是右键菜单「编辑」打开的
  仓库编辑弹窗（`RepoEditDialog`）；单击仓库仅行高亮选中。
- **仓库列表批量设置镜像**（`BatchMirrorDialog`，主窗口仓库表勾选 → 工具行按钮打开）：
  仓库表首列为勾选框（`checkedSet` 按 `full_name` 键控；搜索过滤不清除、切平台清空；
  Shift 圈定由 `repo-filter.applyCheckRange` 纯函数完成，RepoTable 只回调
  `onToggleCheck(repo, shiftKey)`）；批次**逐仓库逐平台串行**由 `App.tsx` 的
  `runBatch` 驱动（复用单条命令与节流；行间 `await` 挂起的 `operation-result`/
  `TargetRepoChecked` 事件——同一时刻仅一项执行，事件归属由互斥保证；
  resolver 存于 `batchOpResolverRef`/`batchRepoCheckRef`，监听器优先消费后走单条流程）；
  更新密钥 = 先删后加（provider 无 update 接口）；批次锁定由 `batchRunning` 承担；
  既有镜像认领与单条流程同规则——`matchRef` 经 `mirrorOwnedByPlatform` 主机一致即认领
  （不依赖 `web_url`，`base_url` 归一化主机；路径改过也回填并提供「移除」）。
- **组织名映射**（`PlatformEntry.org_map: Vec<OrgMapRule>`，`#[serde(default)]`；
  编辑平台以多行 `源组织=目标组织` 维护，`parseOrgMapText` 非法行忽略、整体覆盖保存）：
  镜像目标路径推导时源归属的组织段（首段）经该平台映射替换——前后端同名函数
  `applyOrgMap`/`apply_org_map` 单测对齐（仅首段，子群组段不替换）。
- **手型光标**：全局 CSS `button, [role="button"], [role="tab"], select { cursor: pointer }`，
  不逐控件设置。
- **Modal（`components/Modal.tsx`）**：居中、半透明 backdrop、**背景点击与 Esc 不关闭**
  （避免误触丢失输入），关闭仅经窗体内按钮；多层弹窗按挂载顺序叠放（同 z-index 后挂载在上）。
  唯一例外是浮出菜单（`PopoverMenu`）：非模态、无遮罩、点外/Esc/再点入口收起，
  菜单项点击**先收起再触发**（收起经 `MenuCloseContext` 注入）。
- **toast（`components/Toast.tsx`）**：三形态（success/error/sticky）；停留时长用单一常量
  `TOAST_LIFETIME_MS = 4000`——错误与普通提示一律用它，错误不再单独延长；
  sticky（进行中）保持显示直到后续结果顶替；显示期间**同源全屏拦截层**冻结底层全部交互
  （点击/拖拽/滚轮/hover，含所有弹窗），拦截层与浮层同源：toast 存在即存在，超时或结果
  顶替后一并消失；**手动关闭圆形「✕」仅 success/error 形态渲染，sticky（执行中）不可
  手动关闭**（防止任务执行期间被误点/恶意中断，只能由结果顶替）；z-index（200）高于
  所有 Modal（100）。
- **仓库表交互**：仓库名单击选中、右键上下文菜单（访问/编辑/删除——删除**只打开确认窗**）；
  悬停弹出结构化详情卡片（`RepoTooltipCard`，限宽 420px，移开自动隐藏）：镜像地址经
  `sanitizeMirrorUrl` 剥除凭据、失败计数 >0 用警示色；能力矩阵 `supportsPushMirrors` 与后端一致。
- **仓库编辑弹窗（`RepoEditDialog`，宽度固定 640）**：标签页式（`role="tab"`）——
  「仓库信息」（保存直推上游，主页空串回传 `null` 表示清空；草稿在打开/切换仓库时初始化，
  编辑期间详情响应**不覆盖**草稿）与「仓库镜像」（`MirrorTab`，仅源平台支持推送镜像时渲染）。
  「访问」按钮常驻标签页行最右侧，目标随激活页签：信息页签开仓库页面；镜像页签开镜像设置页
  （`mirrorSettingsUrl`：AtomGit `/setting/mirror`、Gitea/Forgejo `/settings`、
  GitLab `/-/settings/repository#js-push-remote-settings`）。
- **镜像标签（`MirrorTab`）**：镜像列表三列（地址/强制/失败，占位态高度恒定=表头 22 + 两行 24×2）；
  目标平台表格六列（平台/平台类型/目标仓库/添加·移除/访问/创建），**表头只写前三列**，
  动作列留空占位；列宽恒定 + `mt-clip` 裁剪 + `title` 悬停全文；数据源为全量平台（排除源平台自身，
  **能力门禁只判源平台**，不得在目标侧过滤）；「添加·移除」文案由
  `mirrorOwnedByPlatform` 匹配决定（**主机一致即认领**：已存在镜像无论目标路径改过
  都在本行显示并提供「移除」；严格版 `mirrorBelongsTo` 仅用于创建去重。移除=警示色
  `MIRROR_REMOVE_COLOR`，禁用态必须不保留强调色）；
  目标行路径初值 `defaultMirrorTargetPath`（跟随源仓库归属；Codeup 三段，团队前缀见
  `normalizeCodeupTargetPath`）；单仓满 5 条禁用「添加」；目标平台用户名为空时点击「添加」
  **仅提示补填、不发请求**；单次操作执行期锁定整个弹窗（`red-lock` 覆盖层）+ 底边唯一进度指示。
  路径推导 TS 纯函数（`utils/mirror-path.ts`）与 Rust `logic.rs` 用相同样例对齐单测；
  镜像 URL 组装（含凭据）仍只发生在 Rust 后端。
- **创建流程**：「创建」→ `check_target_repo` 异步检测 → 已存在仅提示，不存在打开
  `CreateTargetConfirm`（字段名加粗逐行、可见性默认公开）→ `create_target_repo`；
  载荷携带源仓库描述（后端组装）；创建前经 `mirrorBelongsTo` 去重，命中仅提示不重复创建；
  检测/建仓均不自动设置镜像。
- **仓库删除确认窗（`RepoDeleteConfirm`）**：GitLab 回收站提示；CNB 组织管控说明 +
  「前往组织管控设置」跳转（`groupControlUrl` 仅 CNB 非空）；确认后 `delete_repo`（删除与刷新
  互斥由后端 `repo_deleting` 标志保证，成功/失败两个出口都复位；写盘失败由后端回滚内存并提示）。
- **托盘与窗口（`tray.rs`/`main.rs`）**：Tauri 托盘 API——菜单「打开 / 隐藏」「退出」，
  左键单击 `show + unminimize + set_focus`；创建失败 `tracing::warn!` 降级
  （`TrayFlags { has_tray }`）；关闭拦截：`CloseRequested` → `logic::should_hide_on_close`
  判定（有托盘则 `prevent_close` + `hide()`，无托盘直接退出），托盘「退出」直接 `app.exit(0)`。
  不再保留 qdbus/wmctrl 旧脚本；窗口图标经 `tauri.conf.json` bundle 配置 +
  `assets/linux/mirrord.desktop`（`StartupWMClass=mirrord`）生效。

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
2. **`src/logic.rs`**：`official_api_base()` 与 `official_web_url()` 加官方地址（用于表单自动补全；
   前端 `PlatformDialog` 经 `official_urls` 命令读取）。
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
   - **鉴权头格式随平台**（见下表）；所有请求经 `providers::ApiClient`（包装 `reqwest::Client`，
     每个请求注入 `RequestBuilder::timeout` **总超时**——`ClientBuilder::timeout` 只是
     connect/read/write 空闲超时，服务端持续慢速吐数据时永不触发，不是总超时）；
     超时为**全局可配置**（模块级 `AtomicU64` 状态，模式同 `MIRROR_WRITES`；默认 30 秒，启动时从
     `config.request_timeout_secs` 初始化，「全局设置」保存后 `set_request_timeout_secs`
     立即生效——`for_entry`/各 provider 构造签名不受影响）；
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
6. **表单自动补全**：若平台有官方 API/站点地址，在第 2 步补齐即自动生效（经 `official_urls` 命令）。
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

> **归属解析统一规则**：`RepoSummary.owner` 一律从平台的完整归属路径字段去末段推导
> （AtomGit `namespace.path`、CNB `path`、Gitea/Forgejo/GitHub `full_name`、
> GitLab `path_with_namespace`、Codeup `pathWithNamespace`，共享 `providers::owner_from_full_name`），
> 响应的 `owner` 字段仅作兜底——AtomGit/CNB 上它可能是创建者，仓库转移后不更新；
> GitLab/Codeup 本就从归属路径推导，无需改动。仓库转移后刷新列表即跟随新归属。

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
- **Tauri 迁移待实机验证**：托盘（左键唤回、菜单打开/隐藏）、关闭到托盘与恢复、
  WebView 窗口在各 Linux 桌面环境的行为——GUI 行为由用户按 SPEC.md 自测。
- **验证红线（事故教训）**：**不得**在用户真实桌面（`DISPLAY=:0`）启动本应用并模拟点击来做「端到端验证」——
  应用加载的是真实令牌，误点删除即真实销毁远端仓库且不可恢复。验证一律以
  `cargo test` + `cargo clippy --all-targets`（后端 mockito 断言）与前端 `tsc` + `vitest`
  + `npm run build` 为准，GUI 交给用户自测。
- `openapi/atomgit.json` 内容有误（实为无关的 unidns 规范），待替换。
