# 快速开始

MirGit 单二进制即可运行：编译期前端已嵌入，运行只依赖可执行文件与数据库
（默认内嵌 SQLite 数据目录，也可通过 `MIRGIT_DATABASE_URL`（兼容 `DATABASE_URL`，
前者优先）连接 PostgreSQL / MySQL）。
以下按「编译启动 → 首次登录 → 添加平台」三步走通。

## 前置要求

- Rust stable（1.95+，edition 2024）
- Node.js（构建前端；CI 使用 Node 24，包管理器为 npm）
- 首次编译需要构建前端产物（rust-embed 编译期嵌入 `frontend/dist`）
- 可选：[just](https://just.systems) 任务运行器（命令见 `justfile`）
- 可选：PostgreSQL / MySQL 服务（默认使用内嵌 SQLite，无需额外安装）

## 编译与启动

=== "从源码编译"

    ```bash
    # 1. 安装前端依赖并构建静态产物（仅前端变更后需要重新构建）
    npm --prefix frontend ci
    npm --prefix frontend run build

    # 2. 编译并运行（默认监听 0.0.0.0:18686，数据目录 ./data）
    cargo run --release
    ```

=== "使用 just（推荐）"

    ```bash
    just frontend-install   # 首次安装前端依赖（npm ci）
    just build              # 前端产物 + cargo build --release
    just backend            # 启动服务（http://127.0.0.1:18686）
    ```

    开发期可 `just dev` 同时启动后端与 Astro dev server（热更新，见
    [本地开发](06-development.md)）。

=== "Docker（官方镜像，推荐）"

    官方镜像 `ghcr.io/jetsung/mirgit:latest`（多架构 amd64/arm64）已发布，
    可直接拉取运行。镜像内使用默认端口 `18686` 与默认数据目录
    `/app/data`，无需设置 `MIRGIT_LISTEN` / `MIRGIT_DATA_DIR`。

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
    docker compose logs -f
    ```

    可选通过环境变量注入配置（`MIRGIT_ADMIN_PASSWORD`、`RUST_LOG` 等，优先级高于
    `config.toml`）。

=== "Docker（源码构建）"

    仓库内提供两份构建文件（除镜像源外完全一致）：`docker/Dockerfile`（官方源，
    供 CI/上线）与 `docker/CN.Dockerfile`（国内镜像源）。仓库内
    `docker/compose.yaml` 使用本地构建的 `mirgit:dev` 镜像：

    ```bash
    mkdir -p data && chown -R 65532:65532 ./data
    docker compose -f docker/compose.yaml up -d      # 首次会按需构建 mirgit:dev
    docker compose -f docker/compose.yaml logs -f
    docker compose -f docker/compose.yaml down
    ```

    或手动构建运行（中国网络把 `-f` 换成 `docker/CN.Dockerfile`）：

    ```bash
    docker build -f docker/Dockerfile -t mirgit:dev .
    docker run -d --name mirgit -p 18686:18686 \
      -v "$(pwd)/data:/app/data" --restart unless-stopped mirgit:dev
    ```

    数据库默认 SQLite；`docker/compose.yaml` 还提供 PostgreSQL / MySQL 示例服务
    （compose profiles，默认不启动）。通过 `MIRGIT_DATABASE_URL` 环境变量按 URL
    scheme 切换（未设置/为空时默认 SQLite）：

    ```bash
    # PostgreSQL 示例
    docker compose -f docker/compose.yaml --profile postgres up -d postgres
    MIRGIT_DATABASE_URL='postgres://mirgit:mirgit@postgres:5432/mirgit' \
      docker compose -f docker/compose.yaml --profile postgres up -d
    ```

    仓库列表缓存以数据库 `repo_cache` 表为主（刷新时先入库再同步缓存）；
    `docker/compose.yaml` 另提供 Valkey 示例服务（profile `valkey`，默认不启动），
    通过 `MIRGIT_CACHE_URL`（兼容 `REDIS_URL`，前者优先）启用同步缓存：

    ```bash
    docker compose -f docker/compose.yaml --profile valkey up -d valkey
    MIRGIT_CACHE_URL='redis://valkey:6379/0' \
      docker compose -f docker/compose.yaml --profile valkey up -d
    ```

    完整示例（含 MySQL）见 [配置参考 · 使用 PostgreSQL / MySQL](03-configuration.md#postgresql-mysql)；
    缓存后端说明见 [配置参考 · 仓库缓存后端](03-configuration.md#cache-backend)。

镜像为三阶段构建：Astro 静态产物 → Rust musl 静态编译 → distroless/static
非 root 运行时（自带 ca-certificates，出站 HTTPS 直连）。

启动后访问 `http://127.0.0.1:18686`，首次会跳转到 `/setup` 设置管理员口令。

## 命令行用法

```bash
mirgit                 # 不带子命令：加载配置并启动 Web 服务
mirgit init            # 生成示例配置文件 config.toml
mirgit reset-password  # 强制重置管理员口令
mirgit version         # 打印版本号
mirgit help            # 打印帮助
```

- `init` 的目标路径与启动时读取的配置路径同源：默认当前目录的 `config.toml`，
  设置 `MIRGIT_CONFIG` 时指向该路径（父目录不存在会自动创建）。文件已存在时
  不覆盖，以退出码 `2` 结束。
- `reset-password` 是忘记口令时的运维通道：连接配置（`MIRGIT_DATA_DIR` /
  `MIRGIT_CONFIG`）指向的数据库，交互式输入新口令后直接覆盖口令哈希，
  **不校验旧口令**。已设置口令时给出“将强制覆盖”提示，未设置时直接走设置流程。
  该命令独立于 Web 服务运行，执行前应先停止服务以避免写冲突；完成后重启服务
  即可用新口令登录。此操作不影响平台条目与已保存的令牌。
  容器部署时可执行：

    ```bash
    docker exec -it mirgit mirgit reset-password
    ```

- 成功时退出码 `0`；`init` 目标已存在、`reset-password` 口令不合规（少于 6 位 /
  空口令 / 未读到输入）、未知子命令退出码 `2`（未知子命令还会把帮助打印到标准
  错误），且不会启动服务。

## 首次启动引导

1. 默认启动时自动创建数据目录并执行 SQLite 迁移，库文件为 `<data_dir>/mirgit.db`；
   配置 `database_url` / `MIRGIT_DATABASE_URL`（兼容 `DATABASE_URL`）后改用
   PostgreSQL / MySQL，启动时自动建表。仓库列表缓存始终写入数据库 `repo_cache` 表，
   配置 `cache_url` / `MIRGIT_CACHE_URL`（兼容 `REDIS_URL`）后额外同步到 Redis / Valkey。
2. 打开首页按登录态重定向：尚未设置口令进入 `/setup`，否则进入 `/login`。
   也可在首次启动前用环境变量 `MIRGIT_ADMIN_PASSWORD` 或 `config.toml` 的
   `admin_password` 预置口令（仅首次生效）。
3. 管理员口令至少 6 个字符，经 argon2id 哈希后存入数据库；会话有效期为 24 小时
   不活动过期，服务重启后需重新登录。忘记口令时使用 `mirgit reset-password`
   子命令重置（见上文「命令行用法」）。

## 添加第一个平台

1. 登录进入主界面（`/app`），点左侧平台栏下方「设置」→「添加平台」。
2. 选择平台类型：GitHub / AtomGit / Codeup 的访问地址与 API 基址固定只读；
   Gitea / Forgejo / CNB / GitLab 预填默认可改地址（自建实例填自己的站点地址）。
   切换类型会清空表单其余字段并回填对应地址预设。
3. 填写名称、用户名、访问令牌；AtomGit 还需「网页令牌」（浏览器 F12 复制），
   Codeup 可填「团队前缀」，按需维护「组织名映射」。
4. 保存后选中平台，点顶栏「刷新」拉取仓库列表。各平台令牌所需权限见
   [平台提供商](04-providers.md)。

## 品牌图标与安装为应用（PWA）

- 全站标签页显示 MirGit 品牌图标（`/favicon.svg`，`/favicon.ico` 兜底同一
  品牌资产）；`frontend/public/` 下的 `manifest.webmanifest`、`icon-192.png`、
  `icon-512.png` 构成可安装的 Web App Manifest。
- 在浏览器地址栏或菜单选择「安装」后，应用以 manifest 声明的名称、图标与独立
  窗口打开。所有页面 `<head>` 均声明 manifest。
- 安装与离线缓存依赖安全上下文：`localhost` 或 HTTPS 可用；通过 HTTP（如
  `http://<主机IP>:18686`）访问时 Service Worker 无法注册，降级为普通网页，
  其余功能不受影响。
- Service Worker（`/sw.js`）仅在生产构建注册：页面导航网络优先（离线回退缓存），
  脚本/样式/图标等带内容指纹的静态资源缓存优先；`/api/` 请求始终直连后端。

## 数据备份

默认 SQLite 模式下需要备份的是数据目录（默认 `./data/`）；使用 PostgreSQL / MySQL 时
备份对应数据库即可。

| 文件 | 内容 |
|---|---|
| `mirgit.db` | SQLite 数据库（平台条目含令牌、全局设置、管理员口令哈希、仓库缓存） |
| `config.toml`（可选） | 服务配置（存在且修改过时一并备份） |

数据库中的平台令牌为明文存储，请限制数据目录与数据库文件的访问权限。
SQLite 热备份建议用 `sqlite3 mirgit.db ".backup backup.db"`；外部数据库使用各自备份工具。
