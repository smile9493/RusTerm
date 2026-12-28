//! 标签条：渲染标签列表、活动指示条、分组标记、关闭按钮、双击重命名与拖拽排序。

use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::{
    AppContext as _, Context, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Render, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use rus_term_view_logic::model::{TabTitleMode, resolve_tab_title};

#[derive(Clone, Debug)]
pub struct TabEntry {
    pub id: String,
    pub profile_name: String,
    pub custom_title: Option<String>,
    pub group_tag: Option<String>,
    pub osc_title: Option<String>,
    pub connected: bool,
    pub connecting: bool,
}

#[derive(Clone, Debug)]
pub struct TabDrag {
    pub tab_id: String,
}

pub struct DragGhost {
    title: String,
    bg: Hsla,
    fg: Hsla,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(self.bg)
            .text_color(self.fg)
            .text_sm()
            .child(self.title.clone())
    }
}

type TabAction = std::sync::Arc<dyn Fn(String, &mut Window, &mut gpui_kit::App)>;
type ReorderAction = std::sync::Arc<dyn Fn(String, String, &mut Window, &mut gpui_kit::App)>;

pub struct TabRenderActions {
    pub select: TabAction,
    pub close: TabAction,
    pub rename: TabAction,
    pub group_click: TabAction,
    pub move_group: TabAction,
    pub reorder: ReorderAction,
}

pub fn render_tab_bar(
    tabs: &[TabEntry],
    active_tab_id: Option<&str>,
    title_mode: TabTitleMode,
    show_group_tag: bool,
    pal: &rus_term_view_logic::Palette,
    actions: TabRenderActions,
) -> gpui_kit::AnyElement {
    let mut row = div().flex().items_center().h_full();
    for tab in tabs {
        let title = resolve_tab_title(
            tab.custom_title.as_deref(),
            tab.osc_title.as_deref(),
            &tab.profile_name,
            title_mode,
        );
        row = row.child(render_tab_item(
            tab,
            &title,
            active_tab_id == Some(tab.id.as_str()),
            show_group_tag,
            pal,
            &actions,
        ));
    }
    row.into_any_element()
}

fn status_color(tab: &TabEntry, pal: &rus_term_view_logic::Palette) -> Hsla {
    use crate::theme::color;
    if tab.connecting {
        color(if pal.accent == "#4cc2ff" {
            "#46cff4"
        } else {
            "#0a8bbd"
        })
    } else if tab.connected {
        color(&pal.success)
    } else {
        color(&pal.ink3)
    }
}

fn render_tab_item(
    tab: &TabEntry,
    title: &str,
    active: bool,
    show_group_tag: bool,
    pal: &rus_term_view_logic::Palette,
    actions: &TabRenderActions,
) -> gpui_kit::AnyElement {
    use crate::theme::color;
    let tab_id = tab.id.clone();
    let tab_id_close = tab.id.clone();
    let tab_id_rename = tab.id.clone();
    let tab_id_group = tab.id.clone();
    let tab_id_group_click = tab.id.clone();
    let tab_id_drag = tab.id.clone();
    let tab_id_drop = tab.id.clone();
    let sel_cb = actions.select.clone();
    let close_cb = actions.close.clone();
    let rename_cb = actions.rename.clone();
    let group_cb = actions.move_group.clone();
    let group_click_cb = actions.group_click.clone();
    let reorder_cb = actions.reorder.clone();
    let accent = color(&pal.accent);
    let bg = if active {
        color(&pal.layer)
    } else {
        color(&pal.layer_strong)
    };
    let fg = if active {
        color(&pal.ink)
    } else {
        color(&pal.ink2)
    };
    let group_label = if show_group_tag {
        tab.group_tag.clone().filter(|g| !g.trim().is_empty())
    } else {
        None
    };

    let item = div()
        .id(gpui_kit::SharedString::from(format!(
            "tab-item-{tab_id_drag}"
        )))
        .relative()
        .h_full()
        .max_w(px(240.))
        .min_w(px(110.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap_2()
        .border_r_1()
        .border_color(color(&pal.stroke))
        .bg(bg)
        .text_color(fg)
        .text_sm()
        .cursor_pointer()
        .children(group_label.map(|tag| {
            div()
                .id(gpui_kit::SharedString::from(format!(
                    "tab-group-badge-{tab_id_group}"
                )))
                .px(px(4.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(color(&pal.hover))
                .text_color(color(&pal.ink3))
                .text_xs()
                .child(tag.chars().take(4).collect::<String>())
                .on_click(move |_, window, cx| {
                    group_click_cb(tab_id_group_click.clone(), window, cx);
                    cx.stop_propagation();
                })
        }))
        .child(
            div()
                .w(px(6.))
                .h(px(6.))
                .rounded(px(3.))
                .bg(status_color(tab, pal)),
        )
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(title.to_string()),
        )
        .child(
            div()
                .id(gpui_kit::SharedString::from(format!(
                    "tab-close-{tab_id_close}"
                )))
                .w(px(18.))
                .h(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_color(color(&pal.ink3))
                .hover(|s| s.bg(color(&pal.hover)).text_color(color(&pal.ink)))
                .child("×")
                .on_mouse_down(MouseButton::Left, move |_, _, cx| cx.stop_propagation())
                .on_click({
                    let c_btn = close_cb.clone();
                    move |_, window, cx| {
                        c_btn(tab_id_close.clone(), window, cx);
                        cx.stop_propagation();
                    }
                }),
        )
        .on_click({
            let tid_sel = tab_id.clone();
            move |_, window, cx| {
                sel_cb(tid_sel.clone(), window, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
        })
        .on_double_click({
            let r_cb = rename_cb.clone();
            move |_, window, cx| {
                r_cb(tab_id_rename.clone(), window, cx);
                cx.stop_propagation();
            }
        })
        .on_drag(
            TabDrag {
                tab_id: tab_id_drag,
            },
            {
                let title = title.to_string();
                let bg = color(&pal.dialog);
                let fg = color(&pal.ink);
                move |_drag, _, _, cx| {
                    cx.new(|_| DragGhost {
                        title: title.clone(),
                        bg,
                        fg,
                    })
                }
            },
        )
        .on_drop::<TabDrag>({
            let reorder_cb = reorder_cb.clone();
            move |drag: &TabDrag, window, cx| {
                let dragged_id = drag.tab_id.clone();
                if dragged_id != tab_id_drop {
                    reorder_cb(dragged_id, tab_id_drop.clone(), window, cx);
                }
            }
        });
    let rename_cb_menu = rename_cb.clone();
    let group_cb_menu = group_cb.clone();
    let close_cb_menu = close_cb.clone();
    let tab_id_menu_ren = tab_id.clone();
    let tab_id_menu_close = tab_id.clone();
    let item = item.context_menu(move |menu: PopupMenu, _window, _cx| {
        let r_cb = rename_cb_menu.clone();
        let id1 = tab_id_menu_ren.clone();
        let g_cb = group_cb_menu.clone();
        let id2 = tab_id_group.clone();
        let c_cb = close_cb_menu.clone();
        let id3 = tab_id_menu_close.clone();
        menu.item(PopupMenuItem::new("重命名").on_click(move |_, window, cx| {
            r_cb(id1.clone(), window, cx);
        }))
        .item(
            PopupMenuItem::new("设置/清除分组标记").on_click(move |_, window, cx| {
                g_cb(id2.clone(), window, cx);
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new("关闭标签").on_click(move |_, window, cx| {
                c_cb(id3.clone(), window, cx);
            }),
        )
    });

    let mut wrap = div().relative().h_full().child(item);
    if active {
        wrap = wrap.child(
            div()
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .h(px(2.))
                .bg(accent),
        );
    }
    wrap.into_any_element()
}
