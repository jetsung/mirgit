# MirGit 本地开发任务。
#
# 工具链（rust / node 等）可用 mise 管理；提交前建议先跑 `just check`。
# 注意：cargo build 会经 rust-embed 在编译期嵌入 frontend/dist，
# 改完前端先 `just frontend-build` 再构建后端。

# 默认：列出全部任务
default:
    @just --list

# ---- 后端（默认监听 0.0.0.0:18686，数据目录 ./data）----

# 启动后端开发服务（Web 界面：http://127.0.0.1:18686）
# 可附带参数，例如：just backend --listen 127.0.0.1:18686
[group('backend')]
@backend *args:
    cargo run -- {{ args }}

# 构建发布版（先构建前端产物，rust-embed 编译期需要 frontend/dist）
[group('backend')]
@build:
    just frontend-build
    cargo build --release

# ---- 前端（frontend/，Astro 纯多页 + TypeScript，无 React）----

# 安装前端依赖（首次使用或 package-lock.json 变更后）
[group('frontend')]
@frontend-install:
    npm --prefix frontend ci

# exec 去掉一层 shell 包装，减少信号转发丢失的环节
# 启动前端 dev server（astro dev，/api 代理到 127.0.0.1:18686）
# ASTRO_DEV_BACKGROUND=1 关闭 astro 7 的 agent 自动后台化：否则在 AI agent 终端下
# astro dev 会后台化并立刻退出，导致 just dev 的 wait -n 提前触发、后端被清理。
[group('frontend')]
@frontend:
    ASTRO_DEV_BACKGROUND=1 exec npm --prefix frontend run dev

# 构建前端静态产物到 frontend/dist（rust-embed 编译期依赖）
[group('frontend')]
@frontend-build:
    npm --prefix frontend run build

# ---- 检查（提交前建议全跑一遍）----

# 自动修复 Rust 代码格式（等价于去掉 --check 的 cargo fmt）
[group('check')]
@fmt:
    cargo fmt --all

# 后端 + 前端全量检查（fmt/clippy/test + 类型检查/vitest）
[group('check')]
@check:
    cargo fmt --all -- --check
    cargo clippy --all-targets -- -D warnings
    cargo test
    npm --prefix frontend run test
    npm --prefix frontend run typecheck

# 前端生产构建（astro build）
[group('check')]
@frontend-check:
    npm --prefix frontend run build

# ---- Docker ----

# 构建镜像（中国网络走国内源；国际/上线改用 docker/Dockerfile）
# 可附带参数，例如：just docker-build TAG=mirgit:dev
[group('docker')]
@docker-build TAG='mirgit:dev':
    docker build -f docker/CN.Dockerfile -t {{ TAG }} .

# 启动 compose（首次会按需构建 mirgit:dev；数据卷 ./data 需先 chown 65532:65532）
[group('docker')]
@docker-up *args:
    docker compose -f docker/compose.yaml up -d {{ args }}

# 停止并移除 compose 容器
[group('docker')]
@docker-down:
    docker compose -f docker/compose.yaml down

# ---- 文档（zensical，源 docs/，产物 site/）----

# 构建文档站点到 site/（--clean 先清理旧产物）
# 可附带参数，例如：just docs-build --strict
[group('docs')]
@docs-build *args:
    zensical build --clean {{ args }}

# 本地预览文档站点（热更新）
# 可附带参数，例如：just docs-serve --dev-addr 127.0.0.1:8001
[group('docs')]
@docs-serve *args:
    zensical serve {{ args }}

# ---- 组合 ----

# 同时启动后端与前端本地调试（Ctrl-C 一并退出；任一退出则整体结束）
# 用 setsid 让每个子任务成为独立进程组长，退出时 kill -PID 整组击杀；
# wait -n 在任一子任务退出后触发 cleanup 整组击杀，避免 npm/astro 被孤儿化。
# 首次使用先 `just frontend-install`。
[group('dev')]
dev:
    #!/usr/bin/env bash
    set -euo pipefail
    pids=()
    cleanup() {
        for p in "${pids[@]}"; do
            kill -- -"$p" 2>/dev/null || true
        done
    }
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    setsid just backend & pids+=("$!")
    # 等后端端口就绪（cargo 首次编译可能耗时），避免前端先起时 /api 代理拿到 502。
    # 后端进程提前退出则不等，交给下面的 wait -n 退出。
    for _ in $(seq 1 480); do
        curl -sf -o /dev/null http://127.0.0.1:18686/api/version && break
        kill -0 "${pids[0]}" 2>/dev/null || break
        sleep 0.5
    done
    setsid just frontend & pids+=("$!")
    wait -n

# 匹配串用 [x] 写法避免 pkill 命中本进程自身。
# 停止所有本地开发服务（后端 18686 与前端 astro dev 的 node/cargo 进程）
[group('dev')]
@stop:
    pkill -TERM -f 'node .*[a]stro' 2>/dev/null || true
    pkill -TERM -f 'npm --prefix [f]rontend' 2>/dev/null || true
    pkill -TERM -f '(debug|release)/mirgi[t]' 2>/dev/null || true
    pkill -TERM -f 'just (de[v]|fronten[d]|backen[d]|docs-[a-z]+)' 2>/dev/null || true
    sleep 1
    @echo "本地开发服务已停止"
