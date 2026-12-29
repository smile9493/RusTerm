//! 单连接终端窗格视图：绑定 `TerminalElement` 自绘网格、键盘焦点、鼠标选区与滚轮。

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, ClipboardItem, Context, FocusHandle, InteractiveElement, IntoElement,
    MouseButton as GpuiMouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    Pixels, Point, Render, ScrollEvent, Size, Styled, Window, div, px, size,
};
use rus_term_core::{CoreCommand, CoreHandle};
use rus_term_terminal::input::Modifiers as TermModifiers;
use rus_term_terminal::mouse::mouse_reporting_enabled;
use rus_term_terminal::{MouseButton, TermHandle, TermOptions, TermSize};
use rus_term_view_logic::input_tracker::{LineInputTracker, command_triggers_guard};

use crate::terminal_element::{
    GRID_PADDING_X, GRID_PADDING_Y, TerminalElement, TerminalStyle, WindowTextSystemHandle,
};
use crate::theme::{AppTheme, color, terminal_palette};

pub type GuardDecisionCallback = std::rc::Rc<dyn Fn(bool, &mut App)>;
pub type GuardConfirmCallback = std::rc::Rc<dyn Fn(String, GuardDecisionCallback)>;

/// 发送给终端输入钩子（历史记录与生产护栏）。
/// 仅在 GPUI 前台线程读写，故使用 `Rc`。
pub struct TermInputHooks {
    pub profile: rus_term_view_logic::model::ConnectionProfile,
    pub guard_patterns: Vec<String>,
    pub is_locked: Rc<dyn Fn() -> bool>,
    pub confirm_guard: GuardConfirmCallback,
}

impl std::fmt::Debug for TermInputHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TermInputHooks")
            .field("profile", &self.profile.name)
            .finish()
    }
}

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
    pub input_tracker: LineInputTracker,
    pub hooks: Option<Rc<TermInputHooks>>,
    pub log_enabled: bool,
    pub log_dir: PathBuf,
    pub font_family: String,
    pub font_size: f32,
    pub copy_on_select: bool,
    pub right_click_paste: bool,
    pub theme_name: String,
    pub palette_dark: bool,
    dragging_selection: bool,
    guard_in_flight: bool,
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
            input_tracker: LineInputTracker::new(),
            hooks: None,
            log_enabled: false,
            log_dir: PathBuf::new(),
            font_family: "Cascadia Mono".into(),
            font_size: 13.0,
            copy_on_select: false,
            right_click_paste: false,
            theme_name: "argus".into(),
            palette_dark: true,
            dragging_selection: false,
            guard_in_flight: false,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    pub fn on_pty_opened(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.pending_session_id = None;
        self.session_id = Some(session_id.clone());
        self.ime_marked = None;
        self.input_tracker.clear();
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
        self.input_tracker.clear();
    }

    pub fn locked_by_shell(&self) -> bool {
        self.hooks.as_ref().is_some_and(|h| (h.is_locked)())
    }

    /// 直接写 PTY（鼠标序列、护栏确认回送等内部路径，不重复走输入跟踪）。
    pub fn send_pty_bytes(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() || self.locked_by_shell() {
            return;
        }
        if let Some(sid) = self.session_id.as_deref() {
            let _ = self.core.pty_write(sid, bytes);
        }
        self.term.scroll_to_bottom();
    }

    /// 用户输入统一入口：键盘、IME 上屏、粘贴都经此进入；在生产环境触发护栏确认或记录历史。
    pub fn send_user_input(&mut self, text: &str, weak_self: gpui_kit::WeakEntity<Self>) {
        self.handle_user_input(text, true, weak_self);
    }

    /// 片段/历史插入：未预确认且在生产环境命中护栏时先整体确认（不先写入远端），确认后按原顺序发送一次并逐行记历史。
    pub fn send_inserted_text(
        &mut self,
        text: &str,
        pre_confirmed: bool,
        weak_self: gpui_kit::WeakEntity<Self>,
    ) {
        if text.is_empty() || self.session_id.is_none() || self.locked_by_shell() {
            return;
        }
        if self.guard_in_flight {
            return;
        }
        let segs = self.input_tracker.feed(text);
        let is_prod = self.hooks.as_ref().and_then(|h| h.profile.env_level)
            == Some(rus_term_view_logic::model::EnvLevel::Prod);
        let patterns = self
            .hooks
            .as_ref()
            .map(|h| h.guard_patterns.clone())
            .unwrap_or_default();

        let cmds: Vec<String> = segs.iter().filter_map(|s| s.command.clone()).collect();

        let hit_guard = !pre_confirmed
            && is_prod
            && segs.iter().any(|s| {
                s.command
                    .as_deref()
                    .is_some_and(|cmd| command_triggers_guard(cmd, s.uncertain, &patterns))
            });
        if hit_guard {
            let Some(hooks) = self.hooks.clone() else {
                for cmd in &cmds {
                    self.record_history_line(cmd);
                }
                self.write_raw(text);
                return;
            };
            self.guard_in_flight = true;
            self.input_tracker.clear();
            let core = self.core.clone();
            let sid = self.session_id.clone().unwrap_or_default();
            let full_text = text.to_string();
            let summary = cmds.join(" ; ");
            (hooks.confirm_guard)(
                summary,
                std::rc::Rc::new(move |ok, app| {
                    let _ = weak_self.update(app, |t, _| {
                        t.clear_guard_flag();
                        if ok {
                            for cmd in &cmds {
                                t.record_history_line(cmd);
                            }
                        }
                    });
                    if ok {
                        let _ = core.pty_write(&sid, full_text.as_bytes().to_vec());
                    }
                }),
            );
            return;
        }
        for cmd in &cmds {
            self.record_history_line(cmd);
        }
        self.write_raw(text);
    }

    fn handle_user_input(
        &mut self,
        text: &str,
        record_history: bool,
        weak_self: gpui_kit::WeakEntity<Self>,
    ) {
        if text.is_empty() || self.session_id.is_none() || self.locked_by_shell() {
            return;
        }
        if self.guard_in_flight {
            return;
        }
        let segs = self.input_tracker.feed(text);
        let is_prod = self.hooks.as_ref().and_then(|h| h.profile.env_level)
            == Some(rus_term_view_logic::model::EnvLevel::Prod);
        let patterns = self
            .hooks
            .as_ref()
            .map(|h| h.guard_patterns.clone())
            .unwrap_or_default();

        let mut trigger_cmd: Option<String> = None;
        let mut chunk = String::new();
        for seg in &segs {
            if trigger_cmd.is_some() {
                break;
            }
            if is_prod
                && let Some(cmd) = seg.command.as_deref()
                && command_triggers_guard(cmd, seg.uncertain, &patterns)
            {
                trigger_cmd = Some(cmd.to_string());
                continue;
            }
            if record_history && let Some(cmd) = seg.command.as_deref() {
                self.record_history_line(cmd);
            }
            chunk.push_str(&seg.text);
        }

        if !chunk.is_empty() {
            self.write_raw(&chunk);
        }
        if let Some(cmd) = trigger_cmd {
            self.ask_guard_confirm(cmd, weak_self);
        }
    }

    fn write_raw(&mut self, text: &str) {
        if let Some(sid) = self.session_id.as_deref() {
            let _ = self.core.pty_write(sid, text.as_bytes().to_vec());
        }
        self.term.scroll_to_bottom();
    }

    fn record_history_line(&self, cmd: &str) {
        let Some(hooks) = self.hooks.as_ref() else {
            return;
        };
        if (hooks.is_locked)() {
            return;
        }
        let p = &hooks.profile;
        let _ = rus_term_view_logic::history::add_history_entry(
            &self.log_dir_root(),
            rus_term_view_logic::history::NewHistoryEntry {
                command: cmd,
                conn_key: &rus_term_view_logic::model::conn_key_for_profile(p),
                profile_id: p.id.as_deref(),
                host: Some(&p.host),
                name: Some(&p.name),
                group: p.group.as_deref(),
                source: "user",
            },
            false,
        );
    }

    fn log_dir_root(&self) -> PathBuf {
        self.log_dir
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.log_dir.clone())
    }

    fn ask_guard_confirm(&mut self, cmd: String, weak_self: gpui_kit::WeakEntity<Self>) {
        let Some(hooks) = self.hooks.as_ref() else {
            return;
        };
        self.guard_in_flight = true;
        self.input_tracker.clear();
        let core = self.core.clone();
        let sid = self.session_id.clone();
        if let Some(s) = sid.as_deref() {
            let _ = core.pty_write(s, b"\x15".to_vec());
        }
        (hooks.confirm_guard)(
            cmd.clone(),
            std::rc::Rc::new(move |ok, app| {
                let _ = weak_self.update(app, |t, _| {
                    t.clear_guard_flag();
                    if ok {
                        t.record_history_line(&cmd);
                    }
                });
                let (Some(s), true) = (sid.as_deref(), ok) else {
                    return;
                };
                let _ = core.pty_write(s, format!("{cmd}\r").into_bytes());
            }),
        );
    }

    pub fn clear_guard_flag(&mut self) {
        self.guard_in_flight = false;
    }

    pub fn is_guard_in_flight(&self) -> bool {
        self.guard_in_flight
    }

    pub fn apply_live_settings(
        &mut self,
        settings: &rus_term_view_logic::model::AppSettings,
        dark: bool,
        log_root: &std::path::Path,
    ) {
        self.dark = dark;
        self.font_family = settings.font_family.clone();
        self.font_size = settings.font_size;
        self.copy_on_select = settings.copy_on_select;
        self.right_click_paste = settings.right_click_paste;
        self.theme_name = settings.theme_name.clone();
        self.palette_dark = dark;
        self.log_enabled = settings.session_log_enabled;
        self.log_dir = log_root.join("session-logs");
        self.term.set_options(TermOptions {
            scrollback: settings.scrollback,
            osc52_enabled: settings.osc52_enabled,
        });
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
        if self.log_enabled && !self.log_dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(&self.log_dir);
            let clean: String = self
                .focus_name()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .take(64)
                .collect();
            let file = self.log_dir.join(format!("{clean}.log"));
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
            {
                use std::io::Write as _;
                let _ = f.write_all(bytes);
            }
        }
        self.term.scroll_to_bottom();
        cx.notify();
    }

    fn focus_name(&self) -> String {
        self.session_id.clone().unwrap_or_else(|| "session".into())
    }

    pub fn copy_selection_to_clipboard(&mut self, cx: &mut App) {
        if let Some(text) = self.term.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        if let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            let bytes = self.term.paste_bytes(&text);
            let wrapped = String::from_utf8_lossy(&bytes).into_owned();
            self.send_user_input(&wrapped, weak);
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

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.button == GpuiMouseButton::Right {
            if self.right_click_paste {
                self.paste_from_clipboard(window, cx);
            }
            return;
        }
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
        } else if self.copy_on_select && self.term.selection_text().is_some() {
            self.copy_selection_to_clipboard(cx);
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

    fn sync_theme_palette(&mut self, _pal: &rus_term_view_logic::Palette) {
        let tp = terminal_palette(&self.theme_name, self.palette_dark);
        self.term.set_palette(tp);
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
            mono_font: self.font_family.clone(),
            font_size: px(self.font_size),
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
            .on_mouse_down(GpuiMouseButton::Right, {
                let weak = view.downgrade();
                move |_ev, window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.right_click_paste {
                            view.paste_from_clipboard(window, cx);
                        }
                    });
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
                move |ev, window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_mouse_up(ev, window, cx));
                }
            })
            .on_mouse_up_out(GpuiMouseButton::Left, {
                let weak = view.downgrade();
                move |ev, window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_mouse_up(ev, window, cx));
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
