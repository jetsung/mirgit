# MirGit 项目约束与开发指南

面向 AI Agent 与后续开发者。本文件描述 MirGit（多平台 Git 仓库纯 API 管理器）的固定约束、
技术栈与 UI 约定，以及**新增平台 provider 的标准清单**。

## 技术栈（Web 架构，migrate-to-web-app 后）

- **架构**：纯 Web 应用——axum 后端（`src/web/`，数据库持久化：SQLite / PostgreSQL / MySQL）+ 前端（`frontend/`，
  Astro + TypeScript，纯 Astro 多页 + 原生 DOM，无 React）。单二进制部署，前端产物经 rust-embed 编译期嵌入
  （`frontend/dist`，astro build 输出），浏览器访问即用；服务端**零子进程**。
  PWA：`frontend/public/` 的 `manifest.webmanifest`、`sw.js`、`icon-192/512.png` 随构建进入 dist；
  `src/lib/pwa.ts` 仅生产构建注册 SW（导航网络优先、静态资源缓存优先，`/api/` 不拦截），
  `web/mod.rs` 的 `lookup_mime` 须覆盖 `application/manifest+json`（参考 unidns）。
- **后端模块**：`main.rs`（CLI 子命令 init/reset-password/version/help、日志/配置/DB 初始化、
  `axum::serve` + 优雅停机）、
  `web/mod.rs`（路由装配、REST handler、SSE、静态资源）、`web/auth.rs`（argon2 口令 +
  tower-sessions 会话：setup/login/logout/status）、`db.rs`（sqlx `Any` 连接池：
  SQLite / PostgreSQL / MySQL；按后端迁移 `migrations/{sqlite,postgres,mysql}/` +
  `platforms`/`settings`/`auth`/`repo_cache` 存取；SQL 模板用 `?` 占位符，PostgreSQL
  经 `adapt_sql` 改写为 `$1..$n`，MySQL 用反引号 `key` 与 `ON DUPLICATE KEY UPDATE`）、
  `repo_cache.rs`（仓库列表缓存：数据库 `repo_cache` 表为主数据，写库后再同步
  Redis / Valkey Hash `mirgit:repo_cache`，启动时从数据库加载并回填；支持
  `redis://` / `rediss://` / `valkey://` / `valkeys://`）、
  `commands.rs`（对外 DTO 如 `PlatformView` 与纯业务函数）、`tasks.rs`（tokio 异步任务，
  结果经 SSE 事件回推；同时暴露 `execute_*` 共享执行函数供 MCP 工具直接调用）、
  `events.rs`（事件载荷，禁止携带裸令牌）、`logic.rs`（纯函数）、
  `mcp/**`（MCP 服务：`mod.rs` axum handler 与 JSON-RPC 分发、`protocol.rs` 信封/错误码/版本协商、
  `token.rs` 令牌解析/生成/常量时间比较、`tools.rs` 15 个工具 schema 与分发、`resources.rs`
  只读资源与模板）、`providers/**`、`models.rs`、`config.rs`（`config.toml` + 环境变量）。
- **通信边界**：命令走请求/响应（前端 `api.call` = fetch，非 2xx 抛后端 `{"message"}` 文案），
  后台进展走 SSE（后端 broadcast → `GET /api/events` → 前端单例 `EventSource`，消息格式
  `"{event_name}|{json_body}"`）：`progress`、`repos-loaded`、`repo-details-loaded`、
  `repo-updated`、`repo-deleted`、`repo-transferred`、`mirrors-loaded`、`target-repo-checked`、`operation-result`。
  事件载荷定义以 `events.rs` 为准，前端 `types.ts` 手写对应 interface（snake_case），
  以契约测试（`contract.test.ts`）对齐。
- **REST 端点**（业务路由统一挂 `require_auth` 中间件）：`/api/config`、`/api/platforms`、
  `/api/platforms/reorder`、`/api/platforms/{id}`、`/api/settings`、
  `/api/select-platform`、`/api/selected-platform`、`/api/repos`、`/api/refresh-repos`、
  `/api/fetch-repo-details`、`/api/update-repo`、`/api/delete-repo`、`/api/repo-deleting`、
  `/api/transfer-repo`、`/api/repo-transferring`、
  `/api/list-mirrors`、`/api/add-mirror`、`/api/remove-mirror`、`/api/mirror-applying`、
  `/api/check-target-repo`、`/api/create-target-repo`、`/api/open-in-browser`、`/api/events`、
  `/api/token`；
  公开端点：`/api/auth/*`、`/api/official-urls/{platform_type}`、`/api/version`、`/`、
  `/login`、`/setup`、`/app`（Astro 多页入口）、`/favicon.ico`、`/{*path}` 静态资源、
  **根路径 `/mcp`**（POST 为 MCP 无状态 Streamable HTTP 端点，自带 Bearer 认证与 Origin 校验；
  业务路由 `require_auth` 接受会话 Cookie 或同一访问令牌的 `Authorization: Bearer`；
  GET/DELETE 返回 405 + `Allow: POST`，不走会话中间件）。
- **前端结构**（Astro 多页，参考 unidns）：`src/pages/{index,login,setup,app}.astro`
  （`index` 按登录态重定向 `/setup`/`/login`/`/app`；`login`/`setup` 共用
  `components/AuthLayout.astro`；`app.astro` 静态骨架 + 脚本引导）、
  `lib/app.ts`（主应用状态/渲染/SSE/批量驱动器）、`lib/ui.ts`（esc/toast/popover/modal）、
  `lib/dialogs.ts`（平台弹窗/确认窗/全局设置含访问令牌与 MCP 服务区块）、`lib/repo-edit.ts`（仓库编辑+MirrorTab）、
  `lib/batch.ts`（批量设置镜像）、`api.ts`（fetch + EventSource 封装，`openInBrowser` 返回 URL
  后自行 `window.open`）、`types.ts`（线缆类型）、`components/*.css`（各弹窗/组件样式）、
  `utils/`（repo-filter、mirror-path、display）。前端无框架组件与 React 依赖。
- **类型对齐**：Rust serde 结构即线缆格式；后端新增字段时同步更新 `types.ts` 与契约测试。
- **部署与 CI**：`docker/Dockerfile`（官方源）/`docker/CN.Dockerfile`（国内源）三阶段构建
  （node 前端 → rust musl 静态 → distroless nonroot）；`docker/compose.yaml` 映射 18686、
  挂载 `./data:/app/data`，内含 PostgreSQL / MySQL 示例服务（profiles `postgres` / `mysql`，
  默认 SQLite；`MIRGIT_DATABASE_URL` 按 URL scheme 切换）；官方镜像 `ghcr.io/jetsung/mirgit:latest`。GitHub Actions
  （`.github/workflows/`，前端构建复合 action `.github/actions/build-frontend`）：
  `ci.yml`（前端 typecheck/test/build + Rust fmt/clippy/test）、`docker-dev.yml`（`dev*`
  分支 → GHCR `:dev` 多架构清单）、`docker-release.yml`（tag/手工触发 → `:<version>` +
  `:latest`；配置 secrets 后可选同步 Docker Hub / 阿里云 ACR / 腾讯云 TCR）、
  `release.yml`（`vX.Y.Z`/`-beta*`/`-rc*` tag 或手工指定 tag → GitHub Release 多平台二进制
  Linux gnu/musl + macOS + Windows 与 SHA256SUMS；`vars.BUILD_EXTRA=true` 时经 workflow_call
  调 `release-extra.yml` 追加 loongarch64/riscv64 交叉构建）、`release-linux-prerelease.yml`
  （`-alpha*`/`-preview*` 标签仅构建验证，不发 Release）、`docs.yml`（`docs/**` 与
  `zensical.toml` 变更 → zensical 构建 `docs/` → `site/` 并发布 gh-pages，可选 SSH/EdgeOne）；
  文档站点：`docs/`（zensical 文档源：index、01–06 教程、上游平台 API `API.md`、
  REST 契约 `openapi.yaml`、完整规范 `SPEC.md`）+ `zensical.toml`；
  本地开发用 `justfile`（backend/frontend/dev/check/build/docs-build/docs-serve/docker/stop）。

## 核心约束（不可违反）

1. **纯 API 管理器**：绝不执行本地 `git` 命令（clone/push/…）；所有仓库操作仅通过远程平台 REST API。
   服务端**零子进程**：`open_in_browser` handler 只解析并回传目标 URL，
   前端 `api.openInBrowser(url)` 自行 `window.open(url, "_blank", "noopener")`；
   **不得**在服务端执行 xdg-open 等外部命令。
2. **服务端仅输出 JSON/SSE/静态资源，UI 全部在前端**：axum 后端只提供 REST JSON、
   `/api/events` SSE 与 rust-embed 静态资源（SPA 入口）；所有界面交互、表单校验、
   弹窗与路由切换均由 `frontend/`（Astro 多页 + 原生 TS）实现，服务端不渲染 HTML 片段、
   不注入 UI 状态，也不保留任何代理/隧道等网络中转能力（出站直连，代理请在本机网络层解决）。
3. **令牌脱敏**：UI 显示与 `tracing` 日志中的令牌必须经 `mask_token()`/`PlatformEntry::masked_token()`
   （仅末 4 位可见）；provider 的 `Debug` 手动实现且不得输出裸令牌；`authenticated_clone_url()`
   含明文令牌，仅供导出，禁止写入日志或 UI 常驻文本。前端 `PlatformView` 不含明文令牌；
   事件载荷推送到前端前镜像 URL 必须经 `events::sanitize_mirrors` 剥除凭据段。
4. **界面渲染永不阻塞**：所有平台 API 请求在 `tokio::spawn` 任务中执行，结果经 SSE 事件推送；
   共享状态 `web::SharedState`（`Arc<Mutex<AppStateHolder>>` + sqlx 连接池 + 仓库缓存后端 + EventHub），
   **任务体与 axum handler 内锁守卫不得跨 `.await`**——模式为「锁内校验 + 内存变更 +
   `clone()` 快照 → drop 守卫 → 锁外 await 落库」。前端不直接接触令牌组装/镜像 URL 生成。
5. **持久化**：业务数据存数据库（`db.rs`：默认 SQLite `<data_dir>/mirgit.db`，可用
   `database_url` / `MIRGIT_DATABASE_URL` 指向 PostgreSQL / MySQL；`sqlx::migrate!`
   启动时按后端执行 `migrations/{sqlite,postgres,mysql}/`）；服务配置 `config.toml`
   （`MIRGIT_CONFIG` 指定路径，默认当前目录）读取优先级默认值 < 文件 < 环境变量
   （`MIRGIT_LISTEN`/`MIRGIT_DATA_DIR`/`MIRGIT_DATABASE_URL`（兼容 `DATABASE_URL`，前者优先）/
   `MIRGIT_CACHE_URL`（兼容 `REDIS_URL`，前者优先）/ `MIRGIT_ADMIN_PASSWORD`）。
   仓库列表缓存始终落数据库 `repo_cache` 表（进程内 `repos_cache` 为读热缓存）；
   配置 `MIRGIT_CACHE_URL` / `REDIS_URL` 后额外同步 Redis / Valkey（Hash 键
   `mirgit:repo_cache`）：写路径固定顺序「入库 → 同步 Redis（HSET/HDEL）→ 推送前端」，
   Redis 写失败仅告警、不回滚入库；启动时从数据库加载（真源）并原子回填 Redis；
   已配置但连接失败则启动报错（不静默降级）。
6. **强类型、零 unwrap**：错误经 `anyhow` 上抛，handler 层转 `biz_error`（400 + `{"message"}`
   中文文案）透传平台原文；前端在 toast/窗体内显示错误。
7. **配置向后兼容**：`PlatformEntry` 新增字段必须 `#[serde(default)]`。
8. **仓库列表语义**：`fetch_repos` 只返回**当前令牌用户拥有的仓库**——owner 必须来自配置的
   用户名或令牌本身（CNB 的 `/{owner}/-/repos` 填错用户名会拉到他人/官方组织的仓库）。
   列表展示使用 `path`（`org/repo` 格式，含子孙级，如 GitLab/Codeup 子群组）；
   **Codeup 例外**：`pathWithNamespace` 需剥离首段组织名（组织与内部群组常同名，显示冗余，
   仅剥离显示层，数据层保留完整归属路径供详情/更新 API 使用）。
9. **限流自动退避**：所有 provider 调用点必须包在 `rate_limited!(&app, || provider.…)` 里
   （`tasks.rs` 顶部的宏，转调 `providers::retry_on_rate_limit`）：命中 429/限流文案时
   3s→20s 指数退避、累计不超过 120s 窗口，等待期间经 `progress` 事件回推 UI 提示；
   判定函数 `providers::is_rate_limited` 只认限流，其他错误（401/403/404/网络）直接上抛不重试。
   `retry_on_rate_limit` 与 AtomGit 的镜像排队都依赖 `tokio::time::sleep`，
   故 `Cargo.toml` 的 tokio features **必须含 `"time"`**。
10. **AtomGit 镜像写入节流与总量上限**：平台另有「单个仓库同时最多 5 条推送镜像」的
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
11. **删除仓库只走远端 API**：`GitProvider::delete_repo` 是**必选方法**（无默认拒绝实现）——
    删除是仓库管理的基本操作，每个平台必须各自表态端点形态；实现侧一律
    `status_err_with_body` 透传平台原文 + `scope_hint`（**401 与 403 都追加权限提示**，
    CNB 实测 scope 不足回 **401** 而非 403），**不得吞掉响应体**；
    `body_reason` 认 `message`/`detail`/`error`/`error_message` 四种字段名
    （CNB 用 `detail`、GitHub 用 `error`、AtomGit 用 `error_message`），非 JSON 时退回原文。
    **CNB 删除被拒的真实原因不是代码/令牌，而是组织管控**：CNB 把「通过 Open API 删除组织下资源」
    归入「危险操作」且**默认关闭**，设置页 `{站点}/{组织}/-/settings/groupControl`
    （`PlatformEntry::group_control_url(owner)`，多级归属取路径**首段**的顶层组织，非 CNB 返回 `None`）。
    约定：provider **照常发请求**（scope 提示里点名该开关），前端在**删除确认窗**为该平台
    多渲染一行说明 + 「前往组织管控设置」按钮（经 `api.openInBrowser` 跳转）；
    **不要改成零请求拒绝、也不要给入口加能力门禁**，更不要删掉 `IDENTITY_TICKET_HEADER`。
12. **MCP 服务（根路径 `/mcp`）**：
    - 无状态 Streamable HTTP + 手写 JSON-RPC 2.0 子集（2025-era：`2025-11-25` > `2025-06-18` >
      `2025-03-26`），不分配 `Mcp-Session-Id`、不提供 SSE 流/批量数组/会话删除；`GET`/`DELETE /mcp`
      返回 405 + `Allow: POST`；无 `id` 通知返回 202 空体；非法 JSON 返回 HTTP 400 + `-32700`；
      其余 JSON-RPC 错误（`-32600`/`-32601`/`-32602`）为 HTTP 200 error 响应。
    - 认证：`Authorization: Bearer <token>`（scheme 大小写不敏感）；令牌**只来自数据库
      `settings.mcp_token`**（由设置页生成，不提供环境变量/配置文件入口）；未配置时恒 401；
      缺失/错误/未配置统一 401 + `WWW-Authenticate: Bearer`；比较用常量时间。
      同一令牌也可经 `Authorization: Bearer` 访问受保护的 REST API（`require_auth` 同时接受
      会话 Cookie 或 Bearer 令牌）。
    - **Origin 校验在认证之前**：有 `Origin` 且其 `host[:port]` 与 `Host` 不一致、或 `Origin: null`、
      非 http(s)、带路径 → 403；无 `Origin` 放行（不校验 scheme）。
    - 令牌：`mgt_` + 64 hex；脱敏沿用 `mask_token()`（`****` + 末 4 位）；明文仅在
      `POST /api/token` 响应返回一次，`GET /api/token`、日志、错误文案、事件/资源一律脱敏。
      管理端点（会话或 Bearer 认证）：`GET /api/token` → `{enabled, source, masked_token}`
      （source 枚举 `settings`/`none`）；`POST /api/token` → `{token, masked_token, source}`；
      `DELETE /api/token` → `{ok: true}`（清除数据库令牌后 `/mcp` 与 Bearer API 鉴权均失效）。
    - 工具（15 个，snake_case，手写 JSON Schema + `annotations` 三项）：`list_platforms`、
      `list_repos`、`get_repo_details`、`get_settings`、`update_repo`、`create_repo`、
      `delete_repo`（`confirm != true` 返回 `isError` 且零请求）、`transfer_repo`
      （`confirm != true` 返回 `isError` 且零请求）、`list_mirrors`、`add_mirror`、
      `remove_mirror`、`update_settings`、`update_platform`、`create_platform`、
      `delete_platform`（`confirm != true` 返回 `isError` 且零副作用）。**所有工具必须复用 `tasks::execute_*` 共享执行函数**
      （限流退避、互斥标志、缓存落库/Redis、SSE 事件一致；平台保存复用 `tasks::execute_save_platform`，平台删除复用 `tasks::execute_delete_platform`），
      不得另写一套业务逻辑；`platform_id` 显式传入时不改变 Web 端 `selected_platform_id`。
    - 结果：成功 `content: [{type:"text", text:<pretty JSON>}]`（对象/数组另附 `structuredContent`）；
      业务/参数错误 `isError: true` 中文「错误：…」；未知工具名 → `-32602`。
    - 资源（只读本地缓存，不发起任何网络请求，`application/json` 且脱敏）：静态
      `mirgit://platforms`、`mirgit://settings`；模板 `mirgit://repos/{platform_id}`、
      `mirgit://repo/{platform_id}/{owner}/{name}`、`mirgit://mirrors/{platform_id}/{owner}/{repo}`
      （`owner` 可含 `/` 多段；不支持推送镜像的平台返回空数组）；未知 URI/平台/缓存未命中 →
      `-32602` 且 `data.uri` 回传 URI。

## UI 约定（Web/Astro 实现侧）

> [docs/SPEC.md](docs/SPEC.md) 是**语言无关的完整功能规范**（依据它可用任何语言复刻本项目）；
> 本节为 Web/Astro 实现侧约束，与 docs/SPEC.md 同步维护，功能行为冲突时以 docs/SPEC.md 为准。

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
- **认证页面（Astro 多页）**：`/` 入口页按 `authStatus()` 重定向（未设置口令 → `/setup`，
  已登录 → `/app`，否则 `/login`）；`/setup`（含确认口令）与 `/login` 独立页面；
  `/app` 页面脚本先校验登录态再启动主应用；
  后端对 `/`、`/login`、`/setup`、`/app` 页面放行，其余业务 API 一律 401 由前端提示。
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
- **浏览器直达**：所有「访问」类按钮一律经 `api.openInBrowser(url)`（内部
  `POST /api/open-in-browser` 校验 URL 后 `window.open`），不存在托盘/窗口管理逻辑
  （Tauri 已移除）。

## 数据存储与会话

- 数据库（`db.rs`；`migrations/{sqlite,postgres,mysql}/`，默认 SQLite `<data_dir>/mirgit.db`，
  可切换 PostgreSQL / MySQL）：`platforms`（平台条目，含 org_map 等）、
  `settings`（键值：选中平台、全局设置如 request_timeout_secs、`mcp_token`）、
  `auth`（管理员口令 argon2id 哈希）、
  `repo_cache`（按 platform_id 的仓库列表缓存，主数据；配置缓存 URL 时同步到 Redis / Valkey Hash）。SQL 模板统一 `?` 占位符（PostgreSQL 改写
  `$1..$n`）；迁移脚本按后端目录维护，启动时执行（既有 SQLite 库的 `0001_init` 校验和不改变）。
- **仓库缓存**：`repo_cache::RepoCache`——数据库 `repo_cache` 表为主数据；配置
  `MIRGIT_CACHE_URL`（兼容 `REDIS_URL`，前者优先；`config.toml` 的 `cache_url`）后
  额外同步 Redis / Valkey（同一 Redis 协议，Valkey scheme 归一化为 `redis://`/`rediss://`），
  全部平台缓存存于 Hash `mirgit:repo_cache`（field = platform_id，value = 仓库摘要 JSON）；
  写顺序「数据库 → Redis/Valkey → 返回前端」，启动从数据库加载并回填 Redis；
  进程内 `AppStateHolder.repos_cache` 始终是读热缓存。
- **会话**：`tower-sessions`（`SessionManagerLayer::new(MemoryStore::default())`，
  进程内存储，重启即失效）；会话键 `authenticated: bool`（`auth::SESSION_AUTH_KEY`）；
  setup/login 成功即 `session.insert`，logout `remove`；口令经 argon2id 哈希存 `auth` 表。
- **SSE**：`EventHub`（`tokio::sync::broadcast` channel(256)），任务推送、`/api/events`
  消费；客户端断开即丢弃，不重放。
- **访问令牌认证**：令牌只存于数据库 `settings.mcp_token`（由设置页生成）；`/mcp` 不走 `require_auth`
  会话中间件、自带 Bearer 认证；受保护的 REST API 经 `require_auth` 同时接受会话 Cookie 或
  `Authorization: Bearer <同一令牌>`；未配置令牌时 `/mcp` 恒 401、REST API 仅接受会话 Cookie；
  测试辅助 `web::test_support::{test_state, send, json_request, login_cookie}` 供 Web 与 MCP 测试共用。

## 新增平台 provider 清单（按顺序）

以 `providers/atomgit.rs`、`providers/github.rs`、`providers/cnb.rs`、`providers/codeup.rs` 为模板。

1. **`src/models.rs`**：`PlatformType` 加变体 + `ALL` 数组 + `display_name()`；
   官方 API 主机与 git 主机不同时，在 `PlatformEntry::git_host()` 加映射（如 `api.github.com → github.com`）。
2. **`src/logic.rs`**：`platform_url_preset()` 加该平台的访问地址/API 基址预设与 `fixed` 标志
   （SaaS 固定地址 `fixed=true` 只读；自建服务给默认地址 `fixed=false` 可改；前端添加平台经
   `GET /api/official-urls/{platform_type}` 读取）。
3. **`src/providers/<platform>.rs`** 新文件，实现 `GitProvider` 全部方法（含必选的 `delete_repo` 与 `transfer_repo`）：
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
   - `transfer_repo`：**必选、无默认拒绝**，开头调用 `providers::validate_transfer_target(owner, new_owner)`
     （`trim` 非空、不得与当前 owner 相同忽略大小写、不得含空白/空路径段/首尾 `/`，返回裁剪后目标）
     保证非法目标零请求；Gitea/Forgejo/GitHub/AtomGit `POST {api_root}/repos/{owner}/{repo}/transfer`
     `{new_owner}`，GitLab `PUT {api_root}/projects/{encoded path}/transfer` `{namespace}`，
     CNB `POST {owner}/{repo}/-/transfer` `{source, target}`（**不发送删除专用 identity ticket 头**），
     Codeup 先解析源组织/源仓库内部 id（未命中零 POST）与目标组织/群组 id（多段目标经目标组织
     namespace 查询、未命中零 POST）再 `POST .../repositories/transfer` `{groupId, repositoryId}`；
     非成功一律 `status_err_with_body` 透传平台原文并经 `scope_hint` 在 **401/403** 追加权限提示
     （CNB `repo-manage:rw,repo-code:rw`、GitLab `api` scope + Owner、GitHub admin 权限等）；
     GitHub 须跟随 307 重定向；Codeup 2xx 还须校验 `success`/`result` 为布尔 `false` 时上抛；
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
   - `transfer_repo`：成功（断言方法/路径/鉴权头/请求体；GitHub 307 跟随）、错误透传 + 权限提示 + 不含裸令牌、
     非法/同目标零请求；Codeup 另需群组未命中零 POST、`result:false`/`success:false` 上抛；
   - **不支持推送镜像的平台**（GitHub/CNB/Codeup，指**作为镜像载体**；不影响它们当其他平台的镜像目标）：
     `list/add/delete_push_mirror`
     三条都返回「不支持推送镜像」且 `expect(0)` 无任何请求发出；
   - base_url 归一化（官方/自建两种形态）；
   - `Debug` 不含裸令牌。
6. **表单地址预设**：在第 2 步补齐后自动生效：添加平台切换类型时按预设回填（固定只读或默认可改，
   并清空其它字段）；编辑平台时平台类型/访问地址/API 基址只读不可改。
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

| 平台 | 类型值 | 鉴权头 | API 根（官方） | 建仓端点 | 删除端点 | 迁移端点 | 备注 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Gitea/Forgejo | `gitea`/`forgejo` | `Authorization: token <t>` | 用户配置（如 `…/api/v1`） | `/api/v1/user/repos` 或 `/api/v1/orgs/{o}/repos` | `DELETE /api/v1/repos/{owner}/{repo}`（204；**端点形态推导，未实测**） | `POST /api/v1/repos/{owner}/{repo}/transfer` `{new_owner}`（2xx；**未实测**） | 同一实现；**推送镜像创建必带 `interval`（本项目恒发 `"0"` = 不进周期队列）+ `sync_on_commit` 恒真，勿再透传 AtomGit 的 `force` 概念**（漏 `interval` 必 400，两者皆假会得到永不推送的镜像） |
| GitHub | `github` | `Authorization: token <t>` + `Accept: application/vnd.github.v3+json` | `https://api.github.com` | `/user/repos` 或 `/orgs/{o}/repos` | `DELETE /repos/{owner}/{repo}`（需 `delete_repo` scope；改名后回 307 须跟随；**未实测**） | `POST /repos/{owner}/{repo}/transfer` `{new_owner}`（202 受理；跟随 307；需 admin 权限；**迁移到个人账号需对方接受**；**未实测**） | GHE 补 `/api/v3` |
| AtomGit | `atomgit` | `Authorization: Bearer <t>` | `https://api.atomgit.com/api/v5` | `/api/v5/user/repos` 或 `/api/v5/orgs/{o}/repos` | `DELETE /api/v5/repos/{owner}/{repo}`（**已实测有效**） | `POST /api/v5/repos/{owner}/{path}/transfer` `{new_owner}`（2xx；**未实测**） | 建仓载荷 `public` 为数字；**更新载荷 `name` 必填、`private` 布尔、主页为 `homepage`**；推送镜像列表 `GET /repos/{o}/{r}/push_remote_mirrors`（**创建/删除走 `web-api/api/v2` + 网页令牌**，网页令牌**只能由用户从 F12 复制填入**，provider 内不留 OAuth 授权/换令牌代码；镜像 URL 为 base64 的带凭据目标地址）；**网页端内部 API 的项目寻址必须用数字 id**（`/api/v2/projects/{id}/…`，载荷 `project_id` 也是数字，id 取 `GET /repos/{o}/{r}` 的 `id`）——路径形式 `{owner}%2F{repo}` 在仓库名含点（如 `.github`）时会被 CloudWAF 拦成 **418 teapot**；**`name` 是显示名（如 `FlowAnvil`）、`path` 才是 API 寻址段（如 `.github`）：所有按仓库寻址的端点（详情/更新/删除/推送镜像）与网页地址一律用 `path`（缺失回退 `name`），`RepoSummary.name`/`RepoDetails.name` 也存 `path`**（用显示名会 404）；**更新载荷的 `name` 字段是显示名**，provider 先 GET 详情取回显示名再 PATCH，避免把显示名改成路径段；**归属一律取 `namespace.path`（`full_name` 首段），`owner.login` 是创建者——仓库转移到其他用户/组织后它不变，不得用于寻址或镜像目标初值**（用创建者路径可能命中同名的旧项目）；旧缓存启动时按 `full_name` 归一化 owner、按 `path` 归一化 name，刷新后写回 |
| CNB | `cnb` | `Authorization: <t>`（无前缀）+ `Accept: application/vnd.cnb.api+json` | `https://api.cnb.cool` | `/{owner}/-/repos` | `DELETE /{owner}/{repo}`（**无 `/-/`**；**必带 `x-cnb-identity-ticket`，空值也要发**；scope 不足回 **401** `detail` 而非 403；需 `repo-delete:rw`；**删除受组织「危险操作 → 允许通过 Open API 删除组织下资源」管控，默认关闭**，开关页见 `group_control_url`；实现按官方 curl 形态保留，开启后即生效） | `POST /{owner}/{repo}/-/transfer` `{source, target}`（**不发送 identity ticket**；需 `repo-manage:rw` + `repo-code:rw`；**未实测**） | 列表 `/{owner}/-/repos` |
| Codeup | `codeup` | `x-yunxiao-token: <t>` + `Referer`/`Origin: https://codeup.aliyun.com` | `https://openapi-rdc.aliyuncs.com` | `/oapi/v1/codeup/organizations/{orgId}/repositories` | `DELETE /oapi/v1/codeup/organizations/{orgId}/repositories/{repoId}`（**内部 id**；2xx 还要 `result==true`；**未实测**） | `POST /oapi/v1/codeup/organizations/{orgId}/repositories/transfer` `{groupId, repositoryId}`（先解析内部 id，未命中零 POST；2xx 还要 `success`/`result` 非布尔 false；**未实测**） | 三步：组织→群组→建仓（**多段 owner 未命中群组即报错**，不带空 `namespace_id`）；**更新用 PUT** `/repositories/{repoId}`（PATCH 404）；仓库列表为直接数组；**不能作为推送镜像的载体**（其仓库无镜像配置能力，provider 三条镜像操作直接拒绝），但**可作为其他平台仓库的镜像目标**；镜像路径首段用平台条目的「团队前缀」补全 |
| GitLab | `gitlab` | `PRIVATE-TOKEN: <t>` | `https://gitlab.com/api/v4` | `/api/v4/projects`（owner≠用户名时经 `/namespaces?search=` 取 namespace_id） | `DELETE /api/v4/projects/{url-encoded path}`（**202 即成功**，进回收站；需 `api` scope + Owner；**未实测**） | `PUT /api/v4/projects/{url-encoded path}/transfer` `{namespace}`（多段路径原样放 body；需 `api` scope + Owner；**未实测**） | 列表用 `min_access_level=40` 服务端过滤；路径参数 `/` 编码 `%2F`；**令牌需 `api` scope**（只读 scope 会导致写操作 403） |

## 未实现 / 待验证清单

- **AtomGit 的 `owner` 是创建者**：真实响应 `owner.login` 与 `namespace.path` 可不同（如 `servless/filetas` 的 `owner.login=jetsung`），仓库转移后前者不变；归属一律取 `namespace.path`，缺失时取 `full_name` 去掉末段。已用只读探测确认 `/repos/{namespace}/{path}` 的详情与推送镜像列表端点均可用（`/repos/{creator}/{path}` 可能命中同名旧项目）。
- CNB 的列表端点已实测（`/user/repos`），详情/更新端点为**推导假设**（实测 `/{owner}/{repo}` 路由
  存在，403 为令牌 scope 缺 `repo-basic-info:r`）；Codeup 建仓载荷为推导、**更新端点已实测（PUT）**。
- **令牌 scope 是常见故障源**：CNB 需 `repo-basic-info:r` 等；GitLab 需 `api`（写操作）；
  403 时错误信息已附带提示，用户需重新生成对应权限的令牌。
  **CNB 的 scope 不足回 401 而非 403**（`{"detail":"…Not enough scope. Required permissions: repository:rw","status":401}`），
  删除还需 `repo-delete:rw`；`scope_hint` 已同时认 401/403。
- **仓库迁移端点均未实测**（按官方文档推导，单测锁定请求形态）：
  CNB 迁移需 `repo-manage:rw`、`repo-code:rw`；GitLab 需 `api` scope 且通常 Owner；
  GitHub 迁移到个人账号需对方接受（202 仅表示受理）；Codeup 迁移解析内部 id、目标代码组需存在。
  首次使用请以一次性测试仓库验证，失败时透传平台原文。
- **删除端点仅 AtomGit 实测**（真实删除成功，返回 2xx）：GitHub/GitLab/Gitea/Forgejo/Codeup
  形态为文档推导。**CNB 的删除路径已按官方 curl 实现，但实测仍被拒——根因是组织「危险操作 →
  允许通过 Open API 删除组织下资源」默认关闭**（不是代码、也不是令牌问题）：
  该开关无查询 API，需用户到 `{站点}/{组织}/-/settings/groupControl` 手动开启；
  删除确认窗已给出说明行与一键跳转，开启后当前实现即正常生效。
  首次使用请拿一次性测试仓库验证。
- **Docker 部署**：`docker compose -f docker/compose.yaml up -d`（数据卷 `./data` 需
  `chown -R 65532:65532`）；国际/上线构建用 `docker/Dockerfile`，中国网络用
  `docker/CN.Dockerfile`；端到端浏览器实测（登录 → 平台 → 仓库 → 镜像 + SSE）由用户执行。
- **验证红线（事故教训）**：**不得**在用户真实桌面/浏览器会话中模拟点击来做「端到端验证」——
  应用加载的是真实令牌，误点删除即真实销毁远端仓库且不可恢复。验证一律以
  `cargo test` + `cargo clippy --all-targets`（后端 mockito 断言）与前端 `tsc --noEmit --runExternalCode`（`npm run typecheck`）+ `vitest`
  + `npm run build` 为准，浏览器操作交给用户自测。
- **MCP 端到端**：协议握手、认证/Origin 校验、工具/资源分发与令牌管理端点由
  `src/mcp/*` 与 `src/web/mod.rs` 的 Router 单测（`tower::ServiceExt::oneshot` + mockito）
  锁定；真实 AI 客户端接入由用户自测（`url: http(s)://<host>/mcp` + `Authorization: Bearer <token>`）。
