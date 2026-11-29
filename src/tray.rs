//! 系统托盘（Tauri 内建 tray-icon 能力，底层同为 tray-icon/ksni）：
//! 菜单「打开 / 隐藏」「退出」，左键单击恢复窗口并聚焦；
//! 创建失败记 `tracing::warn!` 并安全降级（关闭按钮直接退出）。

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

const ICON_PNG_256: &[u8] = include_bytes!("../assets/icons/mirrord-256.png");

/// 托盘降级标志：`has_tray=false` 时关闭按钮直接退出（无托盘宿主环境的兜底）。
pub struct TrayFlags {
    pub has_tray: bool,
}

/// 系统托盘触发的动作（纯逻辑，供单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// 切换窗口显示/隐藏
    Toggle,
    /// 显式恢复显示窗口并聚焦
    Show,
    /// 退出应用进程
    Quit,
}

/// 纯函数：将托盘菜单项 ID 映射为对应的托盘动作。
pub fn menu_id_to_action(id: &str) -> Option<TrayAction> {
    match id {
        "toggle" => Some(TrayAction::Toggle),
        "open" | "show" => Some(TrayAction::Show),
        "quit" => Some(TrayAction::Quit),
        _ => None,
    }
}

/// 恢复显示主窗口并聚焦（托盘左键与菜单「打开 / 隐藏」共用）。
fn show_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// 切换主窗口显示/隐藏。
fn toggle_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            show_window(app);
        }
    }
}

/// 创建系统托盘并注册菜单与事件。
///
/// 图标解码或菜单创建失败时记录 `tracing::warn!` 并返回 `false`
/// （安全降级：调用方以「无托盘」模式运行，关闭按钮直接退出）。
pub fn setup_tray<R: Runtime>(app: &AppHandle<R>) -> bool {
    let result = (|| -> tauri::Result<()> {
        let toggle =
            MenuItem::with_id(app, "toggle", "打开 / 隐藏", true, None::<&str>)?;
        let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
        let menu = Menu::with_items(app, &[&toggle, &quit])?;

        let icon = tauri::image::Image::from_bytes(ICON_PNG_256)?;

        TrayIconBuilder::with_id("mirrord-tray")
            .icon(icon)
            .tooltip("mirrord")
            .menu(&menu)
            // 左键单击不走菜单：直接恢复窗口并聚焦。
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| match menu_id_to_action(event.id.as_ref()) {
                Some(TrayAction::Toggle) => toggle_window(app),
                Some(TrayAction::Show) => show_window(app),
                Some(TrayAction::Quit) => app.exit(0),
                None => {}
            })
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    show_window(tray.app_handle());
                }
            })
            .build(app)?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            tracing::info!("系统托盘初始化成功");
            true
        }
        Err(e) => {
            tracing::warn!(
                "创建系统托盘失败（可能当前桌面环境不支持托盘/D-Bus），关闭按钮将直接退出: {e:#}"
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_menu_id_to_action_mapping() {
        assert_eq!(menu_id_to_action("toggle"), Some(TrayAction::Toggle));
        assert_eq!(menu_id_to_action("open"), Some(TrayAction::Show));
        assert_eq!(menu_id_to_action("show"), Some(TrayAction::Show));
        assert_eq!(menu_id_to_action("quit"), Some(TrayAction::Quit));
        assert_eq!(menu_id_to_action("unknown"), None);
        assert_eq!(menu_id_to_action(""), None);
    }
}
