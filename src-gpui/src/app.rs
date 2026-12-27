//! 原生主视图：自绘标题栏、连接栏、单连接终端窗格与状态栏。

use gpui_kit::component::{TitleBar, button::Button};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, px,
};
use rus_term_core::{CoreEvent, CoreHandle};
use rus_term_terminal::{TermHandle, TermSize};
use rus_term_view_logic::Palette;

use crate::connect_bar::ConnectBarState;
use crate::dialogs::{
    HostKeyDialogData, KbdDialogData, open_hostkey_dialog, open_kbd_dialog, open_passphrase_dialog,
};
use crate::terminal_view::TerminalView;
use crate::theme::{AppTheme, color};

/// 原生主窗口视图：管理连接生命周期、CoreEvent 分发与子终端面板。
pub struct TerminalAppView {
    pub dark: bool,
    pub theme: AppTheme,
    pub core: CoreHandle,
    pub connect_bar: Entity<ConnectBarState>,
    pub terminal: Entity<TerminalView>,
    pub status: String,
    pub error: Option<String>,
    pub connecting: bool,
    pub rtt_ms: Option<u64>,
    pub target_label: String,
    pub last_grid_size: TermSize,
}

impl TerminalAppView {
    pub fn new(core: CoreHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let core_for_terminal = core.clone();
        let terminal = cx.new(move |cx| TerminalView::new_with_core(core_for_terminal, cx));
        let connect_bar = cx.new(|cx| ConnectBarState::new(window, cx));
        let view = Self {
            dark: false,
            theme: AppTheme::load(),
            core,
            connect_bar,
            terminal,
            status: "就绪（未连接）".into(),
            error: None,
            connecting: false,
            rtt_ms: None,
            target_label: String::new(),
            last_grid_size: TermSize::new(80, 24),
        };
        let focus_handle = view.terminal.read(cx).focus_handle.clone();
        focus_handle.focus(window, cx);
        view
    }

    pub fn handle_core_events(
        &mut self,
        events: Vec<CoreEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for ev in events {
            self.handle_one_event(ev, window, cx);
        }
        cx.notify();
    }

    fn handle_one_event(&mut self, ev: CoreEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            CoreEvent::PtyOpened { info } => {
                self.connecting = false;
                self.status = format!("已连接 · {}", info.target);
                self.target_label = info.target;
                self.terminal.update(cx, |t, cx| {
                    t.on_pty_opened(info.id, cx);
                });
            }
            CoreEvent::PtyOutput {
                session_id, data, ..
            } => {
                let active =
                    self.terminal.read(cx).session_id.as_deref() == Some(session_id.as_str());
                if active {
                    self.terminal
                        .update(cx, |t, cx| t.feed_pty_bytes(&data, cx));
                }
            }
            CoreEvent::ConnectionLatency { rtt_ms, .. } | CoreEvent::PtyLatency { rtt_ms, .. } => {
                self.rtt_ms = Some(rtt_ms);
            }
            CoreEvent::HostKeyPrompt {
                id,
                host,
                port,
                fingerprint,
                algorithm,
                changed,
                ..
            } => {
                let data = HostKeyDialogData {
                    id,
                    host,
                    port,
                    fingerprint,
                    algorithm,
                    changed,
                };
                open_hostkey_dialog(self.core.clone(), &self.theme, self.dark, data, window, cx);
            }
            CoreEvent::KbdPrompt {
                id,
                name,
                instructions,
                prompts,
                ..
            } => {
                let data = KbdDialogData {
                    id,
                    name,
                    instructions,
                    prompts,
                };
                open_kbd_dialog(self.core.clone(), &self.theme, self.dark, data, window, cx);
            }
            CoreEvent::PassphrasePrompt { id, prompt, .. } => {
                open_passphrase_dialog(
                    self.core.clone(),
                    &self.theme,
                    self.dark,
                    id,
                    prompt,
                    window,
                    cx,
                );
            }
            CoreEvent::SessionDisconnected { reason, .. }
            | CoreEvent::ConnectionDisconnected { reason, .. } => {
                self.connecting = false;
                self.status = "连接已断开".into();
                self.error = Some(format!("连接已断开：{reason}"));
                self.terminal.update(cx, |t, _| t.clear_session());
            }
            CoreEvent::PtyExit { code, .. } => {
                self.connecting = false;
                self.status = format!("远端 Shell 已退出（code={:?}）", code);
                self.terminal.update(cx, |t, _| t.clear_session());
            }
            CoreEvent::PtyError { message, .. } => {
                self.connecting = false;
                self.error = Some(message.clone());
                self.status = format!("会话错误：{message}");
            }
            _ => {}
        }
    }

    pub fn toggle_connect_or_disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session_id) = self.terminal.read(cx).session_id.clone() {
            let _ = self.core.pty_close(&session_id);
            self.terminal.update(cx, |t, _| t.clear_session());
            self.connecting = false;
            self.status = "已断开连接".into();
            self.error = None;
            cx.notify();
            return;
        }
        let size = self.terminal.read(cx).term.size();
        let params = match self.connect_bar.read(cx).build_pty_params(
            u32::from(size.cols),
            u32::from(size.rows),
            cx,
        ) {
            Ok(p) => p,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        self.connecting = true;
        self.error = None;
        self.status = format!("正在连接 {}…", params.host);
        let session_id = format!("local-{}", next_session_seq());
        self.terminal.update(cx, |t, cx| {
            t.term = TermHandle::new(size);
            t.session_id = None;
            t.pending_session_id = Some(session_id.clone());
            t.focus(window, cx);
            cx.notify();
        });
        let core = self.core.clone();
        cx.spawn(async move |this, app| {
            let result = core.pty_open(&session_id, params).await;
            let _ = this.update(app, |view, cx| match result {
                Ok(info) => {
                    view.connecting = false;
                    view.status = format!("已连接 · {}", info.target);
                    view.target_label = info.target.clone();
                    view.terminal
                        .update(cx, |t, cx| t.on_pty_opened(info.id, cx));
                    cx.notify();
                }
                Err(err) => {
                    view.connecting = false;
                    view.status = "连接失败".into();
                    view.error = Some(err);
                    view.terminal.update(cx, |t, _| t.clear_session());
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn title_bar(&self, pal: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let layer = color(&pal.layer_strong);
        let border = color(&pal.stroke_strong);
        let ink = color(&pal.ink);
        let ink2 = color(&pal.ink2);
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
                            .text_color(ink)
                            .child("RusTerm"),
                    )
                    .child(div().text_xs().text_color(ink2).child(
                        if self.target_label.is_empty() {
                            SharedString::from("原生终端 · 单连接垂直切片")
                        } else {
                            SharedString::from(self.target_label.clone())
                        },
                    )),
            )
            .child(
                Button::new("toggle-theme")
                    .label(if self.dark { "浅色" } else { "深色" })
                    .compact()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dark = !this.dark;
                        cx.notify();
                    })),
            )
    }

    fn status_bar(&self, pal: &Palette) -> impl IntoElement {
        let size = self.term_size_safe();
        let rtt = self
            .rtt_ms
            .map(|v| format!("RTT {v} ms"))
            .unwrap_or_else(|| "RTT -".into());
        let status_text = if let Some(err) = &self.error {
            err.clone()
        } else {
            self.status.clone()
        };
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
            .child(status_text)
            .child(format!(
                "{size_cols}×{size_rows} · {rtt} · Windows x64 D3D11",
                size_cols = size.cols,
                size_rows = size.rows
            ))
    }

    fn term_size_safe(&self) -> TermSize {
        self.last_grid_size
    }
}

fn next_session_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

impl Render for TerminalAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = window;
        let pal = self.theme.palette(self.dark).clone();
        self.last_grid_size = self.terminal.read(cx).grid_size;
        self.terminal.update(cx, |t, _| t.dark = self.dark);
        let connecting = self.connecting;
        let connected = self.terminal.read(cx).session_id.is_some();
        let bar =
            self.connect_bar
                .read(cx)
                .render_bar(&self.theme, self.dark, connecting, connected, cx);
        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(color(&pal.window_bg))
            .text_color(color(&pal.ink))
            .font_family(self.theme.sans_font.clone())
            .child(self.title_bar(&pal, cx))
            .child(bar);
        root = root.child(self.terminal.clone());
        root.child(self.status_bar(&pal))
    }
}
