//! mirrord 入口：初始化日志与 tokio 多线程 runtime，启动 eframe 桌面应用。

mod app;
mod cache;
mod config;
mod icon;
mod models;
mod providers;
mod tray;
mod window_control;

use app::MyApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    // 日志：遵循 RUST_LOG，缺省 info 级别。
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let (app_config, config_warnings) = match config::load_config() {
        Ok(result) => result,
        Err(e) => {
            eprintln!("读取配置失败，本次运行使用空配置：{e}");
            (Default::default(), Vec::new())
        }
    };
    for warning in &config_warnings {
        eprintln!("配置警告：{warning}");
    }

    // 加载各平台仓库列表缓存（~/.cache/mirrord/平台名称.json）。
    let mut repos_cache = cache::load_all_repos().unwrap_or_else(|e| {
        eprintln!("加载仓库缓存失败，本次运行使用空缓存：{e}");
        Default::default()
    });
    // AtomGit 历史缓存里的 owner 是仓库创建者：按 `full_name` 的真实归属归一化，
    // 避免刷新之前用创建者路径寻址到同名旧项目（下一次刷新会把结果写回缓存文件）。
    for platform in &app_config.platforms {
        if platform.platform_type == models::PlatformType::AtomGit
            && let Some(repos) = repos_cache.get_mut(&platform.id)
        {
            providers::atomgit::normalize_cached_repos(repos);
        }
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("构建 tokio 多线程 runtime 失败");

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "mirrord 启动");

    // 应用窗口图标：解码内嵌 PNG 为 egui::IconData；失败时退回默认空图标并报警。
    let icon_data = match icon::load_app_icon() {
        Ok(icon) => icon,
        Err(e) => {
            tracing::warn!("解码应用图标失败，使用默认图标: {e:#}");
            egui::IconData::default()
        }
    };

    // 系统托盘状态（在主线程创建；失败时安全降级为 None 并记 warn）。
    let tray = tray::create_tray();

    // 主窗体选项：图标、应用 ID 与最小尺寸限制。
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_app_id("mirrord")
            .with_icon(icon_data)
            .with_min_inner_size(egui::vec2(900.0, 600.0)),
        ..Default::default()
    };
    let app = MyApp::new(runtime, app_config, repos_cache, tray);
    eframe::run_native(
        "mirrord",
        native_options,
        Box::new(move |_cc| Ok(Box::new(app))),
    )
}
