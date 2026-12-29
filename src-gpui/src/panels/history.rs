//! 右侧「历史」面板与 Ctrl+Alt+H 跨连接历史搜索浮层。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext as _, Entity, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window, div, px,
};
use rus_term_view_logic::history::{HistoryEntry, list_history_for_conn, search_history_all};

use crate::shell::ShellView;
use crate::theme::{AppTheme, color};

pub struct HistoryPanelState {
    pub filter: Entity<InputState>,
}

impl HistoryPanelState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            filter: cx.new(|cx| InputState::new(window, cx).placeholder("搜索当前连接的指令…")),
        }
    }
}

pub struct CrossHistorySearchState {
    pub input: Entity<InputState>,
}

impl CrossHistorySearchState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            input: cx
                .new(|cx| InputState::new(window, cx).placeholder("跨连接搜索命令、主机、名称…")),
        }
    }
}

fn format_hhmmss(ts: i64) -> String {
    let secs = (ts.div_euclid(1000)) % 86400;
    let h = (secs / 3600 + 8) % 24;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub struct HistoryPanelView<'a> {
    pub state: &'a HistoryPanelState,
    pub conn_key: &'a str,
    pub root_dir: &'a std::path::Path,
    pub theme: &'a AppTheme,
    pub dark: bool,
    pub locked: bool,
}

pub fn render_history_panel(
    view: &HistoryPanelView<'_>,
    weak: &WeakEntity<ShellView>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let HistoryPanelView {
        state,
        conn_key,
        root_dir,
        theme,
        dark,
        locked,
    } = *view;
    let pal = theme.palette(dark);
    let query = state.filter.read(cx).value().to_string();
    let rows = list_history_for_conn(root_dir, conn_key, None, &query, 300, locked);

    let weak_close = weak.clone();
    let weak_search = weak.clone();
    let mut root = div()
        .w(px(340.))
        .h_full()
        .flex()
        .flex_col()
        .bg(color(&pal.layer))
        .border_l_1()
        .border_color(color(&pal.stroke))
        .p(px(10.))
        .gap_2();

    root = root
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .child("命令历史"),
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            Button::new("history-cross-search")
                                .label("跨机搜索")
                                .compact()
                                .outline()
                                .on_click(move |_, window, cx| {
                                    let _ = weak_search.update(cx, |this, cx| {
                                        this.open_cross_history_search(window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("history-close")
                                .label("×")
                                .compact()
                                .ghost()
                                .on_click(move |_, _, cx| {
                                    let _ = weak_close.update(cx, |this, cx| {
                                        this.close_right_panel(cx);
                                    });
                                }),
                        ),
                ),
        )
        .child(Input::new(&state.filter));

    let mut list = div()
        .id("history-scroll-list")
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll();
    if rows.is_empty() {
        list = list.child(
            div()
                .text_xs()
                .text_color(color(&pal.ink3))
                .child("该连接还没有指令记录。在终端里执行命令后会自动出现在这里。"),
        );
    }
    for (i, r) in rows.iter().enumerate() {
        list = list.child(render_history_row(r, i, pal, weak));
    }
    root.child(list).into_any_element()
}

fn render_history_row(
    r: &HistoryEntry,
    idx: usize,
    pal: &rus_term_view_logic::Palette,
    weak: &WeakEntity<ShellView>,
) -> gpui_kit::AnyElement {
    let cmd_copy = r.command.clone();
    let cmd_ins = r.command.clone();
    let w_ins = weak.clone();
    let mut meta = div()
        .flex()
        .gap_2()
        .text_xs()
        .text_color(color(&pal.ink3))
        .child(format_hhmmss(r.ts));
    if r.source.as_deref() == Some("startup") {
        meta = meta.child("启动");
    }
    div()
        .p(px(6.))
        .rounded(px(5.))
        .bg(color(&pal.layer_strong))
        .flex()
        .flex_col()
        .gap_1()
        .child(meta)
        .child(
            div()
                .text_xs()
                .text_color(color(&pal.ink))
                .child(r.command.clone()),
        )
        .child(
            div()
                .flex()
                .gap_1()
                .child(
                    Button::new(SharedString::from(format!("hist-copy-{idx}")))
                        .label("复制")
                        .compact()
                        .ghost()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                cmd_copy.clone(),
                            ));
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("hist-ins-{idx}")))
                        .label("插入")
                        .compact()
                        .outline()
                        .on_click(move |_, _, cx| {
                            let cmd = cmd_ins.clone();
                            let _ = w_ins.update(cx, |this, cx| {
                                this.insert_text_into_active_pane(&cmd, cx);
                            });
                        }),
                ),
        )
        .into_any_element()
}

pub fn render_cross_history_overlay(
    state: &CrossHistorySearchState,
    root_dir: &std::path::Path,
    theme: &AppTheme,
    dark: bool,
    locked: bool,
    weak: &WeakEntity<ShellView>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let pal = theme.palette(dark);
    let q = state.input.read(cx).value().to_string();
    let rows = search_history_all(root_dir, &q, 100, locked);
    let weak_close = weak.clone();

    let mut body = div()
        .w(px(640.))
        .max_h(px(600.))
        .bg(color(&pal.window_bg))
        .border_1()
        .border_color(color(&pal.stroke_strong))
        .rounded(px(10.))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap_2()
        .occlude()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .child("跨连接搜索命令历史"),
                )
                .child(
                    Button::new("close-cross-history")
                        .label("关闭 (Esc)")
                        .compact()
                        .outline()
                        .on_click(move |_, _, cx| {
                            let _ = weak_close.update(cx, |this, cx| {
                                this.close_cross_history_search(cx);
                            });
                        }),
                ),
        )
        .child(Input::new(&state.input));

    let mut list = div()
        .id("cross-history-scroll-list")
        .max_h(px(480.))
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll();
    for (i, r) in rows.iter().enumerate() {
        let cmd = r.command.clone();
        let w = weak.clone();
        let label = format!(
            "{}{}  ·  {}",
            if r.source.as_deref() == Some("startup") {
                "[启动] "
            } else {
                ""
            },
            r.name
                .clone()
                .or_else(|| r.host.clone())
                .unwrap_or_else(|| { r.conn_key.clone().unwrap_or_else(|| "未知连接".into()) }),
            format_hhmmss(r.ts)
        );
        list = list.child(
            div()
                .p(px(6.))
                .rounded(px(5.))
                .bg(color(&pal.layer_strong))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(color(&pal.ink3)).child(label))
                .child(div().text_xs().child(r.command.clone()))
                .child(
                    div().flex().justify_end().child(
                        Button::new(SharedString::from(format!("cross-ins-{i}")))
                            .label("插入当前终端")
                            .compact()
                            .outline()
                            .on_click(move |_, _, cx| {
                                let text = cmd.clone();
                                let _ = w.update(cx, |this, cx| {
                                    this.insert_text_into_active_pane(&text, cx);
                                    this.close_cross_history_search(cx);
                                });
                            }),
                    ),
                ),
        );
    }
    body = body.child(list);

    div()
        .size_full()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .bg(gpui_kit::rgba(0x00000088))
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .child(body)
        .into_any_element()
}
