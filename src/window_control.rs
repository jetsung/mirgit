//! 跨桌面窗口可见性与托盘控制：隐藏到托盘 / 从托盘恢复。
//!
//! 参考 quota-watch（recur）实现：
//! 1. KWin D-Bus 脚本（KDE Wayland / X11）：通过 /Scripting 接口控制
//!    w.minimized 与 w.skipTaskbar，并激活窗口；
//! 2. X11 回退：通过 wmctrl 增删 skip_taskbar 并通过 wmctrl -a 激活恢复窗口；
//! 3. 跨平台兜底：静默降级，不阻断主流程。

#[allow(unused_imports)]
use std::process::Command;

/// 隐藏到托盘：最小化窗口并从任务栏隐藏图标（托盘与进程保持常驻）。
pub fn hide_to_tray() {
    #[cfg(target_os = "linux")]
    {
        if hide_via_kwin() {
            return;
        }
        hide_via_wmctrl();
    }
}

/// 从托盘恢复：取消最小化、清除任务栏隐藏并置顶激活。
pub fn restore_from_tray() {
    #[cfg(target_os = "linux")]
    {
        if activate_via_kwin() {
            return;
        }
        activate_via_wmctrl();
    }
}

// ----- KWin D-Bus 脚本通道（KDE Wayland / X11） -----

#[cfg(target_os = "linux")]
const KWIN_SERVICE: &str = "org.kde.KWin";

#[cfg(target_os = "linux")]
fn run_kwin_script(name: &str, body: &str) -> bool {
    const HEADER: &str = "\
(function() {
    var wins = (typeof workspace.windowList === 'function')
        ? workspace.windowList() : workspace.clientList();
    for (var i = 0; i < wins.length; i++) {
        var w = wins[i];
        if (w.resourceClass && (w.resourceClass.indexOf('mirrord') !== -1 || w.caption.indexOf('mirrord') !== -1)) {
";
    const FOOTER: &str = "\
        }
    }
})();
";
    let path = std::env::temp_dir().join(format!("mirrord-{name}.js"));
    if std::fs::write(&path, format!("{HEADER}{body}{FOOTER}")).is_err() {
        return false;
    }
    let qdbus = |args: &[&str]| -> Option<std::process::Output> {
        let mut c = Command::new("qdbus");
        c.arg(KWIN_SERVICE).args(args);
        c.output().ok()
    };
    let _ = qdbus(&["/Scripting", "org.kde.kwin.Scripting.unloadScript", name]);
    let Some(out) = qdbus(&[
        "/Scripting",
        "org.kde.kwin.Scripting.loadScript",
        path.to_string_lossy().as_ref(),
        name,
    ]) else {
        return false;
    };
    let id: i32 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(-1);
    if id < 0 {
        return false;
    }
    let _ = qdbus(&[&format!("/Scripting/Script{id}"), "org.kde.kwin.Script.run"]);
    let _ = qdbus(&["/Scripting", "org.kde.kwin.Scripting.unloadScript", name]);
    true
}

#[cfg(target_os = "linux")]
fn activate_via_kwin() -> bool {
    run_kwin_script(
        "activate",
        "\
        w.minimized = false;
        w.skipTaskbar = false;
        if (typeof workspace.activeWindow !== 'undefined') { workspace.activeWindow = w; }
        else { workspace.activeClient = w; }
",
    )
}

#[cfg(target_os = "linux")]
fn hide_via_kwin() -> bool {
    run_kwin_script(
        "hide",
        "\
        w.minimized = true;
        w.skipTaskbar = true;
",
    )
}

// ----- X11 wmctrl 通道（XFCE / GNOME / MATE 等 X11 桌面） -----

#[cfg(target_os = "linux")]
fn hide_via_wmctrl() {
    let ok = Command::new("wmctrl")
        .args(["-x", "-r", "mirrord", "-b", "add,skip_taskbar"])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = Command::new("wmctrl")
            .args(["-r", "mirrord", "-b", "add,skip_taskbar"])
            .status();
    }
}

#[cfg(target_os = "linux")]
fn activate_via_wmctrl() {
    // 清除任务栏跳过标记
    let _ = Command::new("wmctrl")
        .args(["-x", "-r", "mirrord", "-b", "remove,skip_taskbar"])
        .status();
    let _ = Command::new("wmctrl")
        .args(["-r", "mirrord", "-b", "remove,skip_taskbar"])
        .status();

    // 激活并置顶窗口（EWMH _NET_ACTIVE_WINDOW：自带取消最小化、拉到当前工作区并聚焦）
    let ok = Command::new("wmctrl")
        .args(["-x", "-a", "mirrord"])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = Command::new("wmctrl")
            .args(["-a", "mirrord"])
            .status();
    }
}
