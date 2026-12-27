#![cfg(windows)]

mod app;
mod async_runtime;
mod connect_bar;
mod dialogs;
mod terminal_element;
mod terminal_ime;
mod terminal_view;
mod theme;

use std::path::PathBuf;

use app::TerminalAppView;
use async_runtime::spawn_core_event_loop;
use gpui_kit::component::TitleBar;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Entity, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, px, size,
};
use rus_term_core::CoreHandle;

/// 解析原生开发数据目录：`RUS_TERM_DATA_DIR` 优先，默认 `%LOCALAPPDATA%\RusTermDev`。
pub fn resolve_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUS_TERM_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(local).join("RusTermDev");
    }
    std::env::temp_dir().join("RusTermDev")
}

fn configure_isolated_storage() {
    let dir = resolve_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if std::env::var_os("RUS_TERM_KNOWN_HOSTS").is_none() {
        // SAFETY: 在启动主循环与后台线程之前调用，进程环境变量尚未被其他线程并发读取。
        unsafe { std::env::set_var("RUS_TERM_KNOWN_HOSTS", dir.join("known_hosts")) };
    }
}

/// 启动 RusTerm 原生 GPUI 桌面窗口。
pub fn run() -> anyhow::Result<()> {
    configure_isolated_storage();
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
            let options = WindowOptions {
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
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| TerminalAppView::new(core_for_view.clone(), window, cx))
            });
            cx.spawn(async move |app: &mut gpui_kit::AsyncApp| {
                let Ok((window_handle, view)) = opened.await else {
                    return;
                };
                app.update(|cx| wire_core_events(event_rx, view, window_handle, cx));
            })
            .detach();
        });
    Ok(())
}

fn wire_core_events(
    event_rx: tokio::sync::mpsc::UnboundedReceiver<rus_term_core::CoreEvent>,
    view: Entity<TerminalAppView>,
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
