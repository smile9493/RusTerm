//! 连接编辑弹窗、通用确认弹窗、内存密码输入弹窗与标签重命名弹窗。

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Dialog, DialogContent};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{App, AppContext, Entity, IntoElement, ParentElement, Styled, Window, div, px};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile, EnvLevel, TmuxMode, new_uuid_v4};

use crate::theme::{AppTheme, color};

/// 连接保存后的凭据引用变更（由 `ShellView` 写入 `connections.json` raw 字段）。
#[derive(Clone, Default)]
pub struct ProfileSecretBinding {
    pub secret_id: Option<String>,
    pub passphrase_id: Option<String>,
    pub private_key_id: Option<String>,
    pub clear_secret: bool,
    pub clear_passphrase: bool,
    pub clear_key: bool,
    pub save_new_password: Option<String>,
    pub save_new_passphrase: Option<String>,
}

pub type ProfileWithRefsSavedCallback =
    Arc<dyn Fn(ConnectionProfile, ProfileSecretBinding, &mut App) + Send + Sync>;

pub struct ProfileEditorFields {
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub private_key: Entity<InputState>,
    pub proxy_jump: Entity<InputState>,
    pub group: Entity<InputState>,
    pub startup_command: Entity<InputState>,
    pub tmux_session: Entity<InputState>,
    pub country_code: Entity<InputState>,
    pub tags: Entity<InputState>,
    pub auth_kind: AuthKind,
    pub tmux_mode: TmuxMode,
    pub env_prod: bool,
    pub password: Entity<InputState>,
    pub passphrase: Entity<InputState>,
    pub secret_id: Option<String>,
    pub passphrase_id: Option<String>,
    pub private_key_id: Option<String>,
    pub save_password_to_vault: bool,
    pub save_passphrase_to_vault: bool,
}

impl ProfileEditorFields {
    pub fn new(existing: Option<&ConnectionProfile>, window: &mut Window, cx: &mut App) -> Self {
        let blank = ConnectionProfile {
            id: None,
            name: String::new(),
            host: "192.0.2.1".into(),
            port: Some(22),
            username: Some("root".into()),
            auth_kind: AuthKind::Auto,
            private_key_path: None,
            proxy_jump: None,
            tunnels: Vec::new(),
            group: None,
            startup_command: None,
            tmux_mode: TmuxMode::Off,
            tmux_session: None,
            tmux_mouse: true,
            country_code: None,
            tags: Vec::new(),
            env_level: None,
        };
        let p = existing.unwrap_or(&blank);
        Self {
            name: mk_input(p.name.clone(), "连接名称", false, window, cx),
            host: mk_input(
                p.host.clone(),
                "主机名或 IP（如 192.0.2.10）",
                false,
                window,
                cx,
            ),
            port: mk_input(
                p.port.map(|v| v.to_string()).unwrap_or_else(|| "22".into()),
                "22",
                false,
                window,
                cx,
            ),
            username: mk_input(
                p.username.clone().unwrap_or_default(),
                "用户名",
                false,
                window,
                cx,
            ),
            private_key: mk_input(
                p.private_key_path.clone().unwrap_or_default(),
                "私钥路径",
                false,
                window,
                cx,
            ),
            proxy_jump: mk_input(
                p.proxy_jump.clone().unwrap_or_default(),
                "如 user@jump-host",
                false,
                window,
                cx,
            ),
            group: mk_input(
                p.group.clone().unwrap_or_else(|| "默认分组".into()),
                "分组",
                false,
                window,
                cx,
            ),
            startup_command: mk_input(
                p.startup_command.clone().unwrap_or_default(),
                "启动后执行的命令",
                false,
                window,
                cx,
            ),
            tmux_session: mk_input(
                p.tmux_session.clone().unwrap_or_default(),
                "默认 rusterm",
                false,
                window,
                cx,
            ),
            country_code: mk_input(
                p.country_code.clone().unwrap_or_default(),
                "如 CN",
                false,
                window,
                cx,
            ),
            tags: mk_input(p.tags.join(","), "逗号分隔", false, window, cx),
            auth_kind: p.auth_kind,
            tmux_mode: p.tmux_mode,
            env_prod: p.env_level == Some(EnvLevel::Prod),
            password: mk_input(
                String::new(),
                "留空则使用已绑定的共享密码",
                true,
                window,
                cx,
            ),
            passphrase: mk_input(
                String::new(),
                "输入私钥口令，或绑定已存口令",
                true,
                window,
                cx,
            ),
            secret_id: None,
            passphrase_id: None,
            private_key_id: None,
            save_password_to_vault: true,
            save_passphrase_to_vault: true,
        }
    }

    pub fn build(
        &self,
        base: Option<&ConnectionProfile>,
        cx: &App,
    ) -> Result<(ConnectionProfile, Option<String>), String> {
        let host = self.host.read(cx).value().trim().to_string();
        if host.is_empty() {
            return Err("主机不能为空".into());
        }
        let port = self
            .port
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .unwrap_or(22);
        let name = non_empty_str(&self.name.read(cx).value()).unwrap_or_else(|| host.clone());
        let tmux_session = self.tmux_session.read(cx).value().trim().to_string();
        let tags = self
            .tags
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let cc = self
            .country_code
            .read(cx)
            .value()
            .trim()
            .to_ascii_uppercase();
        let profile = ConnectionProfile {
            id: base
                .and_then(|b| b.id.clone())
                .or_else(|| Some(new_uuid_v4())),
            name,
            host,
            port: (port != 22).then_some(port),
            username: non_empty_str(&self.username.read(cx).value()),
            auth_kind: self.auth_kind,
            private_key_path: non_empty_str(&self.private_key.read(cx).value()),
            proxy_jump: non_empty_str(&self.proxy_jump.read(cx).value()),
            tunnels: base.map(|b| b.tunnels.clone()).unwrap_or_default(),
            group: non_empty_str(&self.group.read(cx).value()),
            startup_command: non_empty_str(&self.startup_command.read(cx).value()),
            tmux_mode: self.tmux_mode,
            tmux_session: (!tmux_session.is_empty()).then_some(tmux_session),
            tmux_mouse: base.map(|b| b.tmux_mouse).unwrap_or(true),
            country_code: (cc.len() == 2).then_some(cc),
            tags,
            env_level: self.env_prod.then_some(EnvLevel::Prod),
        };
        let pass = self.password.read(cx).value().to_string();
        let pass_opt = (!pass.is_empty()).then_some(pass);
        profile
            .sanitized()
            .map(|p| (p, pass_opt))
            .ok_or_else(|| "连接参数无效".to_string())
    }
}

fn mk_input(
    val: String,
    ph: &str,
    masked: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    let placeholder = ph.to_string();
    cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder(placeholder);
        if masked {
            s = s.masked(true);
        }
        if !val.is_empty() {
            s.set_value(val, window, cx);
        }
        s
    })
}

fn non_empty_str(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn auth_kind_label(k: AuthKind) -> &'static str {
    match k {
        AuthKind::Password => "密码",
        AuthKind::Key => "私钥",
        AuthKind::Agent => "Agent",
        AuthKind::KeyboardInteractive => "2FA",
        AuthKind::Auto => "自动",
    }
}

fn next_auth_kind(k: AuthKind) -> AuthKind {
    match k {
        AuthKind::Auto => AuthKind::Password,
        AuthKind::Password => AuthKind::Key,
        AuthKind::Key => AuthKind::Agent,
        AuthKind::Agent => AuthKind::KeyboardInteractive,
        AuthKind::KeyboardInteractive => AuthKind::Auto,
    }
}

fn tmux_mode_label(m: TmuxMode) -> &'static str {
    match m {
        TmuxMode::Off => "off",
        TmuxMode::Auto => "auto",
        TmuxMode::Create => "create",
    }
}

fn next_tmux_mode(m: TmuxMode) -> TmuxMode {
    match m {
        TmuxMode::Off => TmuxMode::Auto,
        TmuxMode::Auto => TmuxMode::Create,
        TmuxMode::Create => TmuxMode::Off,
    }
}

pub struct ProfileEditorOptions {
    pub theme: AppTheme,
    pub dark: bool,
    pub existing: Option<ConnectionProfile>,
    pub has_secret_ref: bool,
}

pub struct ProfileEditorVaultData {
    pub credentials: Vec<rus_term_vault::CredentialSummary>,
    pub keys: Vec<rus_term_vault::KeyMeta>,
    pub initial_secret_id: Option<String>,
    pub initial_passphrase_id: Option<String>,
    pub initial_key_id: Option<String>,
    pub save_to_vault_default: bool,
    pub on_saved_refs: ProfileWithRefsSavedCallback,
}

pub fn open_profile_editor_with_vault(
    opts: ProfileEditorOptions,
    vault_data: ProfileEditorVaultData,
    window: &mut Window,
    cx: &mut App,
) {
    let pal = opts.theme.palette(opts.dark).clone();
    let fields = cx.new(|cx| {
        let mut f = ProfileEditorFields::new(opts.existing.as_ref(), window, cx);
        f.secret_id = vault_data.initial_secret_id.clone();
        f.passphrase_id = vault_data.initial_passphrase_id.clone();
        f.private_key_id = vault_data.initial_key_id.clone();
        f.save_password_to_vault = vault_data.save_to_vault_default;
        f.save_passphrase_to_vault = vault_data.save_to_vault_default;
        f
    });
    let base = opts.existing.clone();
    let vault_data = Arc::new(vault_data);
    let hint_text = opts
        .has_secret_ref
        .then(|| "该连接已关联保管库凭据：连接、分屏与重连会自动读取已保存秘密。".to_string());
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let error_slot = Arc::new(Mutex::new(None::<String>));
        let err_body = error_slot.clone();
        let f_body = fields.clone();
        let base_for_submit = base.clone();
        let vd_for_submit = vault_data.clone();
        let fields_for_cb = fields.clone();
        let submit: Rc<dyn Fn(&mut App) -> bool> = Rc::new(move |app: &mut App| {
            let f_read = fields_for_cb.read(app);
            match f_read.build(base_for_submit.as_ref(), app) {
                Ok((profile, pass)) => {
                    let binding = ProfileSecretBinding {
                        secret_id: f_read.secret_id.clone(),
                        passphrase_id: f_read.passphrase_id.clone(),
                        private_key_id: f_read.private_key_id.clone(),
                        clear_secret: f_read.secret_id.is_none() && pass.is_none(),
                        clear_passphrase: f_read.passphrase_id.is_none()
                            && f_read.passphrase.read(app).value().is_empty(),
                        clear_key: f_read.private_key_id.is_none()
                            && !f_read.private_key.read(app).value().trim().is_empty(),
                        save_new_password: if f_read.save_password_to_vault {
                            pass.clone()
                        } else {
                            None
                        },
                        save_new_passphrase: if f_read.save_passphrase_to_vault {
                            let pp = f_read.passphrase.read(app).value().to_string();
                            (!pp.is_empty()).then_some(pp)
                        } else {
                            None
                        },
                    };
                    (vd_for_submit.on_saved_refs)(profile, binding, app);
                    true
                }
                Err(e) => {
                    if let Ok(mut g) = error_slot.lock() {
                        *g = Some(e);
                    }
                    false
                }
            }
        });
        let submit_ok = submit.clone();
        let submit_btn = submit.clone();
        d.title(if base.is_some() {
            "编辑连接"
        } else {
            "新建连接"
        })
        .w(px(580.))
        .centered()
        .close_button(true)
        .on_ok(move |_, _window, cx| submit_ok(cx))
        .content({
            let pal_c = pal.clone();
            let hint_c = hint_text.clone();
            let vd_c = vault_data.clone();
            move |content: DialogContent, _window, cx| {
                profile_form_vault(
                    content,
                    &pal_c,
                    &f_body,
                    &err_body,
                    hint_c.as_deref(),
                    &vd_c,
                    cx,
                )
            }
        })
        .footer(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("profile-editor-cancel")
                        .label("取消")
                        .outline()
                        .on_click(|_, window, cx| {
                            window.close_dialog(cx);
                        }),
                )
                .child(
                    Button::new("profile-editor-save")
                        .label("保存")
                        .primary()
                        .on_click(move |_, window, cx| {
                            if submit_btn(cx) {
                                window.close_dialog(cx);
                            }
                        }),
                ),
        )
    });
}

fn profile_form(
    content: DialogContent,
    pal: &rus_term_view_logic::Palette,
    fields: &Entity<ProfileEditorFields>,
    err_slot: &Arc<Mutex<Option<String>>>,
    hint: Option<&str>,
    cx: &mut App,
) -> DialogContent {
    let f = fields.read(cx);
    let mut form = div().flex().flex_col().gap_2();
    let pair = |l1: &str, e1: gpui_kit::AnyElement, l2: &str, e2: gpui_kit::AnyElement| {
        div()
            .flex()
            .gap_2()
            .child(form_item(l1, e1, pal))
            .child(form_item(l2, e2, pal))
    };
    form = form
        .child(pair(
            "名称",
            Input::new(&f.name).into_any_element(),
            "分组",
            Input::new(&f.group).into_any_element(),
        ))
        .child(pair(
            "主机",
            Input::new(&f.host).into_any_element(),
            "端口",
            Input::new(&f.port).into_any_element(),
        ))
        .child(pair(
            "用户名",
            Input::new(&f.username).into_any_element(),
            "国家码",
            Input::new(&f.country_code).into_any_element(),
        ))
        .child(auth_mode_buttons(fields, f, pal));
    if f.auth_kind == AuthKind::Password || f.auth_kind == AuthKind::Auto {
        form = form.child(form_item(
            "连接密码（勾选下方「入库」可加密保存）",
            Input::new(&f.password).mask_toggle().into_any_element(),
            pal,
        ));
    }
    form = form.child(form_item(
        "私钥口令（加密私钥时填写）",
        Input::new(&f.passphrase).mask_toggle().into_any_element(),
        pal,
    ));
    form = form
        .child(form_item(
            "私钥路径（可选，Key 认证必填）",
            Input::new(&f.private_key).into_any_element(),
            pal,
        ))
        .child(form_item(
            "ProxyJump",
            Input::new(&f.proxy_jump).into_any_element(),
            pal,
        ))
        .child(pair(
            "tmux 会话名",
            Input::new(&f.tmux_session).into_any_element(),
            "标签（逗号分隔）",
            Input::new(&f.tags).into_any_element(),
        ))
        .child(form_item(
            "启动命令（startupCommand）",
            Input::new(&f.startup_command).into_any_element(),
            pal,
        ));
    if let Ok(g) = err_slot.lock()
        && let Some(err) = g.as_ref()
    {
        form = form.child(
            div()
                .text_xs()
                .text_color(color(&pal.danger))
                .child(format!("保存失败：{err}")),
        );
    }
    if let Some(hint) = hint {
        form = form.child(
            div()
                .text_xs()
                .text_color(color(&pal.ink3))
                .child(hint.to_string()),
        );
    }
    content.child(form)
}

fn profile_form_vault(
    mut content: DialogContent,
    pal: &rus_term_view_logic::Palette,
    fields: &Entity<ProfileEditorFields>,
    err_slot: &Arc<Mutex<Option<String>>>,
    hint: Option<&str>,
    vd: &Arc<ProfileEditorVaultData>,
    cx: &mut App,
) -> DialogContent {
    content = profile_form(content, pal, fields, err_slot, hint, cx);
    let mut vault_box = div().flex().flex_col().gap_2().child(
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::BOLD)
            .text_color(color(&pal.ink2))
            .child("凭据库绑定（密码 / 私钥 / 私钥口令）"),
    );
    vault_box = vault_box.child(render_secret_ref_row(
        fields,
        vd,
        CredentialRefKind::Password,
        pal,
        cx,
    ));
    vault_box = vault_box.child(render_secret_ref_row(
        fields,
        vd,
        CredentialRefKind::PrivateKey,
        pal,
        cx,
    ));
    vault_box = vault_box.child(render_secret_ref_row(
        fields,
        vd,
        CredentialRefKind::Passphrase,
        pal,
        cx,
    ));
    content.child(div().child(vault_box).into_any_element())
}

#[derive(Clone, Copy)]
enum CredentialRefKind {
    Password,
    PrivateKey,
    Passphrase,
}

fn render_secret_ref_row(
    fields: &Entity<ProfileEditorFields>,
    vd: &Arc<ProfileEditorVaultData>,
    kind: CredentialRefKind,
    pal: &rus_term_view_logic::Palette,
    cx: &App,
) -> gpui_kit::AnyElement {
    let f = fields.read(cx);
    let (label, bound_name, items): (&str, Option<String>, Vec<(String, String)>) = match kind {
        CredentialRefKind::Password => (
            "密码",
            f.secret_id.as_ref().and_then(|id| {
                vd.credentials
                    .iter()
                    .find(|c| &c.id == id && c.kind == rus_term_vault::CredentialKind::Password)
                    .map(|c| c.name.clone())
            }),
            vd.credentials
                .iter()
                .filter(|c| c.kind == rus_term_vault::CredentialKind::Password)
                .map(|c| {
                    (
                        c.id.clone(),
                        format!("{} (被 {} 处引用)", c.name, c.used_by.len()),
                    )
                })
                .collect(),
        ),
        CredentialRefKind::PrivateKey => (
            "密钥库私钥",
            f.private_key_id.as_ref().and_then(|id| {
                vd.keys
                    .iter()
                    .find(|k| &k.id == id)
                    .map(|k| format!("{} ({})", k.name, k.algorithm))
            }),
            vd.keys
                .iter()
                .map(|k| {
                    (
                        k.id.clone(),
                        format!(
                            "{} [{}] {}",
                            k.name,
                            k.algorithm,
                            if k.encrypted { "加密" } else { "无口令" }
                        ),
                    )
                })
                .collect(),
        ),
        CredentialRefKind::Passphrase => (
            "私钥口令",
            f.passphrase_id.as_ref().and_then(|id| {
                vd.credentials
                    .iter()
                    .find(|c| &c.id == id && c.kind == rus_term_vault::CredentialKind::Passphrase)
                    .map(|c| c.name.clone())
            }),
            vd.credentials
                .iter()
                .filter(|c| c.kind == rus_term_vault::CredentialKind::Passphrase)
                .map(|c| (c.id.clone(), c.name.to_string()))
                .collect(),
        ),
    };
    let mut row = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .bg(color(&pal.layer));
    row = row.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_xs().text_color(color(&pal.ink)).child(format!(
                "{label}：{}",
                bound_name.unwrap_or_else(|| "未绑定共享凭据".into())
            )))
            .child(
                Button::new(format!("clear-ref-{label}"))
                    .label("解绑")
                    .compact()
                    .ghost()
                    .on_click({
                        let fields = fields.clone();
                        move |_, _window, cx| {
                            fields.update(cx, |f, fcx| {
                                match kind {
                                    CredentialRefKind::Password => {
                                        f.secret_id = None;
                                    }
                                    CredentialRefKind::PrivateKey => {
                                        f.private_key_id = None;
                                    }
                                    CredentialRefKind::Passphrase => {
                                        f.passphrase_id = None;
                                    }
                                }
                                fcx.notify();
                            });
                        }
                    }),
            ),
    );
    for (id, text) in items.into_iter().take(8) {
        row = row.child(
            Button::new(format!("pick-{label}-{id}"))
                .label(text)
                .compact()
                .outline()
                .on_click({
                    let fields = fields.clone();
                    move |_, _window, cx| {
                        fields.update(cx, |f, fcx| {
                            match kind {
                                CredentialRefKind::Password => f.secret_id = Some(id.clone()),
                                CredentialRefKind::PrivateKey => {
                                    f.private_key_id = Some(id.clone())
                                }
                                CredentialRefKind::Passphrase => f.passphrase_id = Some(id.clone()),
                            }
                            fcx.notify();
                        });
                    }
                }),
        );
    }
    row.into_any_element()
}

fn form_item(
    label: &str,
    el: gpui_kit::AnyElement,
    pal: &rus_term_view_logic::Palette,
) -> gpui_kit::AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(color(&pal.ink2))
                .child(label.to_string()),
        )
        .child(el)
        .into_any_element()
}

fn auth_mode_buttons(
    fields: &Entity<ProfileEditorFields>,
    f: &ProfileEditorFields,
    pal: &rus_term_view_logic::Palette,
) -> gpui_kit::AnyElement {
    let env_label = if f.env_prod {
        "环境：生产（高危确认）"
    } else {
        "环境：普通"
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(color(&pal.ink2))
        .child(
            Button::new("pf-auth-kind")
                .label(format!("认证：{}", auth_kind_label(f.auth_kind)))
                .compact()
                .outline()
                .on_click({
                    let fields = fields.clone();
                    move |_, _window, cx| {
                        fields.update(cx, |f, cx| {
                            f.auth_kind = next_auth_kind(f.auth_kind);
                            cx.notify();
                        });
                    }
                }),
        )
        .child(
            Button::new("pf-tmux-mode")
                .label(format!("tmux：{}", tmux_mode_label(f.tmux_mode)))
                .compact()
                .outline()
                .on_click({
                    let fields = fields.clone();
                    move |_, _window, cx| {
                        fields.update(cx, |f, cx| {
                            f.tmux_mode = next_tmux_mode(f.tmux_mode);
                            cx.notify();
                        });
                    }
                }),
        )
        .child(
            Button::new("pf-env-prod")
                .label(env_label)
                .compact()
                .outline()
                .on_click({
                    let fields = fields.clone();
                    move |_, _window, cx| {
                        fields.update(cx, |f, cx| {
                            f.env_prod = !f.env_prod;
                            cx.notify();
                        });
                    }
                }),
        )
        .into_any_element()
}

pub struct ConfirmDialogSpec<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub confirm_label: &'a str,
    pub danger: bool,
}

pub fn open_confirm_dialog(
    spec: ConfirmDialogSpec<'_>,
    on_confirm: Arc<dyn Fn(&mut App) + Send + Sync>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = spec.title.to_string();
    let message = spec.message.to_string();
    let label = spec.confirm_label.to_string();
    let danger = spec.danger;
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let cb_ok = on_confirm.clone();
        let cb_btn = on_confirm.clone();
        d.title(title.clone())
            .w(px(420.))
            .centered()
            .close_button(true)
            .on_ok(move |_, _window, cx| {
                cb_ok(cx);
                true
            })
            .content({
                let msg_c = message.clone();
                move |content: DialogContent, _window, _cx| {
                    content.child(div().text_sm().child(msg_c.clone()))
                }
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("confirm-cancel")
                            .label("取消")
                            .outline()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child({
                        let btn = Button::new("confirm-ok").label(label.clone()).on_click(
                            move |_, window, cx| {
                                cb_btn(cx);
                                window.close_dialog(cx);
                            },
                        );
                        if danger { btn.danger() } else { btn.primary() }
                    }),
            )
    });
}

pub type TextSubmitCallback = Arc<dyn Fn(String, &mut App) + Send + Sync>;

pub fn open_secret_input_dialog(
    title: &str,
    message: &str,
    on_submit: TextSubmitCallback,
    window: &mut Window,
    cx: &mut App,
) {
    open_text_field_dialog(
        title,
        message,
        "输入密码（仅当前进程内存缓存）",
        true,
        on_submit,
        window,
        cx,
    );
}

fn open_text_field_dialog(
    title: &str,
    message: &str,
    placeholder: &str,
    masked: bool,
    on_submit: TextSubmitCallback,
    window: &mut Window,
    cx: &mut App,
) {
    let title = title.to_string();
    let message = message.to_string();
    let field = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(masked)
    });
    let subscribe_handle = window.window_handle();
    let sub_field = field.clone();
    let sub_cb = on_submit.clone();
    cx.subscribe(&field, move |_, ev: &InputEvent, cx| {
        if matches!(ev, InputEvent::PressEnter { .. }) {
            let value = sub_field.read(cx).value().to_string();
            sub_cb(value, cx);
            let h = subscribe_handle;
            cx.defer(move |cx| {
                let _ = cx.update_window(h, |_, window, cx| window.close_dialog(cx));
            });
        }
    })
    .detach();
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let f_ok = field.clone();
        let f_btn = field.clone();
        let cb_ok = on_submit.clone();
        let cb_btn = on_submit.clone();
        d.title(title.clone())
            .w(px(440.))
            .centered()
            .close_button(true)
            .on_ok(move |_, _window, cx| {
                cb_ok(f_ok.read(cx).value().to_string(), cx);
                true
            })
            .content({
                let msg_c = message.clone();
                let f_c = field.clone();
                move |content: DialogContent, _window, _cx| {
                    content
                        .child(div().text_xs().mb(px(6.)).child(msg_c.clone()))
                        .child(Input::new(&f_c).mask_toggle())
                }
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("pass-input-cancel")
                            .label("取消")
                            .outline()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("pass-input-ok")
                            .label("确定")
                            .primary()
                            .on_click(move |_, window, cx| {
                                cb_btn(f_btn.read(cx).value().to_string(), cx);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

pub struct RenameDialogSpec<'a> {
    pub initial: &'a str,
    pub title: &'a str,
}

pub fn open_rename_dialog(
    spec: RenameDialogSpec<'_>,
    on_renamed: TextSubmitCallback,
    window: &mut Window,
    cx: &mut App,
) {
    let field = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("输入标签名称");
        s.set_value(spec.initial.to_string(), window, cx);
        s
    });
    let f_enter = field.clone();
    let cb_enter = on_renamed.clone();
    let sub_handle = window.window_handle();
    cx.subscribe(&field, move |_, ev: &InputEvent, cx| {
        if matches!(ev, InputEvent::PressEnter { .. }) {
            let value = f_enter.read(cx).value().to_string();
            cb_enter(value, cx);
            cx.defer(move |cx| {
                let _ = cx.update_window(sub_handle, |_, window, cx| window.close_dialog(cx));
            });
        }
    })
    .detach();
    let title = spec.title.to_string();
    window.open_dialog(cx, move |d: Dialog, _window, _cx| {
        let field_ok = field.clone();
        let field_body = field.clone();
        let cb_ok = on_renamed.clone();
        let field_btn = field.clone();
        let cb_btn = on_renamed.clone();
        d.title(title.clone())
            .w(px(380.))
            .centered()
            .on_ok(move |_, _window, cx| {
                cb_ok(field_ok.read(cx).value().to_string(), cx);
                true
            })
            .content(move |content: DialogContent, _window, _cx| {
                content.child(Input::new(&field_body))
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("rename-cancel")
                            .label("取消")
                            .outline()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(Button::new("rename-ok").label("确定").primary().on_click(
                        move |_, window, cx| {
                            cb_btn(field_btn.read(cx).value().to_string(), cx);
                            window.close_dialog(cx);
                        },
                    )),
            )
    });
}
