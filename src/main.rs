#![windows_subsystem = "windows"]

mod clipboard;
mod desktop;
mod instance;
mod search;
mod storage;
mod ui;

use gpui::*;
use gpui_windows::WindowsPlatform;
use std::rc::Rc;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

fn main() {
    std::panic::set_hook(Box::new(|info| {
        if let Some(local_data) = std::env::var_os("LOCALAPPDATA") {
            let path = std::path::PathBuf::from(local_data)
                .join("SoloClipboard")
                .join("panic.log");
            let _ = std::fs::write(path, format!("{info}\n"));
        }
    }));
    let startup = std::env::args_os()
        .skip(1)
        .any(|arg| arg == desktop::STARTUP_ARG);
    let launch = instance::LaunchLock::acquire().expect("无法获取启动锁");
    if launch
        .reuse_window(!startup)
        .expect("无法打开已有的剪贴板窗口")
    {
        return;
    }
    let platform = WindowsPlatform::new(false).expect("无法初始化 Windows 平台");
    Application::with_platform(Rc::new(platform)).run(move |cx| {
        cx.set_prompt_builder(ui::render_prompt);
        let bounds = Bounds::centered(None, size(px(500.0), px(700.0)), cx);
        let previous_window = if startup {
            std::ptr::null_mut()
        } else {
            unsafe { GetForegroundWindow() }
        };

        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    window_min_size: Some(size(px(400.0), px(300.0))),
                    kind: WindowKind::Normal,
                    show: !startup,
                    focus: false,
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| ui::ClipboardView::new(window, previous_window, cx)),
            )
            .unwrap();
        if startup && !window.read(cx).unwrap().has_tray() {
            cx.quit();
        } else {
            window
                .update(cx, |_, window, _| instance::register_window(window))
                .expect("无法访问剪贴板窗口")
                .expect("无法注册剪贴板窗口");
        }
        drop(launch);
    });
}
