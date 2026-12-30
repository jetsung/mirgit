# 本地开发

工具链：Rust stable（1.95+，edition 2024）、Node.js 24 与 npm、[just](<https://just.systems>)， 文档站点需要 Python 的 `zensical`（`pip install zensical`；可选用 [mise](<https://mise.jdx.dev>) 管理版本）。

## 常用命令（justfile）

| 命令 | 说明 |
| --- | --- |
| `just backend` | 启动后端（默认 `0.0.0.0:18686`，数据目录 `./data`，SQLite；可设 `MIRGIT_DATABASE_URL` 切外部库、`MIRGIT_CACHE_URL` 切 Redis/Valkey 缓存） |
| `just frontend` | 启动 Astro dev server（5173，`/api` 代理到 18686） |
| `just dev` | 同时起前后端（先后端就绪再起前端，Ctrl-C 一并退出） |
| `just frontend-install` | 安装前端依赖（`npm --prefix frontend ci`） |
| `just frontend-build` | 构建前端产物到 `frontend/dist` |
| `just build` | 发布构建（前端产物 + `cargo build --release`） |
| `just check` | 提交门禁：fmt + clippy `-D warnings` + `cargo test` + vitest + 类型检查（`tsc --noEmit --runExternalCode`） |
| `just frontend-check` | 前端生产构建（`astro build`） |
| `just docker-build` / `docker-up` / `docker-down` | Docker 构建与 compose 启停 |
| `just docs-build` / `docs-serve` | 构建 / 本地预览文档站点（zensical） |
| `just stop` | 停止全部本地服务 |

## 前后端联调

- 后端单跑（`just backend`）即可使用完整界面：前端静态资源已嵌入二进制。 但**修改前端后需先 `just frontend-build` 再编译后端**——rust-embed 在编译期 读取 `frontend/dist`，否则嵌入的是旧产物。
- 改前端时用 `just dev` 双进程模式：Astro dev server 热更新，`/api` 请求代理到 18686 后端。开发模式不注册 Service Worker（避免热更新被缓存干扰），PWA 行为 只在生产构建产物中生效。
- 前端源码在 `frontend/src/`（纯 Astro 多页 + 原生 TypeScript，无框架运行时）： `pages/` 四个页面、`components/*.css` 样式、`lib/` 交互逻辑、`api.ts` 请求封装、 `types.ts` 与后端 SSE 载荷契约对齐（`contract.test.ts` 断言）。

## 测试与检查

```bash
just check          # 后端 fmt / clippy(-D warnings) / cargo test + 前端 vitest / 类型检查
cargo test          # 仅后端（mockito 模拟各平台 HTTP；无需真实令牌）
npm --prefix frontend run test     # 仅前端 vitest（纯函数与契约测试）
npm --prefix frontend run build    # astro build 产物验证

# 可选：对真实 PostgreSQL / MySQL 跑同一组迁移幂等与 CRUD 测试
# （未设置环境变量时自动跳过；仅指向专用测试库，会清空 platforms 等表）
MIRGIT_TEST_DATABASE_URL='postgres://mirgit:mirgit@127.0.0.1:5432/mirgit_test' \
  cargo test external_database_roundtrips_when_configured -- --nocapture

# 可选：对真实 Redis / Valkey 跑仓库缓存测试（入库 + Redis 同步 + 启动回填）
# （未设置环境变量时自动跳过；仅指向专用测试实例，会清空其 mirgit:repo_cache 键）
MIRGIT_TEST_CACHE_URL='redis://127.0.0.1:6379/0' \
  cargo test redis_roundtrip_when_configured -- --nocapture
```

- 后端测试以 mockito 验证各 provider 的请求形态、鉴权头、载荷与错误透传； 不包含需要真实凭据的线上调用。
- 数据库单测默认使用临时 SQLite 文件；`external_database_roundtrips_when_configured` 在设置 `MIRGIT_TEST_DATABASE_URL` 时对 PostgreSQL / MySQL 执行同样的迁移与 CRUD 验证； `redis_roundtrip_when_configured` 在设置 `MIRGIT_TEST_CACHE_URL` 时验证 Redis / Valkey 场景：先入库再同步、启动加载以数据库为准并回填清除陈旧字段、删除同时清理两边。
- 浏览器端到端操作由用户自行验证（界面加载的是真实平台令牌，自动化点击有误删 远端仓库的风险）。

## GitHub Actions

`.github/workflows/` 提供七条流水线：

- `ci.yml`：`main`/`dev*` 推送与 PR——前端（`npm ci`、`npm run typecheck`、`vitest`、 `astro build`）与 Rust（`cargo fmt --check`、`clippy --all-targets -- -D warnings`、 `cargo test`）并行校验。
- `docker-dev.yml`：`dev*` 分支相关路径变更——构建 amd64/arm64 镜像并推送 `ghcr.io/jetsung/mirgit:dev`（多架构清单）。
- `docker-release.yml`：版本 tag 或手工触发——推送 `:<version>` 与 `:latest`； 配置 secrets 后可选择性同步 Docker Hub / 阿里云 ACR / 腾讯云 TCR。
- `release.yml`：版本 tag（`vX.Y.Z` / `-beta*` / `-rc*`）或手工指定已有 tag—— 多平台二进制（Linux gnu/musl、macOS、Windows）与 `SHA256SUMS` 发布到 GitHub Release；`vars.BUILD_EXTRA=true` 时调用 `release-extra.yml`。
- `release-extra.yml`：由 `release.yml` 经 `workflow_call` 调用，cargo-zigbuild 交叉编译 loongarch64 / riscv64。
- `release-linux-prerelease.yml`：`v*-alpha*` / `v*-preview*` 标签仅构建验证。
- `docs.yml`：`docs/**`、`zensical.toml` 或工作流变更时构建文档站点并发布 （gh-pages，CNAME 由 `vars.PAGES_DOMAIN` 指定；可选 SSH 与 EdgeOne Pages）。

## 文档站点

文档源在 `docs/`（zensical，配置见 `zensical.toml`），构建输出到 `site/`：

```bash
just docs-build    # 等价 zensical build --clean
just docs-serve    # 本地预览（热更新）
```

新增页面后在 `zensical.toml` 的 `nav` 中登记顺序；`docs/openapi.yaml` 为 REST 接口的机器可读契约，`docs/API.md` 为上游平台 API 索引。

## 品牌与 PWA 资源

`frontend/public/` 下的资源随构建原样复制到产物根：

| 文件 | 说明 |
| --- | --- |
| `favicon.svg` | 品牌图标（与 `assets/icons/mirgit.svg` 同源，Rust 侧 `/favicon.ico` 兜底同资产） |
| `icon-192.png` / `icon-512.png` | Web App Manifest 应用图标，由 `favicon.svg` 派生 |
| `manifest.webmanifest` | Web App Manifest（名称、图标、主题色、`standalone`） |
| `sw.js` | 静态资源 Service Worker（缓存名 `mirgit-static-v1`） |

图标由 SVG 重新导出（如 `rsvg-convert -w 512 -h 512 public/favicon.svg -o public/icon-512.png`）。 修改 `sw.js` 的缓存策略或静态资源版本时同步 bump `CACHE_NAME`，激活阶段会清理 旧版本缓存。后端静态资源 MIME 映射在 `src/web/mod.rs` 的 `lookup_mime`，新增 扩展名（如 `application/manifest+json`）须同步。

## 代码结构速览

新增平台适配器的完整清单（模型枚举、地址预设、`providers/<platform>.rs`、工厂、 mockito 单测、文档）见仓库根 [AGENTS.md](<https://github.com/jetsung/mirgit/blob/dev/AGENTS.md>)「新增平台 provider 清单」； 模块划分与数据模型见[架构设计](<https://mirgit.gcli.cn/01-architecture/index.md>)，完整行为规范见 [功能规范（SPEC）](<https://mirgit.gcli.cn/SPEC/index.md>)。
