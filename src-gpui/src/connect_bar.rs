//! 顶部快速连接栏：主机 / 端口 / 用户 / 认证方式输入，每次提交打开一个新标签。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile};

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

    pub fn to_auth_kind(self) -> AuthKind {
        match self {
            Self::Password => AuthKind::Password,
            Self::PrivateKey => AuthKind::Key,
            Self::Agent => AuthKind::Agent,
            Self::Auto => AuthKind::Auto,
        }
    }
}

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
            host: new_input("", false, "主机名或 IP（如 192.0.2.10）", window, cx),
            port: new_input("", false, "22", window, cx),
            username: new_input("", false, "用户名", window, cx),
            secret: new_input("", true, "密码", window, cx),
            auth_mode: AuthMode::Password,
        }
    }

    pub fn port_value(&self, cx: &App) -> u16 {
        self.port
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(22)
    }

    pub fn host_value(&self, cx: &App) -> String {
        self.host.read(cx).value().trim().to_string()
    }

    pub fn secret_value(&self, cx: &App) -> String {
        self.secret.read(cx).value().to_string()
    }

    /// 将快速连接输入转为临时 `ConnectionProfile`（不入库），密码仅随本次标签内存传递。
    pub fn build_profile(&self, cx: &App) -> Result<(ConnectionProfile, Option<String>), String> {
        let host = self.host_value(cx);
        if host.is_empty() {
            return Err("请填写主机地址".into());
        }
        let secret = self.secret_value(cx);
        let private_key_path = if self.auth_mode == AuthMode::PrivateKey {
            if secret.trim().is_empty() {
                return Err("请填写私钥文件路径".into());
            }
            Some(secret.trim().to_string())
        } else {
            None
        };
        let password =
            (self.auth_mode == AuthMode::Password && !secret.is_empty()).then_some(secret);
        let username = non_empty(&self.username.read(cx).value());
        let name = username
            .as_ref()
            .map(|u| format!("{u}@{host}"))
            .unwrap_or_else(|| host.clone());
        let port = self.port_value(cx);
        let profile = ConnectionProfile {
            id: Some(rus_term_view_logic::model::new_uuid_v4()),
            name,
            host,
            port: if port == 22 { None } else { Some(port) },
            username,
            auth_kind: self.auth_mode.to_auth_kind(),
            private_key_path,
            proxy_jump: None,
            tunnels: Vec::new(),
            group: Some("快速连接".into()),
            startup_command: None,
            tmux_mode: Default::default(),
            tmux_session: None,
            tmux_mouse: true,
            country_code: None,
            tags: Vec::new(),
            env_level: None,
        };
        Ok((profile, password))
    }

    pub fn render_bar(
        &self,
        theme: &AppTheme,
        dark: bool,
        connecting: bool,
        on_toggle_auth: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
        on_submit: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> gpui_kit::AnyElement {
        let pal = theme.palette(dark);
        let mono = theme.mono_font.clone();
        let ink2 = color(&pal.ink2);
        let bar_bg = color(&pal.layer_strong);
        let button = Button::new("connect-submit")
            .label(if connecting {
                "新建标签中…"
            } else {
                "新建标签连接"
            })
            .primary()
            .compact();
        let auth_label = format!("认证：{}", self.auth_mode.label());
        let secret_label = if self.auth_mode == AuthMode::PrivateKey {
            "私钥路径"
        } else {
            "密码"
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px(px(14.))
            .py(px(8.))
            .bg(bar_bg)
            .border_b_1()
            .border_color(color(&pal.stroke))
            .text_color(color(&pal.ink))
            .text_sm()
            .child(labeled_field(
                "主机",
                Input::new(&self.host).w(px(200.)),
                ink2,
            ))
            .child(labeled_field(
                "端口",
                Input::new(&self.port).w(px(68.)).font_family(mono.clone()),
                ink2,
            ))
            .child(labeled_field(
                "用户",
                Input::new(&self.username)
                    .w(px(118.))
                    .font_family(mono.clone()),
                ink2,
            ))
            .child(
                Button::new("auth-mode-toggle")
                    .label(auth_label)
                    .compact()
                    .on_click(on_toggle_auth),
            )
            .child(labeled_field(
                secret_label,
                Input::new(&self.secret)
                    .w(px(180.))
                    .font_family(mono)
                    .mask_toggle()
                    .bordered(true),
                ink2,
            ))
            .child(button.on_click(on_submit))
            .child(
                div()
                    .text_xs()
                    .text_color(ink2)
                    .font_weight(FontWeight::NORMAL)
                    .child("Ctrl+Shift+D/E 分屏 · Alt+方向键 切换 · Alt+Enter 最大化"),
            )
            .into_any_element()
    }

    pub fn cycle_auth_mode(&mut self, window: &mut Window, cx: &mut App) {
        self.auth_mode = self.auth_mode.next();
        let is_key = self.auth_mode == AuthMode::PrivateKey;
        self.secret.update(cx, |state, cx| {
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
    }
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn new_input(
    default: &str,
    masked: bool,
    placeholder: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder(placeholder.to_string());
        if masked {
            state = state.masked(true);
        }
        if !default.is_empty() {
            state.set_value(default, window, cx);
        }
        state
    })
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
