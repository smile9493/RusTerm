//! SSH 认证与主机密钥确认弹窗：基于 `gpui-component` 模态对话框，经 `CoreCommand` 回填结果。

use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Dialog, DialogContent};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext, Entity, FontWeight, Hsla, IntoElement, ParentElement, Styled, Window, div, px,
};
use rus_term_core::types::AuthReply;
use rus_term_core::{CoreCommand, CoreHandle};

use crate::theme::{AppTheme, color};

/// 主机密钥确认弹窗数据。
pub struct HostKeyDialogData {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub algorithm: String,
    pub changed: bool,
}

/// keyboard-interactive 弹窗数据。
pub struct KbdDialogData {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<(String, bool)>,
}

/// 打开主机密钥确认弹窗：展示算法与 SHA256 指纹，支持接受/拒绝与记住写入 `known_hosts`。
pub fn open_hostkey_dialog(
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    data: HostKeyDialogData,
    window: &mut Window,
    cx: &mut App,
) {
    let HostKeyDialogData {
        id,
        host,
        port,
        fingerprint,
        algorithm,
        changed,
    } = data;
    let pal = theme.palette(dark).clone();
    let mono = theme.mono_font.clone();
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let prompt_id_refuse = id.clone();
        let prompt_id_once = id.clone();
        let prompt_id_ok = id.clone();
        let core_refuse = core.clone();
        let core_once = core.clone();
        let core_ok = core.clone();
        d.title(if changed {
            "主机密钥已变更（风险警告）"
        } else {
            "确认 SSH 主机密钥"
        })
        .w(px(520.))
        .overlay_closable(false)
        .content({
            let host = host.clone();
            let fingerprint = fingerprint.clone();
            let algorithm = algorithm.clone();
            let pal = pal.clone();
            let mono = mono.clone();
            move |content: DialogContent, _window, _cx| {
                let mut c = content
                    .child(info_row(
                        "服务器".into(),
                        format!("{host}:{port}"),
                        color(&pal.ink2),
                        &mono,
                    ))
                    .child(info_row(
                        "密钥算法".into(),
                        algorithm.clone(),
                        color(&pal.ink2),
                        &mono,
                    ))
                    .child(info_row(
                        "SHA256 指纹".into(),
                        fingerprint.clone(),
                        color(&pal.ink),
                        &mono,
                    ));
                if changed {
                    c = c.child(
                        div()
                            .mt(px(6.))
                            .p(px(8.))
                            .rounded(px(4.))
                            .bg(color(&pal.hover))
                            .text_xs()
                            .text_color(color(&pal.danger))
                            .child(
                                "警告：该主机密钥与 known_hosts 中已保存的不一致，请核实后再信任！",
                            ),
                    );
                }
                c
            }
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
                            send_hostkey(&core_refuse, &prompt_id_refuse, false, false);
                            window.close_dialog(cx);
                        }),
                )
                .child(
                    Button::new("hk-accept-once")
                        .label("仅本次信任")
                        .outline()
                        .on_click(move |_, window, cx| {
                            send_hostkey(&core_once, &prompt_id_once, true, false);
                            window.close_dialog(cx);
                        }),
                )
                .child(
                    Button::new("hk-accept-remember")
                        .label("信任并记住")
                        .primary()
                        .on_click(move |_, window, cx| {
                            send_hostkey(&core_ok, &prompt_id_ok, true, true);
                            window.close_dialog(cx);
                        }),
                ),
        )
    });
}

/// 打开 keyboard-interactive 多轮问答弹窗（2FA / 动态口令）。
pub fn open_kbd_dialog(
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    data: KbdDialogData,
    window: &mut Window,
    cx: &mut App,
) {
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
            let label_for_state = label.clone();
            let entity = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(label_for_state);
                if masked {
                    s = s.masked(true);
                }
                s
            });
            (entity, label)
        })
        .collect();
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let title = if name.is_empty() {
            "二次认证".to_string()
        } else {
            name.clone()
        };
        let id_cancel = id.clone();
        let id_ok = id.clone();
        let core_cancel = core.clone();
        let core_ok = core.clone();
        d.title(title)
            .w(px(480.))
            .overlay_closable(false)
            .content({
                let instructions = instructions.clone();
                let fields = fields.clone();
                let pal = pal.clone();
                move |content: DialogContent, _window, _cx| {
                    let mut c = content;
                    if !instructions.is_empty() {
                        c = c.child(
                            div()
                                .mb(px(8.))
                                .text_xs()
                                .text_color(color(&pal.ink2))
                                .child(instructions.clone()),
                        );
                    }
                    for (entity, label) in &fields {
                        c = c.child(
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
                    c
                }
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("kbd-cancel").label("取消").outline().on_click(
                        move |_, window, cx| {
                            send_auth_reply(&core_cancel, &id_cancel, AuthReply::Kbd(None));
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("kbd-ok").label("确定").primary().on_click({
                        let fields = fields.clone();
                        move |_, window, cx| {
                            let answers: Vec<String> = fields
                                .iter()
                                .map(|(e, _)| e.read(cx).value().to_string())
                                .collect();
                            send_auth_reply(&core_ok, &id_ok, AuthReply::Kbd(Some(answers)));
                            window.close_dialog(cx);
                        }
                    })),
            )
    });
}

/// 打开加密私钥口令输入弹窗。
pub fn open_passphrase_dialog(
    core: CoreHandle,
    theme: &AppTheme,
    dark: bool,
    id: String,
    prompt: String,
    window: &mut Window,
    cx: &mut App,
) {
    let pal = theme.palette(dark).clone();
    let field = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("输入私钥口令")
            .masked(true)
    });
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let id_cancel = id.clone();
        let id_ok = id.clone();
        let core_cancel = core.clone();
        let core_ok = core.clone();
        d.title("私钥已加密")
            .w(px(460.))
            .overlay_closable(false)
            .content({
                let prompt = prompt.clone();
                let field = field.clone();
                let pal = pal.clone();
                move |content: DialogContent, _window, _cx| {
                    content.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(color(&pal.ink2))
                                    .child(prompt.clone()),
                            )
                            .child(Input::new(&field).mask_toggle()),
                    )
                }
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("pass-cancel").label("取消").outline().on_click(
                        move |_, window, cx| {
                            send_auth_reply(&core_cancel, &id_cancel, AuthReply::Passphrase(None));
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("pass-ok")
                            .label("解锁并连接")
                            .primary()
                            .on_click({
                                let field = field.clone();
                                move |_, window, cx| {
                                    let pass = field.read(cx).value().to_string();
                                    send_auth_reply(
                                        &core_ok,
                                        &id_ok,
                                        AuthReply::Passphrase(Some(pass)),
                                    );
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
    });
}

fn info_row(label: String, value: String, fg: Hsla, mono: &str) -> impl IntoElement + use<> {
    let mono = mono.to_string();
    div()
        .mb(px(6.))
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(fg).child(label))
        .child(
            div()
                .font_family(mono)
                .text_sm()
                .text_color(fg)
                .font_weight(FontWeight::MEDIUM)
                .child(value),
        )
}

fn send_hostkey(core: &CoreHandle, id: &str, accept: bool, remember: bool) {
    let _ = core.try_send(CoreCommand::RespondHostKey {
        prompt_id: id.to_string(),
        accept,
        remember,
        reply: tokio::sync::oneshot::channel().0,
    });
}

fn send_auth_reply(core: &CoreHandle, id: &str, reply_to_auth: AuthReply) {
    let _ = core.try_send(CoreCommand::RespondAuth {
        prompt_id: id.to_string(),
        reply_to_auth,
        reply: tokio::sync::oneshot::channel().0,
    });
}
