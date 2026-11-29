//! mirrord 入口：初始化日志与配置/缓存加载，以 Tauri（WebView + React 前端）启动桌面应用。

mod cache;
mod commands;
mod config;
mod events;
mod logic;
mod models;
mod providers;
mod tasks;
mod tray;

use std::sync::Mutex;
use tauri::Manager;

fn main() {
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

    // 全局请求超时：以配置为准初始化 providers 的模块级超时状态。
    providers::set_request_timeout_secs(app_config.request_timeout_secs);

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "mirrord 启动");

    let state = commands::SharedState::new(Mutex::new(commands::AppStateHolder {
        config: app_config,
        repos_cache,
        selected_platform_id: None,
        repo_deleting: false,
        mirror_applying: false,
    }));

    tauri::Builder::default()
        .manage(state)
        .setup(|app| {
            // 系统托盘：创建失败安全降级（has_tray=false → 关闭按钮直接退出）。
            let has_tray = tray::setup_tray(app.handle());
            app.manage(crate::tray::TrayFlags { has_tray });
            Ok(())
        })
        .on_window_event(|window, event| {
            // 关闭拦截：托盘有效时关闭按钮隐藏到托盘；无托盘（降级）直接退出。
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let has_tray = window
                    .app_handle()
                    .try_state::<tray::TrayFlags>()
                    .map(|f| f.has_tray)
                    .unwrap_or(false);
                if logic::should_hide_on_close(has_tray, false) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_config,
            commands::save_platform,
            commands::delete_platform,
            commands::add_proxy,
            commands::delete_proxy,
            commands::official_urls,
            commands::get_global_settings,
            commands::set_global_settings,
            commands::select_platform,
            commands::get_selected_platform,
            commands::reorder_platforms,
            commands::get_repos,
            commands::refresh_repos,
            commands::fetch_repo_details,
            commands::update_repo,
            commands::delete_repo,
            commands::repo_deleting,
            commands::list_mirrors,
            commands::add_mirror,
            commands::remove_mirror,
            commands::mirror_applying,
            commands::check_target_repo,
            commands::create_target_repo,
            commands::open_in_browser,
        ])
        .run(tauri::generate_context!())
        .expect("Tauri 应用启动失败");
}
