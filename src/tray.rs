use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::icon;

/// 系统托盘触发的动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// 切换窗口显示/隐藏
    Toggle,
    /// 显式恢复显示窗口并聚焦
    Show,
    /// 退出应用进程
    Quit,
}

/// 纯函数：将托盘菜单项 ID 映射为对应的托盘动作
pub fn menu_id_to_action(id: &str) -> Option<TrayAction> {
    match id {
        "toggle" => Some(TrayAction::Toggle),
        "open" | "show" => Some(TrayAction::Show),
        "quit" => Some(TrayAction::Quit),
        _ => None,
    }
}

/// 托盘状态持有者。
///
/// 持有 `TrayIcon` 和关联的 `Menu`。
/// 必须在主线程创建并在主线程 Drop。
pub struct TrayState {
    #[allow(dead_code)]
    pub tray_icon: TrayIcon,
    #[allow(dead_code)]
    pub menu: Menu,
}

/// 在主线程尝试创建系统托盘。
///
/// 若图标解码失败、菜单创建失败或当前环境无 StatusNotifierItem 宿主，
/// 则记录 `tracing::warn!` 并返回 `None`（安全降级）。
pub fn create_tray() -> Option<TrayState> {
    let icon = match icon::load_tray_icon() {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!("加载托盘图标失败: {e:#}");
            return None;
        }
    };

    let menu = Menu::new();
    let toggle_item = MenuItem::with_id(MenuId::new("toggle"), "打开 / 隐藏", true, None);
    let quit_item = MenuItem::with_id(MenuId::new("quit"), "退出", true, None);

    if let Err(e) = menu.append(&toggle_item) {
        tracing::warn!("添加托盘菜单[打开 / 隐藏]失败: {e:#}");
        return None;
    }
    if let Err(e) = menu.append(&quit_item) {
        tracing::warn!("添加托盘菜单[退出]失败: {e:#}");
        return None;
    }

    let tray_builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu.clone()))
        .with_tooltip("mirrord")
        .with_icon(icon);

    match tray_builder.build() {
        Ok(tray_icon) => {
            tracing::info!("系统托盘初始化成功");
            Some(TrayState { tray_icon, menu })
        }
        Err(e) => {
            tracing::warn!("创建系统托盘失败（可能当前桌面环境不支持 StatusNotifierItem/D-Bus）: {e:#}");
            None
        }
    }
}

/// 启动托盘事件泵后台线程。
///
/// 每 100ms 轮询一次全局 `TrayIconEvent::receiver()` 与 `MenuEvent::receiver()`，
/// 将收集到的动作推入共享队列，并通过 `ctx.request_repaint()` 唤醒 UI。
///
/// 注意：该线程仅操作全局 channel，不捕获也不持有 `TrayState` / `TrayIcon`。
pub fn spawn_event_pump(ctx: egui::Context, queue: Arc<Mutex<Vec<TrayAction>>>) {
    let _ = thread::Builder::new()
        .name("mirrord-tray-pump".into())
        .spawn(move || {
            let tray_rx = TrayIconEvent::receiver();
            let menu_rx = MenuEvent::receiver();

            loop {
                let mut actions = Vec::new();

                while let Ok(event) = tray_rx.try_recv() {
                    if let TrayIconEvent::Click { button, .. } = event
                        && button == MouseButton::Left
                    {
                        actions.push(TrayAction::Show);
                    }
                }

                while let Ok(event) = menu_rx.try_recv() {
                    if let Some(action) = menu_id_to_action(event.id.0.as_str()) {
                        actions.push(action);
                    }
                }

                if !actions.is_empty() {
                    if let Ok(mut q) = queue.lock() {
                        q.extend(actions);
                    }
                    ctx.request_repaint();
                }

                thread::sleep(Duration::from_millis(100));
            }
        });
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
