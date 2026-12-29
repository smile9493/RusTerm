//! ShellView 的生产护栏确认回调与终端实时设置分发。

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Dialog, DialogContent};
use gpui_kit::{App, AppContext as _, Context, ParentElement as _, Styled as _, Window, div, px};
use rus_term_view_logic::model::{ConnectionProfile, EnvLevel};

use crate::terminal_view::TermInputHooks;

use super::ShellView;

type UiTask = std::rc::Rc<dyn Fn(&mut App)>;

/// 把 UI 线程闭包安全投递到 GPUI 前台执行的通道桥。
#[derive(Clone)]
pub struct UiDispatcher {
    sender: tokio::sync::mpsc::UnboundedSender<UiTask>,
}

impl UiDispatcher {
    pub fn dispatch(&self, f: std::rc::Rc<dyn Fn(&mut App)>) {
        let _ = self.sender.send(f);
    }
}

thread_local! {
    static UI_DISPATCHER_SLOT: std::cell::RefCell<Option<UiDispatcher>> = const {
        std::cell::RefCell::new(None)
    };
}

impl ShellView {
    pub(crate) fn ui_dispatcher(&self, cx: &mut Context<Self>) -> UiDispatcher {
        if let Some(existing) = UI_DISPATCHER_SLOT.with(|slot| slot.borrow().clone()) {
            return existing;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<std::rc::Rc<dyn Fn(&mut App)>>();
        let dispatcher = UiDispatcher { sender: tx };
        UI_DISPATCHER_SLOT.with(|slot| {
            *slot.borrow_mut() = Some(dispatcher.clone());
        });
        cx.spawn(async move |_this, app: &mut gpui_kit::AsyncApp| {
            let app = app.clone();
            while let Some(task) = rx.recv().await {
                app.update(move |app| {
                    task(app);
                });
            }
        })
        .detach();
        dispatcher
    }
    pub(crate) fn profile_for_pane(&self, pane_id: &str) -> Option<ConnectionProfile> {
        self.tabs
            .tabs
            .iter()
            .find(|t| t.layout.contains(pane_id))
            .map(|t| t.profile.clone())
    }

    pub(crate) fn default_shell_profile(&self) -> ConnectionProfile {
        self.tabs
            .tabs
            .first()
            .map(|t| t.profile.clone())
            .unwrap_or(ConnectionProfile {
                id: None,
                name: "未连接".into(),
                host: String::new(),
                port: Some(22),
                username: None,
                auth_kind: rus_term_view_logic::model::AuthKind::Auto,
                private_key_path: None,
                proxy_jump: None,
                tunnels: Vec::new(),
                group: None,
                startup_command: None,
                tmux_mode: rus_term_view_logic::model::TmuxMode::Off,
                tmux_session: None,
                tmux_mouse: true,
                country_code: None,
                tags: Vec::new(),
                env_level: Some(EnvLevel::Dev),
            })
    }

    pub(crate) fn build_term_input_hooks(
        &self,
        profile: ConnectionProfile,
        cx: &mut Context<Self>,
    ) -> Rc<TermInputHooks> {
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let patterns = self.settings.command_guard_patterns.clone();
        let confirm_guard: crate::terminal_view::GuardConfirmCallback = {
            let dispatcher = self.ui_dispatcher(cx);
            std::rc::Rc::new(move |cmd, cb| {
                let weak_d = weak.clone();
                let cb_err = cb.clone();
                dispatcher.dispatch(std::rc::Rc::new(move |app| {
                    let opened = weak_d.update(app, |this, cx| {
                        this.show_guard_dialog(cmd.clone(), cb.clone(), win, cx);
                    });
                    if opened.is_err() {
                        cb_err(false, app);
                    }
                }));
            })
        };
        Rc::new(TermInputHooks {
            profile,
            guard_patterns: patterns,
            is_locked: Rc::new(|| {
                crate::lock_overlay::WORKSPACE_LOCKED.load(std::sync::atomic::Ordering::Relaxed)
            }),
            confirm_guard,
        })
    }

    pub(crate) fn apply_settings_to_terminals(&mut self, cx: &mut Context<Self>) {
        self.dark = match self.settings.theme_mode.as_deref() {
            Some("dark") => true,
            Some("light") => false,
            _ => self.dark,
        };
        let settings = self.settings.clone();
        let root = self.paths.root.clone();
        let dark = self.dark;
        for (pid, term) in &self.terminals {
            let profile = self
                .profile_for_pane(pid)
                .unwrap_or_else(|| self.default_shell_profile());
            let hooks = self.build_term_input_hooks(profile, cx);
            term.update(cx, |t, _| {
                t.hooks = Some(hooks);
                t.apply_live_settings(&settings, dark, &root);
            });
        }
        cx.notify();
    }

    fn show_guard_dialog(
        &mut self,
        cmd: String,
        cb: crate::terminal_view::GuardDecisionCallback,
        win: gpui_kit::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let title = if cmd.trim().is_empty() {
            "生产环境输入确认"
        } else {
            "生产环境高危命令确认"
        };
        let message = format!(
            "当前为生产（prod）会话，以下命令命中安全护栏或经过补全/历史编辑：\n\n{cmd}\n\n确定仍要发送执行吗？"
        );
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, app| {
                if window.has_active_dialog(app) {
                    cb(false, app);
                    return;
                }
                open_guard_modal(window, app, title, message, cb);
            });
        });
    }
}

fn open_guard_modal(
    window: &mut Window,
    app: &mut App,
    title: &'static str,
    message: String,
    cb: crate::terminal_view::GuardDecisionCallback,
) {
    let ok_cb = cb.clone();
    let cancel_cb = cb.clone();
    window.open_dialog(app, move |d: Dialog, _window, _cx| {
        let ok_inner = ok_cb.clone();
        let ok_btn = ok_cb.clone();
        let cancel_inner = cancel_cb.clone();
        let close_cb = cancel_cb.clone();
        d.title(title)
            .w(px(460.))
            .centered()
            .close_button(true)
            .on_close(move |_, _window, cx| {
                close_cb(false, cx);
            })
            .on_ok(move |_, _window, cx| {
                ok_inner(true, cx);
                true
            })
            .content({
                let msg = message.clone();
                move |content: DialogContent, _window, _cx| {
                    content.child(div().text_sm().child(msg.clone()))
                }
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("guard-cancel")
                            .label("取消")
                            .outline()
                            .on_click(move |_, window, cx| {
                                cancel_inner(false, cx);
                                window.close_dialog(cx);
                            }),
                    )
                    .child(Button::new("guard-ok").label("仍要执行").danger().on_click(
                        move |_, window, cx| {
                            ok_btn(true, cx);
                            window.close_dialog(cx);
                        },
                    )),
            )
    });
}
