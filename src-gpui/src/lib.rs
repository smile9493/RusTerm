mod app;
mod theme;

use app::WelcomeView;
use gpui_kit::component::TitleBar;
use gpui_kit::{
    App, AppContext, TaskExt, WindowBackgroundAppearance, WindowBounds, WindowOptions, px, size,
};

/// 启动 RusTerm 原生 GPUI 桌面窗口。
pub fn run() -> anyhow::Result<()> {
    // STYLE.md 要求窗口底用实色（不模拟 Mica）；Argus 定制渲染层默认走 DirectComposition，
    // 在未接 Mica 背景时会黑屏，故在平台初始化前请求 Opaque HWND swap chain。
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
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| WelcomeView::new()))
                .detach_and_log_err(cx);
        });
    Ok(())
}
