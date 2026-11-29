# mirrord 构建 / 开发 / 测试命令（Tauri 2：Rust 后端 + frontend/ Web 前端）
# 用法: just [命令] [参数]（不带参数显示命令列表）

# 显示命令列表（默认）
default:
    @just --list

# 实际构建目录（尊重 CARGO_TARGET_DIR，未设置时为 target/）
target_dir := ```cargo metadata --no-deps --format-version 1 2>/dev/null | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4```

# ---------- 前端（frontend/，Vite + React + TypeScript） ----------

# 安装前端依赖（npm ci 优先，无 lockfile 时回退 npm install）
[group('frontend')]
fe-install:
    @cd frontend && if [ -f package-lock.json ]; then npm ci; else npm install; fi

# 前端类型检查 + vitest 测试 + 生产构建（tsc --noEmit && vitest run && vite build）
[group('frontend')]
fe-build:
    @cd frontend && npm run build

# 前端测试（vitest run）
[group('frontend')]
fe-test:
    @cd frontend && npx vitest run

# 前端开发服务器（Vite，http://localhost:5173）
[group('frontend')]
fe-dev:
    @cd frontend && npm run dev

# ---------- Rust 后端（src/） ----------

# 快速类型检查
[group('build')]
check:
    cargo check --all-targets

# 编译 release 版本（先构建前端：tauri context 需要 frontend/dist）
[group('build')]
build: fe-build
    cargo build --release

# 开发运行（Tauri dev：自动拉起 Vite dev server + WebView 窗口；CLI 为 frontend 本地 @tauri-apps/cli）
# WEBKIT_DISABLE_DMABUF_RENDERER=1：规避 WebKitGTK DMABUF 合成器崩溃（toast 等浮层出现/消失后白屏）
[group('build')]
dev:
    WEBKIT_DISABLE_DMABUF_RENDERER=1 frontend/node_modules/.bin/tauri dev

# 静态检查（clippy；项目验证基线为不带 -D warnings，警告不阻断）
[group('quality')]
clippy:
    cargo clippy --all-targets

# 运行测试（后端 mockito 单测 + 前端 vitest 契约/组件测试）
[group('quality')]
test: test-rs test-fe

# 仅后端测试（cargo test）
[group('quality')]
test-rs:
    cargo test

# 仅前端测试（vitest run）
[group('quality')]
test-fe: fe-test

# 格式化代码（cargo fmt）
[group('quality')]
fmt:
    cargo fmt --all

# ---------- 打包 ----------

# Tauri 全量打包（前端 build + release 编译 + 平台 bundle，产物在 target/release/bundle/）
[group('package')]
package:
    frontend/node_modules/.bin/tauri build

# 安装打包所需 CLI（frontend 本地 @tauri-apps/cli，预编译二进制，秒装）
[group('package')]
tools:
    @cd frontend && npm install -D @tauri-apps/cli
