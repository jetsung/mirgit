# MirGit

自托管的多平台 Git 仓库与推送镜像纯 API 管理服务—— 基于 Rust（axum + SQLite / PostgreSQL / MySQL）与 Astro（原生 TypeScript，无 React）
的 **Web 应用**，用于在同一个界面中管理多个 Git 托管平台（Gitea / Forgejo /
GitLab / GitHub / AtomGit / CNB / 云效 Codeup）上的仓库。单二进制部署，
前端产物经 rust-embed 编译期嵌入，浏览器访问即用。

> **核心原则：纯 API 管理器。** MirGit 绝不执行本地 `git` 命令（clone / push 等），
> 所有仓库操作仅通过远程平台的 REST API 完成。服务端不执行任何外部命令；
> 浏览器跳转由前端 `window.open` 打开（后端仅回传目标 URL）。

## 功能特性

- **多平台接入**：在一个应用中配置多个平台条目（官方站点或自建实例均可），
  每个条目包含名称、平台类型、站点地址、API 基址、用户名与访问令牌。
- **仓库列表**：自动分页拉取当前令牌可访问的全部仓库，仅保留管理员权限
  （admin）的仓库；列表缓存至数据库 `repo_cache` 表（可选同步 Redis / Valkey），进程内热缓存，重启秒开。
- **仓库详情与元数据编辑**：查看并修改仓库的描述（Description）、
  主页（Homepage）与可见性（Private / Public）。
- **镜像目标管理**：为仓库配置镜像目标平台，目标仓库不存在时可在目标
  平台自动建仓（个人用户或组织端点自动判定）。
- **浏览器直达**：平台站点与仓库页面一键在新标签页打开。
- **PWA 安装**：提供 Web App Manifest 与 Service Worker 静态缓存，可在浏览器地址栏
  安装为独立应用（离线可打开页面，接口请求仍走网络）。
- **Web 服务形态**：REST API + SSE 事件推送；argon2 口令哈希 + 会话认证，
  首次启动设置管理员口令。
- **MCP 服务**：根路径 `POST /mcp` 提供无状态 Streamable HTTP（JSON-RPC 2.0）端点，
  供 AI 客户端以 13 个工具（只读查询、平台/仓库更新、仓库创建/删除/迁移、镜像管理、全局设置）与 5 个只读资源
  管理仓库；访问令牌在设置页生成，以 `Authorization: Bearer <token>` 认证（同一令牌可用于
  `/mcp` 与 REST API），与 Web 端共享限流退避、互斥、缓存与脱敏规则。
- **Agent Skill**：提供 [skills/mirgit/SKILL.md](skills/mirgit/SKILL.md)，让支持 Agent Skills 的
  客户端按规范通过 MirGit API/MCP 操作仓库与镜像。

## 支持平台

| 平台 | 类型值 | 鉴权头 | 备注 |
| --- | --- | --- | --- |
| Gitea | `gitea` | `Authorization: token <t>` | 用户配置 API 基址（如 `…/api/v1`） |
| Forgejo | `forgejo` | `Authorization: token <t>` | 与 Gitea 同源但独立实现 |
| GitHub | `github` | `Authorization: token <t>` | GHE 自动补 `/api/v3` |
| GitLab | `gitlab` | `PRIVATE-TOKEN: <t>` | 列表按 `min_access_level=40` 服务端过滤 |
| AtomGit | `atomgit` | `Authorization: Bearer <t>` | API 根 `https://api.atomgit.com/api/v5` |
| CNB | `cnb` | `Authorization: <t>`（无前缀） | API 根 `https://api.cnb.cool` |
| 云效 Codeup | `codeup` | `x-yunxiao-token: <t>` | 仓库归属组织，建仓需组织/群组匹配 |

## 界面布局

- **左侧平台栏**：平台条目列表（右键菜单：访问 / 编辑 / 删除），
  选中后显示站点 / API / 脱敏令牌；底部固定「设置」入口（添加平台 / 全局设置 / 退出登录）。
- **底部信息栏**：`© 2026 MirGit · GitHub · AtomGit · Documents`（文档链接 `https://mirgit.gcli.cn`）；登录/设置口令页卡片底部同样展示该行。
- **顶栏**：当前平台、加载指示（仅刷新时）、刷新按钮与瞬时消息提示。
- **中央仓库表**：仓库 / 描述 / 可见性 / 最后更新 四列，
  支持按路径、描述或可见性关键词搜索过滤与匹配计数；支持点击表头进行单列升降序排序；
  仓库名右键可访问或打开编辑弹窗。
- **仓库编辑弹窗**：编辑描述 / 主页 / 可见性及镜像目标区。
- **平台窗体**：添加 / 编辑平台（名称全局唯一校验，保存成功关闭窗体，
  失败窗体内提示并保持打开）；编辑时平台类型、访问地址、API 基址只读，删除后重建才能变更；
  添加时切换类型自动清空表单，GitHub/AtomGit/Codeup 地址固定只读，Gitea/Forgejo/CNB/GitLab
  预填默认地址可改；删除平台需确认，会同步清理关联映射与缓存。

## 快速开始

依赖 Rust 1.95+（edition 2024）与 Node.js（构建前端）：

```bash
# 安装前端依赖并构建静态产物（rust-embed 编译期需要 frontend/dist）
just frontend-install
just frontend-build

# 开发运行（后端 + 已构建前端，http://127.0.0.1:18686）
just backend

# 前后端分离开发（astro dev 代理 /api 到 18686，热更新）
just backend &      # 终端 1
just frontend-dev   # 终端 2

# 发布构建（先前端后 Rust）
just build

# 运行测试（后端 mockito 单测 + 前端类型检查/vitest）
just check
```

### Docker 部署

官方镜像发布在 GitHub Container Registry：`ghcr.io/jetsung/mirgit:latest`（多架构
amd64/arm64），可直接拉取运行，无需本地构建；`dev` 分支推送自动构建
`ghcr.io/jetsung/mirgit:dev`，版本 tag（`v*`）或手工触发 `Docker-Release` 发布
`:<version>` 与 `:latest`。镜像为三阶段构建：Astro 静态产物 → Rust musl 静态编译 →
distroless/static 非 root 运行时（自带 ca-certificates）。

#### 官方镜像（推荐）

在部署目录新建 `compose.yaml`：

```yaml
services:
  mirgit:
    image: ghcr.io/jetsung/mirgit:latest
    container_name: mirgit
    restart: unless-stopped
    ports:
      - "18686:18686"
    volumes:
      - ./data:/app/data
```

```bash
mkdir -p data && chown -R 65532:65532 ./data   # 容器以 uid 65532 运行
docker compose up -d
# 访问 http://127.0.0.1:18686
```

#### 源码构建

仓库内 `docker/compose.yaml` 使用本地构建的 `mirgit:dev` 镜像：

```bash
mkdir -p data && chown -R 65532:65532 ./data
docker compose -f docker/compose.yaml up -d
# 访问 http://127.0.0.1:18686
```

- 国际/上线构建用 `docker/Dockerfile`（官方源）；中国网络环境默认走
  `docker/CN.Dockerfile`（apt/aliyun + cargo/rsproxy + npm/npmmirror）。
- 端口固定映射 `18686`；数据卷挂载 `./data:/app/data`（默认 SQLite 数据库）。

#### 切换数据库（Compose 示例）

数据库由环境变量 `MIRGIT_DATABASE_URL` 按 URL scheme 区分（`postgres://` /
`mysql://` / `sqlite://`），**未设置时默认 SQLite**。`docker/compose.yaml` 内置了
PostgreSQL / MySQL 示例服务（compose profiles，默认不启动；凭据仅演示）：

```bash
# PostgreSQL 示例
docker compose -f docker/compose.yaml --profile postgres up -d postgres
MIRGIT_DATABASE_URL='postgres://mirgit:mirgit@postgres:5432/mirgit' \
  docker compose -f docker/compose.yaml --profile postgres up -d

# MySQL 示例
docker compose -f docker/compose.yaml --profile mysql up -d mysql
MIRGIT_DATABASE_URL='mysql://mirgit:mirgit@mysql:3306/mirgit' \
  docker compose -f docker/compose.yaml --profile mysql up -d
```

#### 可选同步缓存（Redis / Valkey）

仓库列表缓存以数据库 `repo_cache` 表为主数据（进程内另有一份全量内存快照作为读缓存，
未配置时无需任何额外组件）。点击刷新（或更新详情 / 删除仓库 / 更新镜像）时按顺序：
**先写入数据库（入库）→ 再同步更新 Redis / Valkey → 最后推送数据到前端**；
启动时从数据库加载并回填 Redis。

设置 `MIRGIT_CACHE_URL`（兼容通用别名 `REDIS_URL`，`MIRGIT_CACHE_URL` 优先）后启用
Redis / Valkey 同步（同一 Redis 协议，支持 `redis://`、`rediss://`、`valkey://`、
`valkeys://`），全部平台缓存存于 Hash 键 `mirgit:repo_cache`（field = 平台 id，
value = 仓库列表 JSON）。`docker/compose.yaml` 内置 Valkey 示例服务
（profile `valkey`，默认不启动）：

```bash
docker compose -f docker/compose.yaml --profile valkey up -d valkey
MIRGIT_CACHE_URL='redis://valkey:6379/0' \
  docker compose -f docker/compose.yaml --profile valkey up -d
```

## GitHub Actions

`.github/workflows/` 提供七条流水线：

- `ci.yml`：`main`/`dev*` 推送与 PR——前端（`npm ci`、`npm run typecheck`、`vitest`、`astro build`）与
  Rust（`cargo fmt --check`、`clippy --all-targets -- -D warnings`、`cargo test`）并行校验。
- `docker-dev.yml`：`dev*` 分支相关路径变更——构建 amd64/arm64 镜像并推送
  `ghcr.io/jetsung/mirgit:dev`（多架构清单）。
- `docker-release.yml`：版本 tag 或手工触发——构建 amd64/arm64 镜像，推送
  `ghcr.io/jetsung/mirgit:<version>` 与 `:latest`；配置对应 secrets 后可选择性同步到
  Docker Hub（`DOCKERHUB_USERNAME`/`DOCKERHUB_TOKEN`）、阿里云 ACR
  （`ALIYUN_USERNAME`/`ALIYUN_TOKEN`）与腾讯云 TCR（`TENCENT_USERNAME`/`TENCENT_TOKEN`）。
- `release.yml`：版本 tag（`vX.Y.Z` / `-beta*` / `-rc*`）或手工指定已有 tag——多平台二进制构建：
  Linux（x86_64 / aarch64 各 gnu + musl）、macOS（x86_64 / aarch64）、Windows（x86_64 / aarch64），
  产物（`.tar.xz` / `.zip`）与 `SHA256SUMS` 发布到 GitHub Release（beta/rc 标为 prerelease）；
  `workflow_dispatch` 的 `tag_name` 留空时只构建产物、不发 Release；
  repo variable `BUILD_EXTRA=true` 时调用 `release-extra.yml` 追加 loongarch64 / riscv64 交叉构建。
- `release-extra.yml`：由 `release.yml` 经 `workflow_call` 调用（不单独触发），使用
  cargo-zigbuild 交叉编译 loongarch64 / riscv64 的 gnu + musl 目标。
- `release-linux-prerelease.yml`：`v*-alpha*` / `v*-preview*` 标签仅做 Linux 各架构构建验证
  （同架构 runner 冒烟运行 `mirgit version` 并校验交叉产物），不产出 Release。
- `docs.yml`：`docs/**`、`zensical.toml` 或本工作流变更——用 zensical 构建文档站点并
  发布到 gh-pages（CNAME 由变量 `PAGES_DOMAIN` 指定）；可选启用 SSH 部署
  （变量 `ENABLE_SSH_DEPLOY=true`）与 EdgeOne Pages（secret `EDGEONE_API_TOKEN`）。

发布新版本：推 tag（如 `git tag v0.1.0 && git push github v0.1.0`）会同时触发
`Docker-Release`（镜像 `:<version>` 与 `:latest`）与 `Release`（多平台二进制资产）。

## 文档

教程与参考文档在 [`docs/`](docs/)（[zensical](https://zensical.org) 文档站点，配置见
[`zensical.toml`](zensical.toml)；在线域名 `https://mirgit.gcli.cn` 为占位，待上线）：

| 文档 | 内容 |
|---|---|
| [架构设计](docs/01-architecture.md) | 模块划分、异步任务与 SSE、适配器、数据模型、前端结构 |
| [快速开始](docs/02-getting-started.md) | 源码 / just / Docker 启动、CLI、首次引导、PWA 安装 |
| [配置参考](docs/03-configuration.md) | `config.toml` 与 `MIRGIT_*` 环境变量、全局设置、数据库 |
| [平台提供商](docs/04-providers.md) | 七类平台的地址预设、令牌权限、镜像能力与注意事项 |
| [上游平台 API](docs/API.md) | 各平台实际使用的上游接口与字段约定索引 |
| [REST API](docs/05-api.md) | MirGit 自身 REST / SSE / MCP 接口说明（机器契约见 [`docs/openapi.yaml`](docs/openapi.yaml)） |
| [本地开发](docs/06-development.md) | just 命令、测试、CI 流水线、文档站点、品牌与 PWA 资源 |
| [功能规范（SPEC）](docs/SPEC.md) | 语言无关的完整功能规范 |

```bash
just docs-build   # 构建文档站点到 site/
just docs-serve   # 本地预览（热更新）
```

## 服务配置

配置文件 `config.toml`（路径经 `MIRGIT_CONFIG` 指定，默认当前目录）：

```toml
listen = "0.0.0.0:18686"       # 监听地址
data_dir = "./data"            # 默认 SQLite 数据目录
# database_url = "…"           # 可选：postgres:// / mysql:// / sqlite:// URL；缺省用 <data_dir>/mirgit.db
# cache_url = "…"              # 可选：redis:// / rediss:// / valkey:// / valkeys://；缺省用数据库 repo_cache 表
# admin_password = "…"         # 预置管理员口令（可选；仅首次设置生效）
```

环境变量优先级最高：`MIRGIT_LISTEN`、`MIRGIT_DATA_DIR`、`MIRGIT_DATABASE_URL`、
`MIRGIT_CACHE_URL`、`MIRGIT_ADMIN_PASSWORD`（均可选）。数据库默认使用 SQLite（`<data_dir>/mirgit.db`），
通过 `database_url` / `MIRGIT_DATABASE_URL`（也兼容通用别名 `DATABASE_URL`，
`MIRGIT_DATABASE_URL` 优先）可切换为 PostgreSQL 或 MySQL
（`postgres://user:pass@host:5432/db`、`mysql://user:pass@host:3306/db`），
启动时自动建表。仓库列表缓存以数据库 `repo_cache` 表为主数据；通过
`cache_url` / `MIRGIT_CACHE_URL`（兼容 `REDIS_URL`，`MIRGIT_CACHE_URL` 优先）可额外
同步到 Redis / Valkey（`redis://…`、`rediss://…`、`valkey://…`、`valkeys://…`），
未配置时无需额外组件。

首次访问会进入「设置管理员口令」页；口令经 argon2id 哈希后存入数据库，
会话有效期 24 小时。忘记口令时先停止服务，再执行 `mirgit reset-password`
（容器内：`docker exec -it mirgit mirgit reset-password`）交互输入新口令，
完成后重启即可登录。

### MCP 服务

MirGit 在根路径 `POST /mcp` 提供 MCP（Model Context Protocol）无状态 Streamable HTTP
端点（JSON-RPC 2.0 子集，支持协议版本 `2025-11-25` / `2025-06-18` / `2025-03-26`）。
默认关闭，登录后在「全局设置 → 访问令牌」生成访问令牌（写入数据库
`settings.mcp_token`，明文仅生成时展示一次，之后仅显示脱敏值；可重置/停用；不提供
环境变量或配置文件配置）。客户端请求需携带 `Authorization: Bearer <token>`；同一令牌
也可用于受保护的 REST API。服务端校验 `Origin` 防跨站（无 `Origin` 的非浏览器客户端放行）。
公网部署请经 TLS 反向代理暴露 `/mcp`。

```json
{
  "mcpServers": {
    "mirgit": {
      "url": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer mgt_…"
      }
    }
  }
}
```

工具清单（13 个）：`list_platforms`、`list_repos`、`get_repo_details`、`get_settings`、
`update_repo`、`create_repo`、`delete_repo`（需显式 `confirm: true`）、`transfer_repo`
（需显式 `confirm: true`）、`list_mirrors`、`add_mirror`、`remove_mirror`、`update_settings`、
`update_platform`（部分更新平台信息，含 `token` / `web_token`，令牌留空沿用原值，返回脱敏视图）；
只读资源：`mirgit://platforms`、
`mirgit://settings` 及模板 `mirgit://repos/{platform_id}`、
`mirgit://repo/{platform_id}/{owner}/{name}`、`mirgit://mirrors/{platform_id}/{owner}/{repo}`。
完整协议、参数与错误码见 [REST API](docs/05-api.md) 与
[功能规范 §10](docs/SPEC.md)。工具调用为同步等待，长操作（刷新仓库、AtomGit 镜像排队）
可能耗时数十秒，客户端超时需相应放宽。

## 项目结构

```
src/
├── main.rs          # 入口：CLI 子命令（init/reset-password/version/help）、日志、配置/DB 初始化、axum::serve 启动
├── web/             # Web 层
│   ├── mod.rs       # 路由装配、REST handler、SSE、静态资源（rust-embed）
│   └── auth.rs      # argon2 口令 + 会话认证端点
├── db.rs            # sqlx Any 连接池（SQLite/PostgreSQL/MySQL）、迁移、platforms/settings/auth/repo_cache 存取
├── repo_cache.rs    # 仓库列表缓存：数据库 repo_cache 表为主 + 可选 Redis / Valkey Hash 同步
├── tasks.rs         # tokio 异步任务（仓库/镜像操作，结果经 SSE 回推）
├── commands.rs      # 对外 DTO（PlatformView 等）与纯业务函数
├── events.rs        # 事件载荷定义与脱敏
├── models.rs        # 强类型模型（平台条目、仓库摘要/详情、元数据更新）
├── config.rs        # config.toml 读取（文件 + 环境变量）
├── logic.rs         # 纯函数（镜像路径推导、排序、脱敏）
├── mcp/             # MCP 服务（根路径 /mcp）
│   ├── mod.rs       # axum handler：Origin/Bearer 校验、JSON-RPC 2.0 分发、GET/DELETE 405
│   ├── protocol.rs  # JSON-RPC 信封、错误码、协议版本协商、initialize/ping
│   ├── token.rs     # 访问令牌解析（数据库设置）、生成、脱敏、常量时间比较
│   ├── tools.rs     # 13 个工具的 schema/注解与调用分发（复用 tasks::execute_*）
│   └── resources.rs # 只读资源与模板（本地缓存，不发起网络）
└── providers/       # 各平台 REST API 实现
    ├── mod.rs       # GitProvider 统一 trait 与 provider 工厂
    ├── gitea.rs     # Gitea
    ├── forgejo.rs   # Forgejo
    ├── gitlab.rs    # GitLab
    ├── github.rs    # GitHub
    ├── atomgit.rs   # AtomGit
    ├── cnb.rs       # CNB
    └── codeup.rs    # 云效 Codeup
frontend/           # Astro（纯多页 + 原生 TypeScript）+ CSS 前端
docs/               # 文档站点源（zensical）：教程、REST API、上游平台 API、openapi.yaml、SPEC
migrations/         # 数据库迁移（sqlite / postgres / mysql 三目录）
assets/icons/       # 品牌图标资产（Rust 内嵌 favicon 兜底同源 artwork）
docker/             # Dockerfile（官方源 / CN 源）与 compose.yaml
.github/            # GitHub Actions（CI、Docker/二进制发布、文档部署）与复合 action
justfile            # 本地开发任务（backend / frontend / dev / check / docs / docker）
zensical.toml       # 文档站点配置（docs/ → site/）
```

## 设计约束（开发须知）

1. **纯 API**：不执行本地 `git` 命令；服务端零子进程。
2. **令牌脱敏**：对外 DTO 用 `PlatformView::masked_token()`（仅末 4 位可见）；
   provider 的 `Debug` 手动实现且不得输出裸令牌；
   `authenticated_clone_url()` 含明文令牌，仅供导出，禁止写入日志或 UI。
3. **渲染永不阻塞**：所有平台 API 请求在 `tokio::spawn` 任务中执行，结果经
   SSE 事件推送；共享状态 `Arc<Mutex<AppStateHolder>>`，任务体与 handler
   内锁守卫**不得跨 `.await`**。
4. **数据库迁移**：`sqlx::migrate!` 启动时按后端执行 `migrations/{sqlite,postgres,mysql}/`；
   配置经 std fs 直接写盘（0600）。
5. **强类型、零 unwrap**：错误经 `anyhow` 上抛，命令层转中文文案；
   前端 toast 展示。
6. **配置向后兼容**：`PlatformEntry` 新增字段必须 `#[serde(default)]`。
7. **文档同步**：改动用户可见功能/接口/配置时同步更新 `docs/` 对应页面与
   `docs/openapi.yaml`；完整规范见 `docs/SPEC.md`，开发约束见 `AGENTS.md`。
8. **MCP 约束**：`/mcp` 位于根路径且自带 Bearer 认证（不走会话中间件），认证前校验
   `Origin`；令牌只来自数据库 `settings.mcp_token`（设置页生成），同一令牌也可经
   `Authorization: Bearer` 访问受保护的 REST API；明文仅在生成响应返回一次，其余（日志/错误/资源）
   一律脱敏；工具必须复用 `tasks::execute_*` 共享执行路径，不得绕过限流退避、互斥标志、
   缓存落库与 SSE 事件；资源只读本地缓存不发起网络。

## 许可证

本项目基于 [Apache License 2.0](LICENSE) 开源。

## Mirrors

[MyCode](https://git.jetsung.com/jetsung/mirgit) ● [AtomGit](https://atomgit.com/jetsung/mirgit) ● [GitHub](https://github.com/jetsung/mirgit)

