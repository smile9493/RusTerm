//! 应用锁屏（`Ctrl+Shift+L`）与完全不透明锁屏遮罩。
//!
//! - 锁定时：关闭所有弹窗并回复取消（锁屏期间新到的认证请求进入延后队列，解锁后再弹）、
//!   `zeroize` 清除内存口令与私钥口令缓存、停止记录历史、拒绝新连接/自动重连/凭据写入/导入/备份；
//!   保留已建立的 SSH 连接。
//! - 解锁时：校验 PIN（若已开启），密码下次连接从凭据库重新解析，未入库内存密码需重输。
//! - 锁屏时 `ShellView::render` 只渲染本遮罩，底层终端与侧栏均不进入渲染树与辅助功能树。

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement as _, ParentElement as _, Styled as _, Window, div, px,
};
use rus_term_view_logic::pin::{hash_pin, verify_pin};
use zeroize::Zeroize;

use crate::ShellView;
use crate::dialogs::cancel_queued_prompt;
use crate::theme::color;

/// 全局锁屏标志（供后台写入、历史记录与终端输入钩子在非阻塞上下文快速读取）。
pub static WORKSPACE_LOCKED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub struct LockState {
    pub locked: bool,
    pub pin_input: Option<Entity<InputState>>,
    pub error: Option<String>,
    pub pin_subscribed: bool,
}

impl LockState {
    pub fn new() -> Self {
        Self {
            locked: false,
            pin_input: None,
            error: None,
            pin_subscribed: false,
        }
    }

    pub fn has_pin(&self, hash: &str, enabled: bool) -> bool {
        enabled && hash.contains('$')
    }
}

impl ShellView {
    pub fn lock_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        self.dialog_queue.defer_all_for_lock();
        // 先取消当前弹窗对应的核心请求并回复 None，再关闭 GPUI dialog（期间 deferred 队列已开启不会弹新框）。
        let core = self.controller.core.clone();
        let closed = self.dialog_queue.on_closed(&core);
        let _ = closed;
        window.close_all_dialogs(cx);
        self.dialog_queue.clear_active_state();

        for term in self.terminals.values() {
            term.update(cx, |t, _| t.input_tracker.clear());
        }
        self.controller.clear_secrets();
        crate::dialogs::clear_passphrase_cache();
        for v in self.passphrase_cache.values_mut() {
            v.zeroize();
        }
        self.passphrase_cache.clear();

        self.reconnecting_tabs.clear();
        self.settings_view.open = false;
        self.right_panels.kind = None;
        self.right_panels.cross_history = None;
        self.import_overlay = None;
        self.import_dir_input = None;
        self.vault_locked = true;

        self.lock_state.locked = true;
        WORKSPACE_LOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
        self.lock_state.error = None;
        self.lock_state.pin_subscribed = false;
        let has_pin = self
            .lock_state
            .has_pin(&self.settings.lock_pin_hash, self.settings.lock_pin_enabled);
        self.lock_state.pin_input = has_pin.then(|| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("输入解锁 PIN")
                    .masked(true)
            })
        });
        self.status = "应用已锁屏（已建立的 SSH 连接保留，内存口令已清除）".into();
        self.focus_lock_target(window, cx);
        cx.notify();
    }

    fn focus_lock_target(&self, _window: &mut Window, cx: &mut Context<Self>) {
        let win = self.window_handle;
        if let Some(input) = self.lock_state.pin_input.clone() {
            cx.defer(move |cx| {
                let _ = cx.update_window(win, |_, window, cx| {
                    let fh = input.read(cx).focus_handle(cx);
                    fh.focus(window, cx);
                });
            });
            return;
        }
        let fh: FocusHandle = self.lock_focus_handle.clone();
        cx.defer(move |cx| {
            let _ = cx.update_window(win, |_, window, cx| fh.focus(window, cx));
        });
    }

    pub fn unlock_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needs_pin = self
            .lock_state
            .has_pin(&self.settings.lock_pin_hash, self.settings.lock_pin_enabled);
        if needs_pin {
            let pin = self
                .lock_state
                .pin_input
                .as_ref()
                .map(|e| e.read(cx).value().to_string())
                .unwrap_or_default();
            if !verify_pin(&self.settings.lock_pin_hash, &pin) {
                self.lock_state.error = Some("PIN 不正确，请重试".into());
                cx.notify();
                return;
            }
        }
        self.lock_state.locked = false;
        WORKSPACE_LOCKED.store(false, std::sync::atomic::Ordering::Relaxed);
        self.lock_state.error = None;
        self.lock_state.pin_input = None;
        self.vault_locked = false;
        for stale in self.dialog_queue.release_deferred_after_lock() {
            cancel_queued_prompt(&self.controller.core, stale);
        }
        self.status = "已解锁；新连接将从凭据库读取已保存密码".into();
        self.pump_dialog_queue(cx);
        if let Some(tab) = self.tabs.active_tab() {
            let pid = tab.active_pane_key.clone();
            self.focus_pane(&pid, window, cx);
        }
        cx.notify();
    }

    fn ensure_pin_enter_sub(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        if self.lock_state.pin_subscribed {
            return;
        }
        self.lock_state.pin_subscribed = true;
        cx.subscribe(input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) && this.lock_state.locked {
                this.unlock_locked_window(cx);
            }
        })
        .detach();
    }

    fn unlock_locked_window(&mut self, cx: &mut Context<Self>) {
        let win = self.window_handle;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                if let Some(v) = weak.upgrade() {
                    v.update(cx, |this, cx| this.unlock_workspace(window, cx));
                }
            });
        });
    }

    pub fn set_lock_pin(
        &mut self,
        pin: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.lock_state.locked {
            return Err("锁屏状态下不能修改 PIN".into());
        }
        match pin.filter(|p| !p.is_empty()) {
            None => {
                self.settings.lock_pin_hash.zeroize();
                self.settings.lock_pin_hash.clear();
                self.settings.lock_pin_enabled = false;
            }
            Some(p) => {
                self.settings.lock_pin_hash = hash_pin(p)?;
                self.settings.lock_pin_enabled = true;
            }
        }
        self.persist_settings_now();
        cx.notify();
        Ok(())
    }

    pub fn render_lock_screen(&mut self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let pal = self.theme.palette(self.dark).clone();
        let has_pin = self
            .lock_state
            .has_pin(&self.settings.lock_pin_hash, self.settings.lock_pin_enabled);

        let mut card = div()
            .w(px(400.))
            .flex()
            .flex_col()
            .gap_3()
            .p(px(28.))
            .rounded_lg()
            .bg(color(&pal.dialog))
            .border_1()
            .border_color(color(&pal.stroke_strong))
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .child("RusTerm 已锁屏"),
            )
            .child(div().text_sm().text_color(color(&pal.ink2)).child(
                "内存口令已清除，已建立的 SSH 连接保持运行。按 Ctrl+Shift+L 或点击下方按钮解锁。",
            ));

        if has_pin {
            if let Some(input) = self.lock_state.pin_input.clone() {
                self.ensure_pin_enter_sub(&input, cx);
                card = card.child(Input::new(&input).mask_toggle());
            }
            if let Some(err) = self.lock_state.error.clone() {
                card = card.child(div().text_xs().text_color(color(&pal.danger)).child(err));
            }
        }

        card = card.child(
            div().flex().justify_end().gap_2().child(
                Button::new("lock-unlock-btn")
                    .label(if has_pin { "解锁" } else { "立即解锁" })
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.unlock_workspace(window, cx);
                    })),
            ),
        );

        div()
            .size_full()
            .occlude()
            .capture_key_down(
                cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    let k = &ev.keystroke;
                    if k.key.as_str() == "l"
                        && k.modifiers.control
                        && k.modifiers.shift
                        && !k.modifiers.alt
                    {
                        cx.stop_propagation();
                        this.unlock_workspace(window, cx);
                    }
                }),
            )
            .bg(color(&pal.window_bg))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(40.))
                    .px(px(20.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(color(&pal.stroke))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("RusTerm · 已锁屏"),
                    )
                    .child(
                        Button::new("lock-top-unlock")
                            .label("解锁")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.unlock_workspace(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .track_focus(&self.lock_focus_handle)
                    .key_context("lock-screen")
                    .child(card),
            )
            .into_any_element()
    }
}
