# 架构设计

MirGit 是单二进制 Rust 应用：axum Web 服务 + 数据库存储（SQLite / PostgreSQL / MySQL）+ Astro 多页静态前端
（rust-embed 编译期嵌入）。服务端**零子进程**，所有平台操作经 `tokio::spawn`
异步任务执行，结果经 SSE 事件回推浏览器。

## 总体结构

```mermaid
flowchart LR
    U[浏览器] -->|多页静态资源| FE[Astro 前端<br>rust-embed 嵌入]
    U -->|/api/* REST + SSE| API[axum Web 层<br>会话鉴权]
    API --> CMDS[命令层 commands.rs<br>纯函数 + DTO]
    API --> TASKS[tokio 异步任务<br>tasks.rs]
    API --> DB[(SQLite / PostgreSQL / MySQL)]
    TASKS --> P[平台适配器<br>GitProvider trait]
    TASKS -->|事件广播| HUB[EventHub<br>broadcast]
    HUB -->|GET /api/events| U
    P --> GITEA[Gitea / Forgejo / GitLab]
    P --> GH[GitHub / AtomGit]
    P --> CNB[CNB / Codeup]
```

## 模块划分（src/）

| 模块 | 职责 |
|---|---|
| `main.rs` | 入口：CLI 子命令（`init` / `reset-password` / `version` / `help`）、日志、配置加载、连接池、预置管理员口令、`axum::serve` 与优雅停机 |
| `config.rs` | 服务配置加载：默认值 ← `config.toml` ← 环境变量（`MIRGIT_*`） |
| `db.rs` | sqlx `Any` 连接池（SQLite / PostgreSQL / MySQL）：按后端执行迁移与 `platforms` / `settings` / `auth` / `repo_cache` 存取；PostgreSQL 占位符改写与 MySQL 方言分支 |
| `repo_cache.rs` | 仓库列表缓存 `RepoCache`：数据库 `repo_cache` 表为主数据；配置 Redis / Valkey 时写库后同步 Hash `mirgit:repo_cache`（`HSET` / `HDEL`，连接管理器自动重连），启动从数据库加载并原子回填（`DEL` + `HSET` 事务） |
| `models.rs` | 强类型模型：`PlatformEntry`、`RepoSummary` / `RepoDetails`、`PushMirrorInfo`、`RepoMetadataUpdate` 等 |
| `logic.rs` | 纯业务函数：地址预设、镜像路径推导、组织名映射、搜索/排序、脱敏、仓库搜索排序 |
| `commands.rs` | handler 共用纯函数与对外 DTO：`PlatformView`（脱敏）、`PlatformDraft`、`build_platform`、`reorder_platforms_in_place` |
| `tasks.rs` | 异步任务：刷新仓库、拉详情、更新元数据、删除仓库、迁移仓库、镜像列表/增删、目标检测/建仓；结果经事件回推 |
| `events.rs` | SSE 事件常量与载荷结构；`sanitize_mirrors` / `sanitize_repos` 剥除镜像 URL 凭据 |
| `providers/` | 平台适配器：`GitProvider` trait + 七个实现 + 工厂 `for_entry` |
| `web/mod.rs` | 路由装配、REST handler 薄壳、SSE、静态资源（rust-embed / 多页映射 / MIME） |
| `web/auth.rs` | argon2id 口令哈希与 tower-sessions 会话（setup / login / logout / status） |

## 状态与并发模型

- **`SharedState`**：`holder`（`Arc<Mutex<AppStateHolder>>`：平台列表、设置、仓库
  缓存、选中平台、删除/迁移/镜像互斥标志）+ `db`（sqlx 连接池）+ `hub`（`EventHub`）。
- **锁不跨 `.await`**：任务体与 handler 在锁内完成校验与内存变更、`clone()` 快照后
  立即释放锁，落库与网络请求在锁外执行。
- **落盘失败回滚**：内存状态变更后写库失败时回退内存并返回错误提示。
- **`EventHub`**：`tokio::sync::broadcast`（容量 256），无订阅者时丢弃；SSE 客户端
  断开即关闭，不重放。消息格式 `"{event_name}|{json_body}"`。

## 事件（SSE）

`GET /api/events` 以 `event: <name>` + `data: <JSON>` 推送（需登录）：

| 事件名 | 载荷 | 触发 |
|---|---|---|
| `progress` | `{message}` | 限流退避等待提示 |
| `repos-loaded` | `{platform_id, repos}` | 仓库列表刷新完成 |
| `repo-details-loaded` | `{platform_id, details}` | 单仓库详情加载完成 |
| `repo-updated` | `{platform_id, details}` | 元数据更新完成并同步回列表 |
| `repo-deleted` | `{platform_id, owner, name}` | 远端仓库删除完成 |
| `repo-transferred` | `{platform_id, owner, name, new_owner, new_full_name}` | 远端仓库迁移完成（列表行就地更新） |
| `mirrors-loaded` | `{platform_id, owner, repo_path, mirrors, source}` | 镜像列表或增删后的收尾刷新 |
| `target-repo-checked` | `{target_platform_id, path, exists, description}` | 镜像目标仓库存在性检测 |
| `operation-result` | `{ok, message}` | 通用操作结果 / 错误提示 |

事件载荷禁止携带明文令牌；仓库与镜像 URL 经 `events.rs` 剥除凭据段后再推送。

## 平台适配器（providers/）

统一 trait `GitProvider`（`providers/mod.rs`）：

```rust
#[async_trait]
pub trait GitProvider: Send + Sync {
    async fn fetch_repos(&self) -> anyhow::Result<Vec<RepoSummary>>;
    async fn get_repo_details(&self, owner: &str, name: &str) -> anyhow::Result<RepoDetails>;
    async fn update_repo_metadata(&self, owner: &str, name: &str, meta: RepoMetadataUpdate) -> anyhow::Result<()>;
    async fn repo_exists(&self, owner: &str, name: &str) -> anyhow::Result<bool>;
    async fn create_repo(&self, owner: &str, name: &str, private: bool, description: &str) -> anyhow::Result<()>;
    async fn delete_repo(&self, owner: &str, name: &str) -> anyhow::Result<()>;
    async fn transfer_repo(&self, owner: &str, name: &str, new_owner: &str) -> anyhow::Result<()>;
    // 推送镜像（默认返回「该平台不支持推送镜像配置」）
    async fn list_push_mirrors(&self, owner: &str, repo: &str) -> anyhow::Result<Vec<PushMirrorInfo>>;
    async fn add_push_mirror(&self, owner: &str, repo: &str, mirror_url: &str, force: bool) -> anyhow::Result<()>;
    async fn delete_push_mirror(&self, owner: &str, repo: &str, mirror_ref: &str) -> anyhow::Result<()>;
}
```

- **推送镜像能力门禁**：`supports_push_mirrors()` 只对源平台（镜像载体）判定——
  AtomGit / Gitea / Forgejo / GitLab 支持；GitHub / CNB / Codeup 不支持（网页编辑
  弹窗不渲染镜像页签），但仍可作为其他平台仓库的镜像目标。
- **统一 HTTP 客户端**：`ApiClient` 在每个请求注入总超时（`RequestBuilder::timeout`，
  默认 30 秒，全局设置可调 1–600 秒）与 `MirGit/<version>` User-Agent。
- **限流退避**：所有 provider 调用包在 `rate_limited!` 宏中（`retry_on_rate_limit`）：
  命中 429 或限流文案时 3s→20s 指数退避，累计等待不超过 120s，等待期间发
  `progress` 事件。
- **错误透传**：`status_err_with_body` 提取平台响应体（`message` / `detail` /
  `error` / `error_message` / `errors[]`）作为原因（超过 200 字符截断、已知令牌
  先脱敏）；`scope_hint` 在 401/403 追加权限提示。
- **归属解析**：`owner_from_full_name` 一律从平台完整归属路径去末段推导
  （AtomGit 用 `namespace.path`、CNB 用 `path` 等），响应的 `owner` 字段仅兜底。

## 配置与仓库路径推导（logic.rs）

- **地址预设**：`platform_url_preset()` 为每个平台类型给出 `{web, api, fixed}`；
  `fixed=true`（GitHub / AtomGit / Codeup）表单只读，其余为可改默认值。
- **镜像目标路径初值**：`default_mirror_target_path()` 以源仓库当前归属为 owner
  （Codeup 补 `<团队前缀>/<归属>/<仓库名>` 三段，团队前缀留空退回两段），源归属
  缺失时回退目标平台用户名；组织名映射 `apply_org_map` 仅替换归属首段。
- **已有镜像认领**：`mirror_owned_by_platform` 仅比对镜像 URL 主机与平台 git 主机
  （忽略 `user:token@` 凭据段），路径改过也能回填实际路径并提供移除。

## 数据模型（migrations/{sqlite,postgres,mysql}/）

| 表 | 内容 |
|---|---|
| `platforms` | 平台条目：`id`（UUID）、`sort_order`、`name`、`username`、`base_url`、`web_url`、`token`、`web_token`、`team_prefix`、`org_map`（JSON）、`platform_type` |
| `settings` | KV 设置（如 `request_timeout_secs`） |
| `auth` | 单行管理员口令哈希（argon2id） |
| `repo_cache` | 按 `platform_id` 存仓库摘要 JSON 数组（刷新成功后覆写）；配置 Redis / Valkey 后同步一份到 Hash `mirgit:repo_cache`（数据库仍为主数据） |

- 三个后端目录各有 `0001_init.sql`；SQLite 文件保持既有内容不变（checksum 校验兼容老库），
  PostgreSQL / MySQL 使用各自适配的 DDL（主键 `VARCHAR`、`sort_order BIGINT`、大文本 `LONGTEXT` 等）。
- 平台按 `sort_order ASC, id ASC` 稳定排序。
- 运行期 SQL 模板统一 `?` 占位符（SQLite / MySQL 原生），PostgreSQL 由 `DbPool::adapt_sql`
  改写为 `$1..$n`；upsert 按后端分别使用 `ON CONFLICT` / `ON DUPLICATE KEY UPDATE`。

## 前端（frontend/）

纯 Astro 多页 + 原生 TypeScript（无 React 运行时）：

```
frontend/src/
├── pages/            index.astro（登录态重定向）/ login / setup / app（主界面骨架）
├── components/       AuthLayout.astro + 各组件 CSS（无框架组件）
├── lib/              app.ts（主应用）/ dialogs.ts / repo-edit.ts / batch.ts / ui.ts / pwa.ts
├── api.ts            fetch 封装（非 2xx 抛后端 message）与 EventSource
├── types.ts          线缆类型（snake_case，与 events.rs 契约测试对齐）
├── utils/            repo-filter / mirror-path / display（纯函数 + 单测）
└── styles/           global.css / app.css
```

- 构建产物输出到 `frontend/dist`（`astro build`），由 rust-embed 在 `cargo build`
  时嵌入；Rust 侧 `resolve_page` 将 `/`、`/login`、`/setup`、`/app` 映射到对应
  `index.html`，未知路径回退入口页（前端按登录态重定向）。
- 开发时 `astro dev`（5173）将 `/api` 代理到本地 18686 后端。
- `frontend/public/` 下的品牌与 PWA 资源随构建原样复制到 `dist` 根：

| 文件 | 用途 |
|---|---|
| `favicon.svg` | 品牌图标（与 `assets/icons/mirgit.svg` 同源） |
| `icon-192.png` / `icon-512.png` | Web App Manifest 声明的应用图标（由品牌 SVG 派生） |
| `manifest.webmanifest` | Web App Manifest（名称 MirGit、`standalone`、主题色、图标） |
| `sw.js` | 仅缓存静态资源的 Service Worker；生产构建下由 `src/lib/pwa.ts` 注册 |

Service Worker 缓存名 `mirgit-static-v1`：页面导航网络优先（离线回退缓存），
其它同源静态资源缓存优先（Astro 产物带内容指纹）；`/api/` 与跨域请求直接走网络。
静态资源变更时同步 bump 缓存版本。
