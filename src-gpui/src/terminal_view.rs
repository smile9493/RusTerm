//! 单连接终端窗格视图：绑定 `TerminalElement` 自绘网格、键盘焦点、鼠标选区与滚轮。

use gpui_kit::{
    App, Bounds, ClipboardItem, Context, FocusHandle, InteractiveElement, IntoElement,
    MouseButton as GpuiMouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    Pixels, Point, Render, ScrollEvent, Size, Styled, Window, div, px, size,
};
use rus_term_core::{CoreCommand, CoreHandle};
use rus_term_terminal::input::Modifiers as TermModifiers;
use rus_term_terminal::mouse::mouse_reporting_enabled;
use rus_term_terminal::{MouseButton, TermHandle, TermSize, TerminalPalette};

use crate::terminal_element::{
    GRID_PADDING_X, GRID_PADDING_Y, TerminalElement, TerminalStyle, WindowTextSystemHandle,
};
use crate::theme::{AppTheme, color};

/// 单个终端面板实体（实现 `EntityInputHandler` 由 `terminal_ime.rs` 提供）。
type ActivatePaneCallback = std::rc::Rc<dyn Fn(&mut Window, &mut gpui_kit::App)>;

pub struct TerminalView {
    pub focus_handle: FocusHandle,
    pub term: TermHandle,
    pub session_id: Option<String>,
    pub pending_session_id: Option<String>,
    pub cell_size: Size<Pixels>,
    pub ime_marked: Option<String>,
    pub grid_size: TermSize,
    pub grid_bounds: Bounds<Pixels>,
    pub core: CoreHandle,
    pub dark: bool,
    pub on_activated: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    pub on_activate_pane: Option<ActivatePaneCallback>,
    dragging_selection: bool,
}

impl TerminalView {
    pub fn new_with_core(core: CoreHandle, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            term: TermHandle::new(TermSize::new(80, 24)),
            session_id: None,
            pending_session_id: None,
            cell_size: size(px(8.4), px(18.9)),
            ime_marked: None,
            grid_size: TermSize::new(80, 24),
            grid_bounds: Bounds::new(Point::default(), size(px(800.), px(500.))),
            core,
            dark: false,
            on_activated: None,
            on_activate_pane: None,
            dragging_selection: false,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    pub fn on_pty_opened(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.pending_session_id = None;
        self.session_id = Some(session_id.clone());
        self.ime_marked = None;
        let _ = self.core.pty_resize(
            &session_id,
            u32::from(self.grid_size.cols),
            u32::from(self.grid_size.rows),
        );
        cx.notify();
    }

    pub fn title(&self) -> &str {
        self.term.title()
    }

    pub fn clear_session(&mut self) {
        self.session_id = None;
        self.pending_session_id = None;
        self.ime_marked = None;
    }

    pub fn send_pty_bytes(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(sid) = self.session_id.as_deref() {
            let _ = self.core.pty_write(sid, bytes);
        }
        self.term.scroll_to_bottom();
    }

    pub fn feed_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let outcome = self.term.feed(bytes);
        if !outcome.pty_write.is_empty() {
            let _ = self.core.try_send(CoreCommand::PtyWrite {
                session_id: self.session_id.clone().unwrap_or_default(),
                data: outcome.pty_write,
            });
        }
        if let Some(copy) = outcome.clipboard_copy {
            cx.write_to_clipboard(ClipboardItem::new_string(copy));
        }
        self.term.scroll_to_bottom();
        cx.notify();
    }

    pub fn copy_selection_to_clipboard(&mut self, cx: &mut App) {
        if let Some(text) = self.term.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            let bytes = self.term.paste_bytes(&text);
            self.send_pty_bytes(bytes);
            self.ime_marked = None;
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    pub fn apply_grid_metrics(
        &mut self,
        bounds: Bounds<Pixels>,
        ts: &WindowTextSystemHandle<'_>,
        cx: &mut Context<Self>,
    ) {
        self.grid_bounds = bounds;
        let (cell_w, cell_h) = ts.metrics();
        self.cell_size = size(cell_w, cell_h);
        let avail_w = (bounds.size.width - px(GRID_PADDING_X * 2.0 + 10.0)).as_f32();
        let avail_h = (bounds.size.height - px(GRID_PADDING_Y * 2.0)).as_f32();
        let cols = (avail_w / cell_w.as_f32()).floor().clamp(10.0, 500.0) as u16;
        let rows = (avail_h / cell_h.as_f32()).floor().clamp(2.0, 200.0) as u16;
        let new_size = TermSize::new(cols, rows);
        if new_size != self.grid_size {
            self.grid_size = new_size;
            self.term.resize(new_size);
            if let Some(sid) = self.session_id.as_deref() {
                let _ = self.core.pty_resize(sid, u32::from(cols), u32::from(rows));
            }
            cx.notify();
        }
    }

    fn point_to_cell(&self, pos: Point<Pixels>) -> (usize, usize) {
        let cols = usize::from(self.grid_size.cols).max(1);
        let rows = usize::from(self.grid_size.rows).max(1);
        let dx = (pos.x - self.grid_bounds.origin.x - px(GRID_PADDING_X)).as_f32();
        let dy = (pos.y - self.grid_bounds.origin.y - px(GRID_PADDING_Y)).as_f32();
        let col = (dx / self.cell_size.width.as_f32()).floor().max(0.0) as usize;
        let row = (dy / self.cell_size.height.as_f32()).floor().max(0.0) as usize;
        (col.min(cols - 1), row.min(rows - 1))
    }

    fn mods_from(event_mods: gpui_kit::Modifiers) -> TermModifiers {
        TermModifiers {
            ctrl: event_mods.control,
            shift: event_mods.shift,
            alt: event_mods.alt,
        }
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_activated {
            cb();
        }
        if let Some(cb) = &self.on_activate_pane {
            cb(window, cx);
        }
        self.focus_handle.focus(window, cx);
        self.clear_ime_marked();
        if ev.button != GpuiMouseButton::Left {
            return;
        }
        let (col, row) = self.point_to_cell(ev.position);
        if mouse_reporting_enabled(self.term.mode()) && !ev.modifiers.shift {
            if let Some(bytes) = self.term.mouse_press_bytes(
                MouseButton::Left,
                col,
                row,
                true,
                Self::mods_from(ev.modifiers),
            ) {
                self.send_pty_bytes(bytes);
            }
            cx.notify();
            return;
        }
        self.dragging_selection = true;
        self.term.start_selection(col, row);
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging_selection {
            return;
        }
        let (col, row) = self.point_to_cell(ev.position);
        self.term.update_selection(col, row);
        cx.notify();
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if ev.button != GpuiMouseButton::Left {
            return;
        }
        self.dragging_selection = false;
        let (col, row) = self.point_to_cell(ev.position);
        if mouse_reporting_enabled(self.term.mode())
            && let Some(bytes) = self.term.mouse_press_bytes(
                MouseButton::Left,
                col,
                row,
                false,
                Self::mods_from(ev.modifiers),
            )
        {
            self.send_pty_bytes(bytes);
        }
        cx.notify();
    }

    fn on_scroll_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta_px = ev.delta.pixel_delta(self.cell_size.height).y.as_f32();
        let up = delta_px > 0.0;
        if mouse_reporting_enabled(self.term.mode()) && !ev.modifiers.shift {
            let btn = if up {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            if let Some(bytes) = self
                .term
                .mouse_press_bytes(btn, 0, 0, true, Default::default())
            {
                self.send_pty_bytes(bytes);
            }
        } else if let Some(bytes) = self.term.wheel_bytes(
            if up {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            },
            ev.modifiers.shift,
        ) {
            self.send_pty_bytes(bytes);
        }
        cx.notify();
    }

    fn sync_theme_palette(&mut self, pal: &rus_term_view_logic::Palette) {
        let palette = TerminalPalette {
            background: crate::theme::rgb_u32(&pal.window_bg),
            foreground: crate::theme::rgb_u32(&pal.ink),
            cursor: crate::theme::rgb_u32(&pal.accent),
            ..Default::default()
        };
        self.term.set_palette(palette);
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = AppTheme::load();
        let pal = theme.palette(self.dark).clone();
        self.sync_theme_palette(&pal);
        let view = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let snapshot = self.term.snapshot();
        let marked = self.ime_marked.clone();
        let ts = TerminalStyle {
            mono_font: theme.mono_font.clone(),
            font_size: px(14.0),
            line_height_ratio: 1.35,
            cursor: color(&pal.accent),
            scrollbar_thumb: if self.dark {
                color("#ffffff33")
            } else {
                color("#00000038")
            },
            preedit_bg: color(&pal.ink),
            preedit_fg: color(if self.dark { "#202020" } else { "#f3f3f3" }),
            stroke: color(&pal.stroke_strong),
        };
        div()
            .flex_1()
            .min_h(px(0.))
            .size_full()
            .track_focus(&self.focus_handle)
            .key_context("terminal")
            .child(
                TerminalElement::new(snapshot, marked, ts, view.clone(), focus_handle, {
                    let weak = view.downgrade();
                    move |bounds, ts, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.apply_grid_metrics(bounds, ts, cx);
                        });
                    }
                })
                .size_full(),
            )
            .on_key_down({
                let weak = view.downgrade();
                move |ev, window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_terminal_key_down(ev, window, cx));
                }
            })
            .on_mouse_down(GpuiMouseButton::Left, {
                let weak = view.downgrade();
                move |ev, window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_mouse_down(ev, window, cx));
                }
            })
            .on_mouse_move({
                let weak = view.downgrade();
                move |ev, _window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_mouse_move(ev, cx));
                }
            })
            .on_mouse_up(GpuiMouseButton::Left, {
                let weak = view.downgrade();
                move |ev, _window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_mouse_up(ev, cx));
                }
            })
            .on_mouse_up_out(GpuiMouseButton::Left, {
                let weak = view.downgrade();
                move |ev, _window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_mouse_up(ev, cx));
                }
            })
            .on_scroll({
                let weak = view.downgrade();
                move |ev, _window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_scroll_wheel(ev, cx));
                }
            })
    }
}
