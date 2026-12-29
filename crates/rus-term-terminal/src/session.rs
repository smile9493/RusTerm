use std::sync::{Arc, Mutex};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config as AlacTermConfig, Osc52, TermMode};
use alacritty_terminal::vte::ansi::Processor;

use crate::input::{Modifiers, TermKey, encode_key, encode_paste};
use crate::mouse::{self, MouseButton};
use crate::size::TermSize;
use crate::snapshot::{TermSnapshot, TerminalPalette, build_snapshot};

#[derive(Default)]
struct SideEffects {
    pty_write: Vec<u8>,
    title: Option<Option<String>>,
    clipboard_copy: Option<String>,
    wakeup: bool,
}

#[derive(Clone)]
struct EventProxy {
    inner: Arc<Mutex<SideEffects>>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            Event::PtyWrite(text) => guard.pty_write.extend_from_slice(text.as_bytes()),
            Event::Title(title) => guard.title = Some(Some(title)),
            Event::ResetTitle => guard.title = Some(None),
            Event::ClipboardStore(_, text) => guard.clipboard_copy = Some(text),
            Event::Wakeup => guard.wakeup = true,
            _ => {}
        }
    }
}

/// 单次 `feed` 后需要 UI 处理的外部副作用。
#[derive(Debug, Default)]
pub struct FeedOutcome {
    /// 终端自动应答（DA/DSR/DECRQSS 等），需要立即写回 SSH。
    pub pty_write: Vec<u8>,
    pub title: Option<String>,
    pub title_reset: bool,
    pub cwd: Option<String>,
    pub clipboard_copy: Option<String>,
    pub wakeup: bool,
}

/// 终端会话封装：持有 `alacritty_terminal::Term` 与 ANSI 解析器。
/// 仅在 UI 线程（GPUI 前台）调用，不依赖 GPUI 类型。
pub struct TermHandle {
    term: Term<EventProxy>,
    processor: Processor,
    effects: Arc<Mutex<SideEffects>>,
    palette: TerminalPalette,
    osc7_pending: Vec<u8>,
    title: String,
    cwd: Option<String>,
    config: TermOptions,
}

/// 可动态调整的终端行为参数（回滚行数与 OSC 52 开关）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermOptions {
    pub scrollback: usize,
    pub osc52_enabled: bool,
}

impl Default for TermOptions {
    fn default() -> Self {
        Self {
            scrollback: 10_000,
            osc52_enabled: true,
        }
    }
}

impl TermOptions {
    fn to_alacritty(self) -> AlacTermConfig {
        AlacTermConfig {
            scrolling_history: self.scrollback.clamp(500, 50_000),
            osc52: if self.osc52_enabled {
                Osc52::OnlyCopy
            } else {
                Osc52::Disabled
            },
            ..AlacTermConfig::default()
        }
    }
}

impl TermHandle {
    pub fn new(size: TermSize) -> Self {
        Self::with_palette(size, TerminalPalette::default())
    }

    pub fn with_palette(size: TermSize, palette: TerminalPalette) -> Self {
        Self::with_options(size, palette, TermOptions::default())
    }

    pub fn with_options(size: TermSize, palette: TerminalPalette, options: TermOptions) -> Self {
        let effects = Arc::new(Mutex::new(SideEffects::default()));
        let proxy = EventProxy {
            inner: effects.clone(),
        };
        let term = Term::new(options.to_alacritty(), &size, proxy);
        Self {
            term,
            processor: Processor::new(),
            effects,
            palette,
            osc7_pending: Vec::new(),
            title: String::new(),
            cwd: None,
            config: options,
        }
    }

    pub fn set_options(&mut self, options: TermOptions) {
        if self.config != options {
            self.config = options;
            self.term.set_options(options.to_alacritty());
        }
    }

    pub fn size(&self) -> TermSize {
        TermSize::new(self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    pub fn is_alt_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn set_palette(&mut self, palette: TerminalPalette) {
        self.palette = palette;
    }

    /// 喂入 SSH 输出字节并解析；返回需回写 PTY 或通知 UI 的事件。
    pub fn feed(&mut self, bytes: &[u8]) -> FeedOutcome {
        let cwd = scan_osc7(bytes, &mut self.osc7_pending);
        self.processor.advance(&mut self.term, bytes);
        let mut guard = self.effects.lock().unwrap_or_else(|e| e.into_inner());
        let mut outcome = FeedOutcome {
            pty_write: std::mem::take(&mut guard.pty_write),
            cwd,
            clipboard_copy: guard.clipboard_copy.take(),
            wakeup: std::mem::take(&mut guard.wakeup),
            ..FeedOutcome::default()
        };
        if let Some(title) = guard.title.take() {
            match title {
                Some(t) => {
                    self.title = t.clone();
                    outcome.title = Some(t);
                }
                None => {
                    self.title.clear();
                    outcome.title_reset = true;
                }
            }
        }
        if let Some(dir) = outcome.cwd.clone() {
            self.cwd = Some(dir);
        }
        outcome
    }

    pub fn resize(&mut self, size: TermSize) {
        self.term.resize(size);
    }

    pub fn snapshot(&self) -> TermSnapshot {
        build_snapshot(&self.term, &self.palette)
    }

    /// 键盘输入编码为 PTY 字节（写入终端后自动回到底部）。
    pub fn key_bytes(&self, key: TermKey, mods: Modifiers) -> Option<Vec<u8>> {
        encode_key(key, mods, *self.term.mode())
    }

    pub fn paste_bytes(&self, text: &str) -> Vec<u8> {
        encode_paste(text, *self.term.mode())
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn scroll_lines(&mut self, delta: i32) {
        self.term.scroll_display(Scroll::Delta(delta));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn wheel_bytes(&mut self, button: MouseButton, shift: bool) -> Option<Vec<u8>> {
        let alt = self.is_alt_screen();
        mouse::handle_wheel(&mut self.term, button, shift, alt)
    }

    pub fn mouse_press_bytes(
        &self,
        button: MouseButton,
        col: usize,
        row: usize,
        pressed: bool,
        mods: Modifiers,
    ) -> Option<Vec<u8>> {
        if !mouse::mouse_reporting_enabled(*self.term.mode()) {
            return None;
        }
        Some(mouse::sgr_mouse_seq(button, col, row, pressed, mods, false))
    }

    /// 鼠标拖拽本地选区（`col` 为列，`row` 为可见屏幕行 0-based）。
    pub fn start_selection(&mut self, col: usize, row: usize) {
        let point = self.point_at(col, row);
        self.term.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    }

    pub fn update_selection(&mut self, col: usize, row: usize) {
        let point = self.point_at(col, row);
        if let Some(sel) = self.term.selection.as_mut() {
            sel.update(point, Side::Right);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string()
    }

    fn point_at(&self, col: usize, row: usize) -> Point {
        let line = row as i32 - self.term.grid().display_offset() as i32;
        Point::new(
            Line(line),
            Column(col.min(self.term.columns().saturating_sub(1))),
        )
    }
}

/// 从原始字节流中提取 OSC 7（`ESC ] 7 ; file://host/path BEL|ST`），支持跨包拆分。
fn scan_osc7(bytes: &[u8], pending: &mut Vec<u8>) -> Option<String> {
    pending.extend_from_slice(bytes);
    if pending.len() > 16 * 1024 {
        let drop = pending.len() - 4096;
        pending.drain(..drop);
    }
    let mut found = None;
    let mut pos = 0;
    while pos + 3 < pending.len() {
        if pending[pos] == 0x1b && pending[pos + 1] == b']' {
            let body_start = pos + 2;
            let mut end = body_start;
            let mut term_len = 0;
            while end < pending.len() {
                if pending[end] == 0x07 {
                    term_len = 1;
                    break;
                }
                if pending[end] == 0x1b && end + 1 < pending.len() && pending[end + 1] == b'\\' {
                    term_len = 2;
                    break;
                }
                end += 1;
            }
            if term_len == 0 {
                // 未闭合，保留从 pos 起的尾部下次继续匹配
                pending.drain(..pos);
                return found;
            }
            if let Ok(body) = std::str::from_utf8(&pending[body_start..end])
                && let Some(rest) = body.strip_prefix("7;")
                && let Some(cwd) = parse_osc7_uri(rest)
            {
                found = Some(cwd);
            }
            pos = end + term_len;
            if pos >= pending.len() {
                pending.clear();
                return found;
            }
        } else {
            pos += 1;
        }
    }
    if pending.len() > 128 {
        pending.drain(..pending.len() - 128);
    }
    found
}

fn parse_osc7_uri(value: &str) -> Option<String> {
    let path_only = if let Some(rest) = value.strip_prefix("file://") {
        // file://[host]/path -> /path
        let slash = rest.find('/')?;
        rest[slash..].to_string()
    } else {
        value.to_string()
    };
    if !path_only.starts_with('/') {
        return None;
    }
    percent_decode(&path_only)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let v = u8::from_str_radix(hex, 16).ok()?;
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}
