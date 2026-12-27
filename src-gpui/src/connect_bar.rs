//! 原生连接栏：主机 / 端口 / 用户 / 认证方式（密码、私钥、Agent、自动）与连接按钮。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use rus_term_core::auth::AuthParams;
use rus_term_core::types::PtyOpenParams;

use crate::theme::{AppTheme, color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    Password,
    PrivateKey,
    Agent,
    Auto,
}

impl AuthMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Password => "密码",
            Self::PrivateKey => "私钥",
            Self::Agent => "Agent",
            Self::Auto => "自动",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Password => Self::PrivateKey,
            Self::PrivateKey => Self::Agent,
            Self::Agent => Self::Auto,
            Self::Auto => Self::Password,
        }
    }
}

/// 连接栏持久化的输入状态（仅在创建时构建一次，避免重建丢失 IME / 光标）。
pub struct ConnectBarState {
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub secret: Entity<InputState>,
    pub auth_mode: AuthMode,
}

impl ConnectBarState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            host: new_input("127.0.0.1", false, window, cx),
            port: new_input("22", false, window, cx),
            username: new_input("root", false, window, cx),
            secret: new_input("", true, window, cx),
            auth_mode: AuthMode::Password,
        }
    }
}

fn new_input(default: &str, masked: bool, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder(default);
        if masked {
            state = state.masked(true);
        }
        if !default.is_empty() {
            state.set_value(default, window, cx);
        }
        state
    })
}

impl ConnectBarState {
    pub fn port_value(&self, cx: &App) -> u16 {
        self.port
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .ok()
            .unwrap_or(22)
    }

    pub fn host_value(&self, cx: &App) -> String {
        self.host.read(cx).value().trim().to_string()
    }

    pub fn build_pty_params(
        &self,
        cols: u32,
        rows: u32,
        cx: &App,
    ) -> Result<PtyOpenParams, String> {
        let host = self.host_value(cx);
        if host.is_empty() {
            return Err("请填写主机地址".into());
        }
        let username = self.username.read(cx).value().trim().to_string();
        let secret = self.secret.read(cx).value().to_string();
        let auth = match self.auth_mode {
            AuthMode::Password => AuthParams::password { password: secret },
            AuthMode::PrivateKey => {
                let path = secret.trim().to_string();
                if path.is_empty() {
                    return Err("请填写私钥文件路径".into());
                }
                AuthParams::Key {
                    private_key: None,
                    private_key_path: Some(path),
                    passphrase: None,
                }
            }
            AuthMode::Agent => AuthParams::Agent { fingerprint: None },
            AuthMode::Auto => AuthParams::Auto,
        };
        Ok(PtyOpenParams {
            connection_id: None,
            host,
            port: Some(self.port_value(cx)),
            username: if username.is_empty() {
                None
            } else {
                Some(username)
            },
            auth: Some(auth),
            use_ssh_config: true,
            keepalive_secs: 30,
            proxy_jump: None,
            cols: cols.max(20),
            rows: rows.max(4),
            term: "xterm-256color".into(),
        })
    }

    pub fn render_bar(
        &self,
        theme: &AppTheme,
        dark: bool,
        connecting: bool,
        connected: bool,
        cx: &Context<crate::app::TerminalAppView>,
    ) -> impl IntoElement + use<> {
        let pal = theme.palette(dark);
        let mono = theme.mono_font.clone();
        let ink = color(&pal.ink);
        let ink2 = color(&pal.ink2);
        let bar_bg = color(&pal.layer_strong);
        let button = Button::new("connect-submit")
            .label(if connecting {
                "连接中…"
            } else if connected {
                "断开 / 重连"
            } else {
                "连接"
            })
            .primary()
            .compact();

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px(px(14.))
            .py(px(10.))
            .bg(bar_bg)
            .border_b_1()
            .border_color(color(&pal.stroke))
            .text_color(ink)
            .text_sm()
            .child(labeled_field(
                "主机",
                Input::new(&self.host).w(px(210.)),
                ink2,
            ))
            .child(labeled_field(
                "端口",
                Input::new(&self.port).w(px(76.)).font_family(mono.clone()),
                ink2,
            ))
            .child(labeled_field(
                "用户",
                Input::new(&self.username)
                    .w(px(130.))
                    .font_family(mono.clone()),
                ink2,
            ))
            .child(
                Button::new("auth-mode-toggle")
                    .label(format!("认证：{}", self.auth_mode.label()))
                    .compact()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.connect_bar.update(cx, |bar, cx| {
                            bar.auth_mode = bar.auth_mode.next();
                            let is_key = bar.auth_mode == AuthMode::PrivateKey;
                            bar.secret.update(cx, |state, cx| {
                                state.set_value("", window, cx);
                                state.set_placeholder(
                                    if is_key {
                                        "私钥文件路径"
                                    } else {
                                        "密码"
                                    },
                                    window,
                                    cx,
                                );
                                state.set_masked(!is_key, window, cx);
                            });
                        });
                        cx.notify();
                    })),
            )
            .child(labeled_field(
                if self.auth_mode == AuthMode::PrivateKey {
                    "私钥路径"
                } else {
                    "密码"
                },
                Input::new(&self.secret)
                    .w(px(210.))
                    .font_family(mono.clone())
                    .mask_toggle()
                    .bordered(true),
                ink2,
            ))
            .child(div().w(px(4.)))
            .child(button.on_click(cx.listener(|this, _, window, cx| {
                this.toggle_connect_or_disconnect(window, cx);
            })))
            .child(
                div()
                    .text_xs()
                    .text_color(ink2)
                    .font_weight(FontWeight::NORMAL)
                    .child("快捷键：Ctrl+Shift+C/V 复制粘贴 · Shift+滚轮 本地选择"),
            )
    }
}

fn labeled_field(
    label: impl Into<SharedString>,
    input: gpui_kit::component::input::Input,
    label_color: gpui_kit::Hsla,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().text_xs().text_color(label_color).child(label.into()))
        .child(input)
}
