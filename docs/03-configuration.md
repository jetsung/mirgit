# 配置参考

配置三级覆盖：**默认值 ← 配置文件 `config.toml` ← 环境变量 `MIRGIT_*`**。
配置文件路径可用 `MIRGIT_CONFIG` 指定（默认 `./config.toml`）；文件不存在时
使用默认值启动，可用 `mirgit init` 生成带注释的示例配置。

## 配置项

| 配置项 | 环境变量 | 默认值 | 说明 |
|---|---|---|---|
| `listen` | `MIRGIT_LISTEN` | `0.0.0.0:18686` | HTTP 监听地址 |
| `data_dir` | `MIRGIT_DATA_DIR` | `./data` | 数据目录（默认 SQLite 数据库 `mirgit.db` 所在位置；使用外部数据库时不参与存储） |
| `database_url` | `MIRGIT_DATABASE_URL`（兼容 `DATABASE_URL`，`MIRGIT_` 优先） | 无（默认 SQLite） | 数据库连接 URL：`postgres://…`、`mysql://…` 或 `sqlite://<路径>?mode=rwc` |
| `cache_url` | `MIRGIT_CACHE_URL`（兼容 `REDIS_URL`，`MIRGIT_` 优先） | 无（仅数据库 `repo_cache` 表） | 仓库缓存同步 URL：`redis://…`、`rediss://…`、`valkey://…`、`valkeys://…` |
| `admin_password` | `MIRGIT_ADMIN_PASSWORD` | 无 | 预置管理员口令，仅首次创建口令时生效；忘记口令用 `mirgit reset-password` 重置 |
| `mcp_token` | `MIRGIT_MCP_TOKEN` | 无（使用设置页生成的令牌或关闭） | MCP 访问令牌（启用 `/mcp` 端点）；优先级高于数据库设置中生成的令牌 |
| — | `MIRGIT_CONFIG` | `./config.toml` | 配置文件路径（仅环境变量） |
| — | `RUST_LOG` | `info` | 日志级别（tracing `EnvFilter` 语法） |

环境变量为空字符串时视为未设置；非空值优先级高于 `config.toml`。

## 示例

=== "config.toml"

    ```toml
    # MirGit 服务配置文件
    # HTTP 监听地址
    listen = "0.0.0.0:18686"

    # 数据目录（默认 SQLite 数据库存放位置）
    data_dir = "./data"

    # 数据库连接 URL（不设置时使用 <data_dir>/mirgit.db 的 SQLite）
    # 支持 postgres://user:pass@host:5432/mirgit、mysql://user:pass@host:3306/mirgit、
    # sqlite://<路径>?mode=rwc（自定义 SQLite 文件）
    #database_url = "postgres://mirgit:change-me@127.0.0.1:5432/mirgit"

    # 仓库列表缓存同步 URL（不设置时仅写数据库 repo_cache 表；配置后先入库再同步
    # 更新 Redis / Valkey，启动时从数据库回填）
    # 支持 redis://[[user]:pass@]host:6379[/db]、rediss://…、valkey://…、valkeys://…
    #cache_url = "redis://127.0.0.1:6379/0"

    # 预置管理员口令（仅首次设置口令时生效；也可用环境变量 MIRGIT_ADMIN_PASSWORD）
    #admin_password = "change-me"

    # MCP 访问令牌（配置后启用 /mcp 端点，优先级高于全局设置中生成的令牌；
    # 也可用环境变量 MIRGIT_MCP_TOKEN，环境变量优先；留空/不设置时使用设置页生成的令牌）
    #mcp_token = "mgt-change-me"
    ```

=== "环境变量"

    ```bash
    export MIRGIT_LISTEN=127.0.0.1:18686
    export MIRGIT_DATA_DIR=/var/lib/mirgit
    # 可选：改用外部 PostgreSQL / MySQL（缺省为 <data_dir>/mirgit.db）
    # export MIRGIT_DATABASE_URL='postgres://mirgit:change-me@127.0.0.1:5432/mirgit'
    # 也兼容通用别名 DATABASE_URL；两者都设置时 MIRGIT_DATABASE_URL 优先
    # 可选：额外同步仓库列表缓存到 Redis / Valkey（缺省仅写数据库 repo_cache 表）
    # export MIRGIT_CACHE_URL='redis://127.0.0.1:6379/0'
    # 也兼容通用别名 REDIS_URL；两者都设置时 MIRGIT_CACHE_URL 优先
    export MIRGIT_ADMIN_PASSWORD='first-login-password'
    # 可选：MCP 访问令牌（也可在全局设置弹窗中生成；环境变量优先级最高）
    # export MIRGIT_MCP_TOKEN='mgt-change-me'
    export RUST_LOG=info
    cargo run --release
    ```

=== "Docker Compose"

    ```yaml
    services:
      mirgit:
        image: ghcr.io/jetsung/mirgit:latest
        container_name: mirgit
        restart: unless-stopped
        environment:
          MIRGIT_ADMIN_PASSWORD: "${MIRGIT_ADMIN_PASSWORD}"
          # 数据库连接 URL（可选）；留空/未设置为 SQLite（/app/data/mirgit.db）
          # MIRGIT_DATABASE_URL: "postgres://mirgit:change-me@db:5432/mirgit"
          # 仓库缓存同步地址（可选）；留空/未设置时仅使用数据库 repo_cache 表
          # MIRGIT_CACHE_URL: "redis://valkey:6379/0"
          # MCP 访问令牌（可选）；留空/未设置时使用全局设置中生成的令牌
          # MIRGIT_MCP_TOKEN: "${MIRGIT_MCP_TOKEN}"
          RUST_LOG: info
        ports:
          - "18686:18686"
        volumes:
          - ./data:/app/data
    ```

    容器内已默认监听 `0.0.0.0:18686`、数据目录 `/app/data`，通常无需设置
    `MIRGIT_LISTEN` / `MIRGIT_DATA_DIR`。

## 重置管理员口令

忘记管理员口令时，停止服务后执行 `mirgit reset-password`（容器部署：
`docker exec -it mirgit mirgit reset-password`），按提示输入新口令（≥6 个字符）。
该命令读取同一份配置（`MIRGIT_CONFIG` / `MIRGIT_DATA_DIR` / `MIRGIT_DATABASE_URL`），
直接覆盖数据库中的口令哈希，不校验旧口令；完成后重启服务即可用新口令登录，
平台条目与令牌不受影响。

## 运行期设置（全局设置弹窗）

| 设置 | 默认值 | 范围 | 说明 |
|---|---|---|---|
| `request_timeout_secs` | `30` | `1`–`600` | 单次平台 HTTP 请求的**总超时**（秒） |

全局设置保存在数据库 `settings` 表（键 `request_timeout_secs`），重启保留；
界面「设置」→「全局设置」保存后立即对之后构建的所有平台客户端生效。

全局设置弹窗同时提供「MCP 服务」区块：显示 `/mcp` 端点地址、令牌状态与来源，可
生成/重置/停用数据库中的 MCP 令牌（键 `mcp_token`，明文仅在生成时展示一次）。
生效令牌来源优先级：环境变量 `MIRGIT_MCP_TOKEN` > `config.toml` 的 `mcp_token` >
数据库设置 `mcp_token`；三者均未配置时 `/mcp` 拒绝所有请求（默认关闭）。

## 数据库

默认使用 SQLite（`<data_dir>/mirgit.db`）；设置 `database_url` / `MIRGIT_DATABASE_URL`
后改用 PostgreSQL 或 MySQL。启动时按后端执行 `migrations/{sqlite,postgres,mysql}/`
中的迁移并自动建表。

| 表 | 内容 |
|---|---|
| `platforms` | 平台条目（含 API 令牌与网页令牌，**明文存储**） |
| `settings` | KV 全局设置（`request_timeout_secs`、`mcp_token`） |
| `auth` | 单行管理员口令哈希（argon2id） |
| `repo_cache` | 各平台仓库列表缓存（按 `platform_id` 一行，JSON 数组），主数据；配置 Redis / Valkey 后额外同步到 Hash `mirgit:repo_cache` |

### 使用 PostgreSQL / MySQL

连接 URL 形如 `postgres://user:pass@host:5432/mirgit`（或 `postgresql://`）、
`mysql://user:pass@host:3306/mirgit`（或 `mariadb://`）；自定义 SQLite 文件用
`sqlite://<路径>?mode=rwc`。数据库需预先创建，账号需具备建表与读写权限；
已有表由启动迁移管理。外部数据库模式下 `data_dir` 不参与数据存储。

`docker/compose.yaml` 内置 PostgreSQL / MySQL 示例服务（compose profiles，默认不启动；
凭据仅演示，生产请修改），配合 `MIRGIT_DATABASE_URL` 使用：

```bash
# PostgreSQL
docker compose -f docker/compose.yaml --profile postgres up -d postgres
MIRGIT_DATABASE_URL='postgres://mirgit:mirgit@postgres:5432/mirgit' \
  docker compose -f docker/compose.yaml --profile postgres up -d

# MySQL
docker compose -f docker/compose.yaml --profile mysql up -d mysql
MIRGIT_DATABASE_URL='mysql://mirgit:mirgit@mysql:3306/mirgit' \
  docker compose -f docker/compose.yaml --profile mysql up -d
```

### 仓库缓存后端 {#cache-backend}

仓库列表（`repo_cache`）以**数据库 `repo_cache` 表为主数据**；配置
`cache_url` / `MIRGIT_CACHE_URL`（兼容通用别名 `REDIS_URL`，`MIRGIT_` 优先）后，
在写库之后再同步一份到 Redis / Valkey Hash `mirgit:repo_cache`（field = 平台 id，
value = 仓库摘要 JSON）：

| 配置 | 写入位置 | 说明 |
|---|---|---|
| 未设置（默认） | 数据库 `repo_cache` 表 | 随主数据库一起持久化，无需额外组件；表按 `platform_id` 一行存仓库摘要 JSON |
| 设置缓存 URL | 数据库 `repo_cache` 表 + Redis / Valkey Hash | 同一 Redis 协议；每次写入先入库，再同步更新 Hash |

- URL 支持 `redis://[[user]:pass@]host:6379[/db]`、`rediss://…`（TLS）、
  `valkey://…`、`valkeys://…`（Valkey scheme 自动归一化为 `redis://` / `rediss://`）。
- **写路径顺序**：点击刷新（以及更新详情、删除仓库、更新镜像列表）时，先写数据库
  入库，再同步更新 Redis / Valkey（`HSET` / `HDEL`），最后推送数据给前端。
  Redis 写失败仅记警告、不回滚已入库数据；数据库写失败则视为保存失败。
- **启动加载**：进程内始终维护全量内存快照（读热缓存），启动时从数据库全量加载
  （真源）；配置 Redis / Valkey 时用数据库内容原子回填（`DEL` + `HSET` 事务，
  清除陈旧字段），回填失败仅记警告。
- 删除平台时数据库缓存行与 Redis / Valkey 字段一并删除；已配置缓存服务但启动时
  连不上 Redis / Valkey 会直接报错退出（不静默降级）；运行期写失败记警告日志，
  内存与数据库仍保持最新。
- 多个实例共用同一个 Redis 时共享 `mirgit:repo_cache` 键，适合按部署隔离 Redis
  DB / 实例；数据库为真源，重启会把 Redis 对齐到数据库。

`docker/compose.yaml` 内置 Valkey 示例服务（compose profile `valkey`，默认不启动），
配合 `MIRGIT_CACHE_URL` 使用：

```bash
docker compose -f docker/compose.yaml --profile valkey up -d valkey
MIRGIT_CACHE_URL='redis://valkey:6379/0' \
  docker compose -f docker/compose.yaml --profile valkey up -d
```

!!! warning "数据库访问权限"

    平台令牌保存在数据库的 `platforms` 表中，MCP 访问令牌保存在 `settings` 表中
    （界面与日志中始终脱敏展示）。SQLite 模式下请限制数据目录及 `mirgit.db` 的访问权限；
    PostgreSQL / MySQL 模式下请限制账号与库的访问权限；备份时一并保护。

会话由 tower-sessions 内存存储承载（Cookie 有效期 24 小时不活动过期），
**服务重启后所有会话失效，需要重新登录**；平台条目与设置不受影响。
