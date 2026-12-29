//! `EntityInputHandler`（Windows IME 上屏与组合串）及终端键盘编码分流。

use std::ops::Range;

use gpui_kit::{
    Bounds, ClipboardItem, Context, EntityInputHandler, KeyDownEvent, Pixels, UTF16Selection,
    Window, point, px, size,
};
use rus_term_terminal::{Modifiers, TermKey};

use crate::terminal_element::{GRID_PADDING_X, GRID_PADDING_Y, GridGeometry};
use crate::terminal_view::TerminalView;

impl TerminalView {
    /// 计算光标在窗口内的单元格矩形（供 IME 候选窗与组合串浮层定位）。
    pub(crate) fn cursor_cell_bounds(&self, element_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        let cell_w = self.cell_size.width;
        let cell_h = self.cell_size.height;
        let geo = GridGeometry {
            cell_w,
            cell_h,
            origin_x: element_bounds.origin.x + px(GRID_PADDING_X),
            origin_y: element_bounds.origin.y + px(GRID_PADDING_Y),
        };
        let (row, col) = self
            .term
            .snapshot()
            .cursor
            .unwrap_or((usize::from(self.term.size().rows.saturating_sub(1)), 0));
        let x = geo.origin_x + geo.cell_w * col as f32;
        let y = geo.origin_y + geo.cell_h * row as f32;
        Bounds::new(point(x, y), size(geo.cell_w, geo.cell_h))
    }

    pub(crate) fn clear_ime_marked(&mut self) {
        self.ime_marked = None;
    }

    pub(crate) fn on_terminal_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_id.is_none() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;
        let composing = self.ime_marked.is_some();

        // 中文输入法组合期间：可打印键、回车、Esc、退格交由 IME 处理，不直接发 PTY。
        if composing
            && (key.len() == 1
                || matches!(key, "space" | "enter" | "escape" | "backspace")
                || (key == "v" && m.control))
        {
            return;
        }

        // 复制：Ctrl+Shift+C；有选区时 Ctrl+C 也可复制（复制后清除选区）
        if m.control && m.shift && key == "c" {
            self.copy_selection_to_clipboard(cx);
            self.term.clear_selection();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if m.control && !m.shift && key == "c" && self.term.selection_text().is_some() {
            self.copy_selection_to_clipboard(cx);
            self.term.clear_selection();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // 粘贴：Ctrl+V 或 Ctrl+Shift+V，走 bracketed paste
        if m.control && key == "v" {
            self.paste_from_clipboard(window, cx);
            cx.stop_propagation();
            return;
        }

        let mods = Modifiers {
            ctrl: m.control,
            shift: m.shift,
            alt: m.alt,
        };
        if m.control && key.chars().count() == 1 {
            if let Some(ch) = key.chars().next() {
                if let Some(bytes) = self.term.key_bytes(TermKey::Char(ch), mods) {
                    self.send_user_input(&String::from_utf8_lossy(&bytes), cx.weak_entity());
                    self.term.clear_selection();
                    cx.notify();
                }
                cx.stop_propagation();
            }
            return;
        }
        if m.alt && key.chars().count() == 1 {
            if let Some(ch) = key.chars().next()
                && let Some(bytes) = self.term.key_bytes(TermKey::Char(ch), mods)
            {
                self.send_user_input(&String::from_utf8_lossy(&bytes), cx.weak_entity());
            }
            cx.stop_propagation();
        } else if let Some(tk) = map_special_key(key) {
            if let Some(bytes) = self.term.key_bytes(tk, mods) {
                self.send_user_input(&String::from_utf8_lossy(&bytes), cx.weak_entity());
                self.term.clear_selection();
                cx.notify();
            }
            cx.stop_propagation();
        }
        // 其余可打印键不消费，让 Windows 消息循环生成 WM_CHAR → replace_text_in_range。
    }

    pub(crate) fn apply_text_commit(&mut self, text: &str, cx: &mut Context<Self>) {
        self.ime_marked = None;
        if !text.is_empty() {
            self.send_user_input(text, cx.weak_entity());
        }
        self.term.scroll_to_bottom();
        cx.notify();
    }

    pub(crate) fn apply_preedit(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            self.ime_marked = None;
        } else {
            self.ime_marked = Some(text.to_string());
        }
        cx.notify();
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.ime_marked.clone().unwrap_or_default();
        let len = text.encode_utf16().count();
        *adjusted_range = Some(0..len);
        if range.start >= len {
            return Some(String::new());
        }
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .ime_marked
            .as_deref()
            .map_or(0, |s| s.encode_utf16().count());
        Some(UTF16Selection {
            range: 0..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_marked
            .as_ref()
            .map(|s| 0..s.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.ime_marked = None;
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            let bytes = self.term.paste_bytes(&text);
            self.send_user_input(&String::from_utf8_lossy(&bytes), cx.weak_entity());
            self.ime_marked = None;
            self.term.scroll_to_bottom();
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // IME 上屏与普通英文 WM_CHAR 都走这里：只写 PTY，不进 KeyDown 字符分支。
        self.apply_text_commit(text, cx);
        window.notify_text_input_changed(&self.focus_handle);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_preedit(new_text, cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // retrieve_caret_position 直接把返回值当作窗口坐标（ImmSetCandidateWindow / CompositionWindow）。
        let cell = self.cursor_cell_bounds(element_bounds);
        Some(Bounds::new(
            point(cell.origin.x, cell.bottom()),
            size(cell.size.width, px(4.0)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui_kit::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(0)
    }
}

fn map_special_key(key: &str) -> Option<TermKey> {
    match key {
        "enter" => Some(TermKey::Enter),
        "backspace" => Some(TermKey::Backspace),
        "tab" => Some(TermKey::Tab),
        "escape" => Some(TermKey::Escape),
        "up" => Some(TermKey::Up),
        "down" => Some(TermKey::Down),
        "left" => Some(TermKey::Left),
        "right" => Some(TermKey::Right),
        "home" => Some(TermKey::Home),
        "end" => Some(TermKey::End),
        "pageup" => Some(TermKey::PageUp),
        "pagedown" => Some(TermKey::PageDown),
        "insert" => Some(TermKey::Insert),
        "delete" => Some(TermKey::Delete),
        k if k.starts_with('f') => k[1..]
            .parse::<u8>()
            .ok()
            .filter(|n| (1..=12).contains(n))
            .map(TermKey::F),
        _ => None,
    }
}
