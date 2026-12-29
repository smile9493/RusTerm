//! SSH 认证与 tmux 选择弹窗的具体渲染构建（供弹窗队列串行调用）。

use std::sync::{Arc, Mutex};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Dialog, DialogContent, DialogId};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext as _, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Styled, Window, div, px,
};
use rus_term_core::types::AuthReply;
use rus_term_core::{CoreCommand, CoreHandle};
use rus_term_view_logic::tmux::TmuxSessionEntry;

use crate::theme::{AppTheme, color};

pub type ClosedCallback = Arc<dyn Fn(bool, &mut Window, &mut App) + Send + Sync>;

#[derive(Clone)]
pub struct HostKeyDialogData {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub algorithm: String,
    pub changed: bool,
}

#[derive(Clone)]
pub struct KbdDialogData {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<(String, bool)>,
}

pub fn reply_hostkey(core: &CoreHandle, id: &str, accept: bool, remember: bool) {
    // 丢弃 reply sender 即可让命令循环执行真实 waiter 回复；oneshot 回执无人接收不会 panic。
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let _ = core.try_send(CoreCommand::RespondHostKey {
        prompt_id: id.to_string(),
        accept,
        remember,
        reply: tx,
    });
}

pub fn reply_auth(core: &CoreHandle, id: &str, reply_to_auth: AuthReply) {
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let _ = core.try_send(CoreCommand::RespondAuth {
        prompt_id: id.to_string(),
        reply_to_auth,
        reply: tx,
    });
}

fn make_once_closed(closed_cb: ClosedCallback) -> ClosedCallback {
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    Arc::new(move |confirmed, window, cx| {
        if !done.swap(true, std::sync::atomic::Ordering::SeqCst) {
            closed_cb(confirmed, window, cx);
        }
    })
}

pub fn present_queued_prompt(
    item: crate::dialogs::QueuedPrompt,
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    window: &mut Window,
    cx: &mut App,
    closed_cb: ClosedCallback,
) -> DialogId {
    let closed = make_once_closed(closed_cb);
    match item {
        crate::dialogs::QueuedPrompt::HostKey { data, .. } => {
            open_hostkey_dialog(core, theme, dark, data, window, cx, closed)
        }
        crate::dialogs::QueuedPrompt::Kbd { data, .. } => {
            open_kbd_dialog(core, theme, dark, data, window, cx, closed)
        }
        crate::dialogs::QueuedPrompt::Passphrase {
            id,
            prompt,
            key_id,
            passphrase_id,
            root,
            ..
        } => {
            let has_bound = passphrase_id.is_some();
            let key_id = passphrase_id
                .map(|id| format!("cred:{id}"))
                .unwrap_or(key_id);
            open_passphrase_dialog(
                core,
                theme,
                dark,
                PassphrasePromptData {
                    id,
                    prompt,
                    key_id,
                    root: root.unwrap_or_else(crate::resolve_data_dir),
                    already_bound: has_bound,
                },
                window,
                cx,
                closed,
            )
        }
        crate::dialogs::QueuedPrompt::TmuxPick {
            target_name,
            sessions,
            tx,
            ..
        } => open_tmux_pick_dialog(
            theme,
            dark,
            TmuxPickDialogData {
                target_name,
                sessions,
                tx,
            },
            window,
            cx,
            closed,
        ),
    }
}

fn hostkey_cancel(
    core: &CoreHandle,
    id: &str,
    closed: &ClosedCallback,
    window: &mut Window,
    cx: &mut App,
) {
    reply_hostkey(core, id, false, false);
    closed(false, window, cx);
}

pub fn open_hostkey_dialog(
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    data: HostKeyDialogData,
    window: &mut Window,
    cx: &mut App,
    closed_cb: ClosedCallback,
) -> DialogId {
    let pal = theme.palette(dark).clone();
    let mono = theme.mono_font.clone();
    let closed = make_once_closed(closed_cb);
    let (core_cancel, id_cancel) = (core.clone(), data.id.clone());
    let (core_close, id_close) = (core.clone(), data.id.clone());
    let (core_once, id_once) = (core.clone(), data.id.clone());
    let (core_ok, id_ok) = (core.clone(), data.id.clone());
    let (cl_cancel, cl_close) = (closed.clone(), closed.clone());
    let (cl_once, cl_ok) = (closed.clone(), closed.clone());
    let (core_refuse, id_refuse, cl_refuse) = (core, data.id.clone(), closed);
    let data_for_body = data;

    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let pal_c = pal.clone();
        let mono_c = mono.clone();
        let data_for_body = data_for_body.clone();
        let (cc, ic, clc) = (core_cancel.clone(), id_cancel.clone(), cl_cancel.clone());
        let (ccl, icl, clcl) = (core_close.clone(), id_close.clone(), cl_close.clone());
        let (cr, ir, clr) = (core_refuse.clone(), id_refuse.clone(), cl_refuse.clone());
        let (co1, io1, clo1) = (core_once.clone(), id_once.clone(), cl_once.clone());
        let (co2, io2, clo2) = (core_ok.clone(), id_ok.clone(), cl_ok.clone());
        d.title(if data_for_body.changed {
            "主机密钥已变更（风险警告）"
        } else {
            "确认 SSH 主机密钥"
        })
        .w(px(520.))
        .centered()
        .overlay_closable(false)
        .keyboard(true)
        .on_cancel(move |_, window, cx| {
            hostkey_cancel(&cc, &ic, &clc, window, cx);
            true
        })
        .on_close(move |_, window, cx| {
            hostkey_cancel(&ccl, &icl, &clcl, window, cx);
        })
        .content(move |content: DialogContent, _window, _cx| {
            hostkey_body(content, &data_for_body, &pal_c, &mono_c)
        })
        .footer(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("hk-reject")
                        .label("拒绝连接")
                        .outline()
                        .on_click(move |_, window, cx| {
                            hostkey_cancel(&cr, &ir, &clr, window, cx);
                            window.close_dialog(cx);
                        }),
                )
                .child(
                    Button::new("hk-accept-once")
                        .label("仅本次信任")
                        .outline()
                        .on_click(move |_, window, cx| {
                            reply_hostkey(&co1, &io1, true, false);
                            clo1(true, window, cx);
                            window.close_dialog(cx);
                        }),
                )
                .child(
                    Button::new("hk-accept-remember")
                        .label("信任并记住")
                        .primary()
                        .on_click(move |_, window, cx| {
                            reply_hostkey(&co2, &io2, true, true);
                            clo2(true, window, cx);
                            window.close_dialog(cx);
                        }),
                ),
        )
    })
}

fn hostkey_body(
    content: DialogContent,
    data: &HostKeyDialogData,
    pal: &rus_term_view_logic::Palette,
    mono: &str,
) -> DialogContent {
    let HostKeyDialogData {
        host,
        port,
        fingerprint,
        algorithm,
        changed,
        ..
    } = data;
    let mut c = content
        .child(info_row(
            "服务器".into(),
            format!("{host}:{port}"),
            color(&pal.ink2),
            mono,
        ))
        .child(info_row(
            "密钥算法".into(),
            algorithm.to_string(),
            color(&pal.ink2),
            mono,
        ))
        .child(info_row(
            "SHA256 指纹".into(),
            fingerprint.to_string(),
            color(&pal.ink),
            mono,
        ));
    if *changed {
        c = c.child(
            div()
                .mt(px(6.))
                .p(px(8.))
                .rounded(px(4.))
                .bg(color(&pal.hover))
                .text_xs()
                .text_color(color(&pal.danger))
                .child("警告：该主机密钥与 known_hosts 中已保存的不一致，请核实后再信任！"),
        );
    }
    c
}

fn info_row(
    label: String,
    value: String,
    label_color: gpui_kit::Hsla,
    mono: &str,
) -> impl IntoElement {
    div()
        .mb(px(6.))
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(label_color).child(label))
        .child(div().text_sm().font_family(mono.to_string()).child(value))
}

fn kbd_cancel(
    core: &CoreHandle,
    id: &str,
    closed: &ClosedCallback,
    window: &mut Window,
    cx: &mut App,
) {
    reply_auth(core, id, AuthReply::Kbd(None));
    closed(false, window, cx);
}

pub fn open_kbd_dialog(
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    data: KbdDialogData,
    window: &mut Window,
    cx: &mut App,
    closed_cb: ClosedCallback,
) -> DialogId {
    let KbdDialogData {
        id,
        name,
        instructions,
        prompts,
    } = data;
    let pal = theme.palette(dark).clone();
    let fields: Vec<(Entity<InputState>, String)> = prompts
        .into_iter()
        .map(|(label, masked)| {
            let ph = label.clone();
            let entity = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(ph);
                if masked {
                    s = s.masked(true);
                }
                s
            });
            (entity, label)
        })
        .collect();
    let title = if name.is_empty() {
        "二次认证".into()
    } else {
        name
    };
    let closed = make_once_closed(closed_cb);
    let (cc, ic, clc) = (core.clone(), id.clone(), closed.clone());
    let (ccl, icl, clcl) = (core.clone(), id.clone(), closed.clone());
    let (cr, ir, clr) = (core.clone(), id.clone(), closed.clone());
    let (co, io, clo) = (core, id, closed);
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let fields_ok = fields.clone();
        let fields_body = fields.clone();
        let pal_b = pal.clone();
        let instr = instructions.clone();
        let title_c = title.clone();
        let (cc2, ic2, clc2) = (cc.clone(), ic.clone(), clc.clone());
        let (ccl2, icl2, clcl2) = (ccl.clone(), icl.clone(), clcl.clone());
        let (cr2, ir2, clr2) = (cr.clone(), ir.clone(), clr.clone());
        let (co2, io2, clo2) = (co.clone(), io.clone(), clo.clone());
        let (co3, io3, clo3) = (co.clone(), io.clone(), clo.clone());
        let fields_enter = fields.clone();
        d.title(title_c)
            .w(px(480.))
            .centered()
            .overlay_closable(false)
            .keyboard(true)
            // Enter 触发 Dialog 的 Confirm：必须按「确定」提交，而不是落入 on_close 当成取消。
            .on_ok(move |_, window, cx| {
                let answers: Vec<String> = fields_enter
                    .iter()
                    .map(|(e, _)| e.read(cx).value().to_string())
                    .collect();
                reply_auth(&co3, &io3, AuthReply::Kbd(Some(answers)));
                clo3(true, window, cx);
                true
            })
            .on_cancel(move |_, window, cx| {
                kbd_cancel(&cc2, &ic2, &clc2, window, cx);
                true
            })
            .on_close(move |_, window, cx| {
                kbd_cancel(&ccl2, &icl2, &clcl2, window, cx);
            })
            .content(move |content: DialogContent, _window, _cx| {
                kbd_body(content, &instr, &fields_body, &pal_b)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("kbd-cancel").label("取消").outline().on_click(
                        move |_, window, cx| {
                            kbd_cancel(&cr2, &ir2, &clr2, window, cx);
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("kbd-ok").label("确定").primary().on_click(
                        move |_, window, cx| {
                            let answers: Vec<String> = fields_ok
                                .iter()
                                .map(|(e, _)| e.read(cx).value().to_string())
                                .collect();
                            reply_auth(&co2, &io2, AuthReply::Kbd(Some(answers)));
                            clo2(true, window, cx);
                            window.close_dialog(cx);
                        },
                    )),
            )
    })
}

fn kbd_body(
    mut content: DialogContent,
    instructions: &str,
    fields: &[(Entity<InputState>, String)],
    pal: &rus_term_view_logic::Palette,
) -> DialogContent {
    if !instructions.is_empty() {
        content = content.child(
            div()
                .mb(px(8.))
                .text_xs()
                .text_color(color(&pal.ink2))
                .child(instructions.to_string()),
        );
    }
    for (entity, label) in fields {
        content = content.child(
            div()
                .mb(px(8.))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(color(&pal.ink))
                        .child(label.clone()),
                )
                .child(Input::new(entity)),
        );
    }
    content
}

pub struct PassphrasePromptData {
    pub id: String,
    pub prompt: String,
    pub key_id: String,
    pub root: std::path::PathBuf,
    pub already_bound: bool,
}

pub fn open_passphrase_dialog(
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    data: PassphrasePromptData,
    window: &mut Window,
    cx: &mut App,
    closed_cb: ClosedCallback,
) -> DialogId {
    let PassphrasePromptData {
        id,
        prompt,
        key_id,
        root,
        already_bound,
    } = data;
    let already_saved = already_bound;
    let pal = theme.palette(dark).clone();
    let field = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("输入私钥口令")
            .masked(true)
    });
    // 默认不勾选持久化保存：错误口令若自动入库会被后续重试反复静默重发。
    let save_choice = std::rc::Rc::new(std::cell::Cell::new(false));
    let closed = make_once_closed(closed_cb);
    let (cc, ic, clc) = (core.clone(), id.clone(), closed.clone());
    let (ccl, icl, clcl) = (core.clone(), id.clone(), closed.clone());
    let (cr, ir, clr) = (core.clone(), id.clone(), closed.clone());
    let (co, io, clo) = (core, id, closed);
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let f_ok = field.clone();
        let f_body = field.clone();
        let pal_b = pal.clone();
        let prompt_c = prompt.clone();
        let (cc2, ic2, clc2) = (cc.clone(), ic.clone(), clc.clone());
        let (ccl2, icl2, clcl2) = (ccl.clone(), icl.clone(), clcl.clone());
        let (cr2, ir2, clr2) = (cr.clone(), ir.clone(), clr.clone());
        let (co2, io2, clo2) = (co.clone(), io.clone(), clo.clone());
        let choice_b = save_choice.clone();
        let choice_o = save_choice.clone();
        let kid_b = key_id.clone();
        let root_for_save = root.clone();
        let (co3, io3, clo3) = (co.clone(), io.clone(), clo.clone());
        let (f_enter, choice_e, kid_e, root_e) = (
            field.clone(),
            save_choice.clone(),
            key_id.clone(),
            root.clone(),
        );
        d.title("私钥已加密")
            .w(px(460.))
            .centered()
            .overlay_closable(false)
            .keyboard(true)
            // Enter 触发 Confirm：与「解锁并连接」按钮同一提交逻辑，避免被当成取消。
            .on_ok(move |_, window, cx| {
                let pass = f_enter.read(cx).value().to_string();
                if !pass.is_empty() && choice_e.get() {
                    crate::dialogs::save_passphrase_hint_for_key(&kid_e, &pass, &root_e);
                }
                reply_auth(&co3, &io3, AuthReply::Passphrase(Some(pass)));
                clo3(true, window, cx);
                true
            })
            .on_cancel(move |_, window, cx| {
                reply_auth(&cc2, &ic2, AuthReply::Passphrase(None));
                clc2(false, window, cx);
                true
            })
            .on_close(move |_, window, cx| {
                reply_auth(&ccl2, &icl2, AuthReply::Passphrase(None));
                clcl2(false, window, cx);
            })
            .content(move |content: DialogContent, _window, _cx| {
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(color(&pal_b.ink2))
                            .child(prompt_c.clone()),
                    )
                    .child(Input::new(&f_body).mask_toggle());
                if !already_saved {
                    let sc = choice_b.clone();
                    col = col.child(
                        gpui_kit::component::checkbox::Checkbox::new("save-passphrase")
                            .label("同时加密保存到原生凭据库")
                            .checked(sc.get())
                            .on_click(move |val, _, _cx| {
                                sc.set(*val);
                            }),
                    );
                }
                content.child(col)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("pass-cancel").label("取消").outline().on_click(
                        move |_, window, cx| {
                            reply_auth(&cr2, &ir2, AuthReply::Passphrase(None));
                            clr2(false, window, cx);
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("pass-ok")
                            .label("解锁并连接")
                            .primary()
                            .on_click(move |_, window, cx| {
                                let pass = f_ok.read(cx).value().to_string();
                                if !pass.is_empty() && choice_o.get() {
                                    crate::dialogs::save_passphrase_hint_for_key(
                                        &kid_b,
                                        &pass,
                                        &root_for_save,
                                    );
                                }
                                reply_auth(&co2, &io2, AuthReply::Passphrase(Some(pass)));
                                clo2(true, window, cx);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    })
}

struct TmuxPickShared {
    chosen: Mutex<Option<Option<String>>>,
    tx_slot: Mutex<Option<tokio::sync::oneshot::Sender<Option<String>>>>,
}

impl TmuxPickShared {
    fn take_result(&self) -> Option<String> {
        self.chosen.lock().ok().and_then(|mut g| g.take()).flatten()
    }

    fn send_result(&self) {
        let result = self.take_result();
        if let Ok(mut g) = self.tx_slot.lock()
            && let Some(tx) = g.take()
        {
            let _ = tx.send(result);
        }
    }
}

/// tmux 会话选择弹窗：`None` 取消接回；`Some("")` 新建目标会话；`Some(name)` 接回所选会话。
pub struct TmuxPickDialogData {
    pub target_name: String,
    pub sessions: Vec<TmuxSessionEntry>,
    pub tx: tokio::sync::oneshot::Sender<Option<String>>,
}

pub fn open_tmux_pick_dialog(
    theme: &AppTheme,
    dark: bool,
    data: TmuxPickDialogData,
    window: &mut Window,
    cx: &mut App,
    closed_cb: ClosedCallback,
) -> DialogId {
    let TmuxPickDialogData {
        target_name,
        sessions,
        tx,
    } = data;
    let pal = theme.palette(dark).clone();
    let shared = Arc::new(TmuxPickShared {
        chosen: Mutex::new(None),
        tx_slot: Mutex::new(Some(tx)),
    });
    let closed = make_once_closed(closed_cb);
    let title = format!("选择 tmux 会话（目标 {target_name}）");
    let new_label = format!("新建 {target_name}");
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let sh_cancel = shared.clone();
        let sh_new = shared.clone();
        let sh_close = shared.clone();
        let sh_esc = shared.clone();
        let cl_cancel = closed.clone();
        let cl_new = closed.clone();
        let cl_close = closed.clone();
        let cl_esc = closed.clone();
        let sessions_body = sessions.clone();
        let pal_b = pal.clone();
        let shared_body = shared.clone();
        let closed_body = closed.clone();
        d.title(title.clone())
            .w(px(520.))
            .centered()
            .overlay_closable(false)
            .keyboard(true)
            .close_button(true)
            .on_cancel(move |_, window, cx| {
                sh_esc.send_result();
                cl_esc(false, window, cx);
                true
            })
            .on_close(move |_, window, cx| {
                sh_close.send_result();
                cl_close(false, window, cx);
            })
            .content(move |content: DialogContent, _window, _cx| {
                tmux_pick_body(content, &pal_b, &sessions_body, &shared_body, &closed_body)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("tmux-pick-cancel")
                            .label("留在普通 Shell")
                            .outline()
                            .on_click(move |_, window, cx| {
                                sh_cancel.send_result();
                                cl_cancel(false, window, cx);
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("tmux-pick-new")
                            .label(new_label.clone())
                            .primary()
                            .on_click(move |_, window, cx| {
                                if let Ok(mut g) = sh_new.chosen.lock() {
                                    *g = Some(Some(String::new()));
                                }
                                sh_new.send_result();
                                cl_new(true, window, cx);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    })
}

fn tmux_pick_body(
    mut content: DialogContent,
    pal: &rus_term_view_logic::Palette,
    sessions: &[TmuxSessionEntry],
    shared: &Arc<TmuxPickShared>,
    closed: &ClosedCallback,
) -> DialogContent {
    content = content.child(
        div()
            .mb(px(8.))
            .text_xs()
            .text_color(color(&pal.ink2))
            .child("远端存在其他 tmux 会话，选择要接回的会话，或新建当前目标会话。"),
    );
    for (idx, entry) in sessions.iter().enumerate() {
        let label = format!(
            "{}  ·  {} 窗口  ·  {}",
            entry.name,
            entry.windows,
            if entry.attached > 0 {
                format!("已连接 {}", entry.attached)
            } else {
                "未连接".into()
            }
        );
        let name_pick = entry.name.clone();
        let sh = shared.clone();
        let cl = closed.clone();
        content = content.child(
            div()
                .id(("tmux-pick-row", idx))
                .mb(px(6.))
                .p(px(8.))
                .rounded(px(4.))
                .border_1()
                .border_color(color(&pal.stroke))
                .hover(|s| s.bg(color(&pal.hover)))
                .cursor_pointer()
                .child(label)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if let Ok(mut g) = sh.chosen.lock() {
                        *g = Some(Some(name_pick.clone()));
                    }
                    sh.send_result();
                    cl(true, window, cx);
                    window.close_dialog(cx);
                }),
        );
    }
    content
}
