use gpui_kit::component::{TitleBar, button::Button};
use gpui_kit::{
    Context, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px,
};

use crate::theme::{AppTheme, color};

pub struct WelcomeView {
    dark: bool,
    theme: AppTheme,
}

impl WelcomeView {
    pub fn new() -> Self {
        Self {
            dark: false,
            theme: AppTheme::load(),
        }
    }

    fn toggle_theme(&mut self) {
        self.dark = !self.dark;
    }
}

impl Render for WelcomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.theme.palette(self.dark).clone();
        let sans = self.theme.sans_font.clone();
        let mono = self.theme.mono_font.clone();
        let bg = color(&pal.window_bg);
        let layer = color(&pal.layer_strong);
        let border = color(&pal.stroke_strong);
        let ink = color(&pal.ink);
        let ink2 = color(&pal.ink2);
        let accent = color(&pal.accent);

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(ink)
            .font_family(sans.clone())
            .child(
                TitleBar::new()
                    .h(px(48.))
                    .bg(layer)
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_sm()
                                    .child("RusTerm"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ink2)
                                    .child("原生桌面端 · M0 骨架预览"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_col()
                    .gap_5()
                    .p(px(32.))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::MEDIUM)
                            .child("欢迎使用 RusTerm 原生终端"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(ink2)
                            .child("纯 Rust + GPUI + Direct3D 11 渲染，进程内 russh 正在接入。"),
                    )
                    .child(
                        div()
                            .w(px(520.))
                            .p(px(20.))
                            .rounded(px(8.))
                            .bg(layer)
                            .border_1()
                            .border_color(border)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ink2)
                                    .child("连接命令预览（Cascadia Mono）"),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_family(mono)
                                    .text_color(accent)
                                    .child(SharedString::from("ssh user@host -p 22")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(
                                Button::new("toggle-theme")
                                    .label(if self.dark {
                                        "切换到浅色主题"
                                    } else {
                                        "切换到深色主题"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_theme();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .px(px(10.))
                                    .py(px(5.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(border)
                                    .text_xs()
                                    .text_color(ink2)
                                    .child(if self.dark {
                                        "当前：深色"
                                    } else {
                                        "当前：浅色"
                                    }),
                            ),
                    ),
            )
            .child(self.status_bar(pal))
    }
}

impl WelcomeView {
    fn status_bar(&self, pal: rus_term_view_logic::Palette) -> impl IntoElement {
        let size = rus_term_terminal::TermSize::new(80, 24);
        let _vault = rus_term_vault::Vault;
        let _core = rus_term_core::CoreHandle::new();
        div()
            .h(px(28.))
            .px(px(16.))
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(color(&pal.stroke))
            .bg(color(&pal.layer))
            .text_xs()
            .text_color(color(&pal.ink3))
            .child("M0 · 核心 / 凭据 / 终端骨架已链接")
            .child(format!(
                "目标网格 {}×{} · Windows x64 D3D11",
                size.cols, size.rows
            ))
    }
}
