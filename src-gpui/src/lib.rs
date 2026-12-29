#![cfg(windows)]

mod async_runtime;
mod automation_bridge;
mod connect_bar;
mod dialogs;
mod dialogs_extra;
mod dialogs_modals;
mod lock_overlay;
mod settings_view;
mod panels {
    pub mod history;
    pub mod sidebar;
    pub mod snippets;
}
pub mod session_controller;
mod shell;
mod split_resize_overlay;
mod split_view;
mod tabs;
mod terminal_element;
mod terminal_ime;
mod terminal_view;
mod theme;
mod tmux_flow;
pub mod vault_actions;
pub mod vault_bridge;

use std::path::PathBuf;

use async_runtime::spawn_core_event_loop;
use gpui_kit::component::TitleBar;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Entity, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, px, size,
};
use rus_term_core::CoreHandle;
use shell::ShellView;

/// 从命令行参数解析 `--data-dir <path>` 或 `--data-dir=<path>`。
pub fn data_dir_from_args<I, S>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if text == "--data-dir" {
            if let Some(next) = iter.next().filter(|s| !s.is_empty()) {
                return Some(PathBuf::from(next));
            }
        } else if let Some(rest) = text.strip_prefix("--data-dir=")
            && !rest.is_empty()
        {
            return Some(PathBuf::from(rest));
        }
    }
    None
}

/// 解析原生开发数据目录：`--data-dir` > `RUS_TERM_DATA_DIR` > `%LOCALAPPDATA%\RusTermDev`。
pub fn resolve_data_dir() -> PathBuf {
    if let Some(dir) = data_dir_from_args(std::env::args_os().skip(1)) {
        return dir;
    }
    if let Some(dir) = std::env::var_os("RUS_TERM_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(local).join("RusTermDev");
    }
    std::env::temp_dir().join("RusTermDev")
}

fn configure_isolated_storage() -> PathBuf {
    let dir = resolve_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if std::env::var_os("RUS_TERM_KNOWN_HOSTS").is_none() {
        // SAFETY: 在启动主循环与后台线程之前调用，进程环境变量尚未被其他线程并发读取。
        unsafe { std::env::set_var("RUS_TERM_KNOWN_HOSTS", dir.join("known_hosts")) };
    }
    dir
}

/// 启动 RusTerm 原生 GPUI 桌面窗口。
pub fn run() -> anyhow::Result<()> {
    let data_dir = configure_isolated_storage();
    gpui_kit::request_windows_opaque_window();
    let raw: serde_json::Value = serde_json::from_str(include_str!("../../resources/theme.json"))?;
    let width = raw["window"]["width"].as_f64().unwrap_or(1360.0) as f32;
    let height = raw["window"]["height"].as_f64().unwrap_or(860.0) as f32;
    let min_width = raw["window"]["minWidth"].as_f64().unwrap_or(960.0) as f32;
    let min_height = raw["window"]["minHeight"].as_f64().unwrap_or(640.0) as f32;
    let title = raw["window"]["title"]
        .as_str()
        .unwrap_or("RusTerm")
        .to_string();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            let (core, event_rx) = match CoreHandle::spawn() {
                Ok(pair) => pair,
                Err(err) => {
                    eprintln!("failed to spawn rus-term-core: {err}");
                    return;
                }
            };
            let minimum = size(px(min_width), px(min_height));
            let no_focus = std::env::var("RUS_TERM_NO_FOCUS_ON_OPEN").as_deref() == Ok("1");
            let options = WindowOptions {
                focus: !no_focus,
                window_bounds: Some(WindowBounds::centered(
                    None,
                    size(px(width), px(height)),
                    cx,
                )),
                window_min_size: Some(minimum),
                window_background: WindowBackgroundAppearance::Opaque,
                titlebar: {
                    let mut tb = TitleBar::title_bar_options();
                    tb.title = Some(title.clone().into());
                    Some(tb)
                },
                ..TitleBar::window_options()
            };
            let core_for_view = core.clone();
            let data_dir_for_view = data_dir.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                let view = cx.new(|cx| {
                    ShellView::new(core_for_view.clone(), data_dir_for_view.clone(), window, cx)
                });
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    if let Some(v) = weak.upgrade() {
                        v.update(cx, |view, _| view.save_all_now());
                    }
                    true
                });
                view
            });
            cx.spawn(async move |app: &mut gpui_kit::AsyncApp| {
                let Ok((window_handle, view)) = opened.await else {
                    return;
                };
                app.update(|cx| {
                    automation_bridge::start(&data_dir, window_handle, cx);
                    wire_core_events(event_rx, view, window_handle, cx);
                });
            })
            .detach();
        });
    Ok(())
}

fn wire_core_events(
    event_rx: tokio::sync::mpsc::UnboundedReceiver<rus_term_core::CoreEvent>,
    view: Entity<ShellView>,
    window_handle: AnyWindowHandle,
    cx: &mut App,
) {
    spawn_core_event_loop(
        event_rx,
        move |events, cx: &mut App| {
            let view = view.clone();
            let _ = cx.update_window(window_handle, move |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.handle_core_events(events, window, cx);
                });
            });
        },
        cx,
    );
}
