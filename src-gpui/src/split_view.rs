//! 二叉树分屏渲染：每个叶子挂载独立 `TerminalView`、可拖拽分隔线与窗格标题栏操作。

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::{
    App, InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px, relative,
};
use rus_term_view_logic::split_layout::{LayoutNode, SplitDir, clamp_ratio};

use crate::split_resize_overlay::{
    BoundsCell, DividerDragSession, DragSlot, RatioChangeCallback, SplitDragProbe,
    branch_size_for_path, render_root_bounds_tracker,
};
use crate::terminal_view::TerminalView;
use crate::theme::{AppTheme, color};

type PaneFocusCallback = Arc<dyn Fn(String, &mut Window, &mut App)>;
type ClosePaneCallback = Arc<dyn Fn(String, &mut Window, &mut App)>;
type ToggleMaximizeCallback = Arc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct SplitCallbacks {
    pub on_divider_change: RatioChangeCallback,
    pub on_pane_focus: PaneFocusCallback,
    pub on_close_pane: ClosePaneCallback,
    pub on_toggle_maximize: ToggleMaximizeCallback,
}

pub struct SplitRenderContext<'a> {
    pub layout: &'a LayoutNode,
    pub terminals: &'a HashMap<String, EntityMap<TerminalView>>,
    pub pane_labels: &'a HashMap<String, String>,
    pub pane_status: &'a HashMap<String, String>,
    pub active_pane_id: Option<&'a str>,
    pub maximized_pane: Option<&'a str>,
    pub theme: &'a AppTheme,
    pub dark: bool,
    pub bounds_cell: BoundsCell,
    pub drag_slot: DragSlot,
    pub callbacks: &'a SplitCallbacks,
}

type EntityMap<T> = gpui_kit::Entity<T>;

pub fn render_split_tree(ctx: &SplitRenderContext<'_>) -> gpui_kit::AnyElement {
    let body = if let Some(max_id) = ctx.maximized_pane {
        render_maximized_leaf(ctx, max_id)
    } else {
        render_node(ctx, ctx.layout, &[])
    };
    div()
        .size_full()
        .relative()
        .child(render_root_bounds_tracker(ctx.bounds_cell.clone()))
        .child(body)
        .child(SplitDragProbe {
            drag_slot: ctx.drag_slot.clone(),
            on_ratio_change: ctx.callbacks.on_divider_change.clone(),
        })
        .into_any_element()
}

fn render_maximized_leaf(ctx: &SplitRenderContext<'_>, pane_id: &str) -> gpui_kit::AnyElement {
    if let Some(term) = ctx.terminals.get(pane_id) {
        render_pane_chrome(ctx, pane_id, term.clone(), true)
    } else {
        div().size_full().into_any_element()
    }
}

fn render_node(
    ctx: &SplitRenderContext<'_>,
    node: &LayoutNode,
    path: &[usize],
) -> gpui_kit::AnyElement {
    match node {
        LayoutNode::Leaf { session_id } => {
            if let Some(term) = ctx.terminals.get(session_id) {
                render_pane_chrome(ctx, session_id, term.clone(), false)
            } else {
                div().size_full().into_any_element()
            }
        }
        LayoutNode::Split {
            dir,
            ratio,
            children,
        } => render_split_branch(ctx, *dir, *ratio, children, path),
    }
}

fn render_split_branch(
    ctx: &SplitRenderContext<'_>,
    dir: SplitDir,
    ratio: f32,
    children: &(LayoutNode, LayoutNode),
    path: &[usize],
) -> gpui_kit::AnyElement {
    let r = clamp_ratio(ratio);
    let mut left_path = path.to_vec();
    left_path.push(0);
    let mut right_path = path.to_vec();
    right_path.push(1);

    let first = div()
        .min_w(px(0.))
        .min_h(px(0.))
        .flex()
        .flex_col()
        .flex_basis(relative(r))
        .flex_grow(0.)
        .flex_shrink(0.)
        .child(render_node(ctx, &children.0, &left_path));
    let second = div()
        .min_w(px(0.))
        .min_h(px(0.))
        .flex()
        .flex_col()
        .flex_1()
        .child(render_node(ctx, &children.1, &right_path));

    let mut row = div().size_full().flex();
    if matches!(dir, SplitDir::Col) {
        row = row.flex_col();
    }
    row.child(first)
        .child(render_divider(ctx, dir, path, ratio))
        .child(second)
        .into_any_element()
}

fn render_divider(
    ctx: &SplitRenderContext<'_>,
    dir: SplitDir,
    path: &[usize],
    ratio: f32,
) -> gpui_kit::AnyElement {
    let pal = ctx.theme.palette(ctx.dark);
    let path_for_down = path.to_vec();
    let path_for_dbl = path.to_vec();
    let slot = ctx.drag_slot.clone();
    let slot_dbl = ctx.drag_slot.clone();
    let bounds_cell = ctx.bounds_cell.clone();
    let root_layout = ctx.layout.clone();
    let cb_change = ctx.callbacks.on_divider_change.clone();
    let cb_dbl = ctx.callbacks.on_divider_change.clone();

    let mut handle = div()
        .id(gpui_kit::SharedString::from(format!(
            "split-divider-{}",
            crate::split_resize_overlay::encode_path(path)
        )))
        .flex_shrink_0()
        .role(gpui_kit::accesskit::Role::Splitter)
        .aria_label("分隔线")
        .bg(color(&pal.stroke))
        .hover(|s| s.bg(color(&pal.accent)));

    if matches!(dir, SplitDir::Col) {
        handle = handle.w_full().h(px(5.)).cursor_row_resize();
    } else {
        handle = handle.w(px(5.)).h_full().cursor_col_resize();
    }

    handle
        .on_mouse_down(
            MouseButton::Left,
            move |ev: &gpui_kit::MouseDownEvent, _, cx| {
                let b = *bounds_cell.borrow();
                if ev.click_count >= 2 {
                    *slot.borrow_mut() = None;
                    cb_change(path_for_down.clone(), 0.5, cx);
                    return;
                }
                if let Some((pw, ph)) = branch_size_for_path(
                    &root_layout,
                    &path_for_down,
                    b.size.width.as_f32(),
                    b.size.height.as_f32(),
                ) {
                    *slot.borrow_mut() = Some(DividerDragSession {
                        path: path_for_down.clone(),
                        dir,
                        start_x: ev.position.x.as_f32(),
                        start_y: ev.position.y.as_f32(),
                        initial_ratio: ratio,
                        parent_w: pw,
                        parent_h: ph,
                    });
                    cx.stop_propagation();
                }
            },
        )
        .on_double_click(move |_, _, cx| {
            *slot_dbl.borrow_mut() = None;
            cb_dbl(path_for_dbl.clone(), 0.5, cx);
            cx.stop_propagation();
        })
        .into_any_element()
}

fn render_pane_chrome(
    ctx: &SplitRenderContext<'_>,
    pane_id: &str,
    terminal: EntityMap<TerminalView>,
    is_maximized: bool,
) -> gpui_kit::AnyElement {
    let pal = ctx.theme.palette(ctx.dark);
    let active = ctx.active_pane_id == Some(pane_id);
    let label = ctx.pane_labels.get(pane_id).cloned().unwrap_or_default();
    let status = ctx.pane_status.get(pane_id).cloned().unwrap_or_default();
    let pid = pane_id.to_string();
    let close_pid = pane_id.to_string();
    let focus_cb = ctx.callbacks.on_pane_focus.clone();
    let max_title_cb = ctx.callbacks.on_toggle_maximize.clone();
    let close_cb = ctx.callbacks.on_close_pane.clone();
    let max_cb = ctx.callbacks.on_toggle_maximize.clone();

    let header = div()
        .id(gpui_kit::SharedString::from(format!(
            "pane-header-{pane_id}"
        )))
        .h(px(26.))
        .px(px(8.))
        .flex()
        .items_center()
        .justify_between()
        .bg(color(&pal.layer_strong))
        .border_b_1()
        .border_color(color(if active { &pal.accent } else { &pal.stroke }))
        .text_xs()
        .text_color(color(&pal.ink2))
        .child(div().overflow_hidden().whitespace_nowrap().child(label))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_color(color(&pal.ink3)).child(status))
                .child(
                    div()
                        .id(gpui_kit::SharedString::from(format!(
                            "pane-maximize-{pane_id}"
                        )))
                        .px(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.text_color(color(&pal.accent)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            max_cb(window, cx);
                            cx.stop_propagation();
                        })
                        .child(if is_maximized { "还原" } else { "最大" }),
                )
                .child(
                    div()
                        .id(gpui_kit::SharedString::from(format!(
                            "pane-close-{close_pid}"
                        )))
                        .px(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.text_color(color(&pal.danger)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            close_cb(close_pid.clone(), window, cx);
                            cx.stop_propagation();
                        })
                        .child("×"),
                ),
        )
        .on_click({
            let focus_cb = focus_cb.clone();
            move |_, window, cx| {
                focus_cb(pid.clone(), window, cx);
            }
        })
        .on_double_click(move |_, window, cx| {
            max_title_cb(window, cx);
            cx.stop_propagation();
        });

    div()
        .size_full()
        .flex()
        .flex_col()
        .border_1()
        .border_color(color(if active { &pal.accent } else { &pal.stroke }))
        .child(header)
        .child(div().flex_1().min_h(px(0.)).child(terminal))
        .into_any_element()
}
