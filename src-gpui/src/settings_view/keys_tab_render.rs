//! 密钥与凭据设置页的分块渲染（控制单函数行数与文件大小）。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::{Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, div, px};
use rus_term_vault::GeneratedKeyKind;

use super::ShellView;
use crate::settings_view::{hint_line, section_title};
use crate::theme::color;

pub(crate) fn render_keys_tab_impl(
    shell: &ShellView,
    pal: &rus_term_view_logic::Palette,
    cx: &mut Context<ShellView>,
) -> gpui_kit::AnyElement {
    let mut col = div().flex().flex_col().gap_3();
    col = col.child(render_agent_block(shell, pal, cx));
    col = col.child(render_keys_block(shell, pal, cx));
    col = col.child(render_deploy_block(shell, pal, cx));
    col = col.child(render_creds_block(shell, pal, cx));
    col = col.child(render_ssh_block(shell, pal, cx));
    col.into_any_element()
}

fn render_agent_block(
    shell: &ShellView,
    pal: &rus_term_view_logic::Palette,
    cx: &mut Context<ShellView>,
) -> gpui_kit::Div {
    let mut col = div().flex().flex_col().gap_3();
    // 1. SSH Agent 状态
    let agent_text = match &shell.settings_view.agent_status {
        Some(st) if st.available => format!(
            "可用（OpenSSH 命名管道={}，Pageant={}，已加载 {} 个公钥身份）",
            if st.openssh_available { "是" } else { "否" },
            if st.pageant_available { "是" } else { "否" },
            st.identity_count
        ),
        Some(_) => {
            "未检测到运行中的 Windows OpenSSH Agent 或 Pageant（可启动 ssh-agent 服务后点击刷新）"
                .into()
        }
        None => "正在检测…".into(),
    };
    col = col.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .p_3()
            .rounded_md()
            .bg(color(&pal.layer))
            .child(hint_line(format!("SSH Agent：{agent_text}"), pal))
            .child({
                let w = cx.weak_entity();
                Button::new("refresh-agent-btn")
                    .label("刷新")
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w.upgrade() {
                            v.update(cx, |this, cx| this.probe_agent_status_ui(cx));
                        }
                    })
            }),
    );
    col
}

fn render_keys_block(
    shell: &ShellView,
    pal: &rus_term_view_logic::Palette,
    cx: &mut Context<ShellView>,
) -> gpui_kit::Div {
    let mut col = div().flex().flex_col().gap_3();
    // 2. 密钥生成 / 导入
    col = col.child(section_title(
        "密钥库（内存生成 + DPAPI 加密；被引用密钥禁止删除）",
        pal,
    ));
    col = col.child(Input::new(&shell.settings_view.key_name_input));
    col = col.child(Input::new(&shell.settings_view.key_pass_input).mask_toggle());
    col = col.child({
        let w1 = cx.weak_entity();
        let w2 = cx.weak_entity();
        let w3 = cx.weak_entity();
        div()
            .flex()
            .gap_2()
            .child(
                Button::new("gen-ed25519-btn")
                    .label("生成 Ed25519")
                    .compact()
                    .primary()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w1.upgrade() {
                            v.update(cx, |this, cx| {
                                this.generate_key_ui(GeneratedKeyKind::Ed25519, cx);
                            });
                        }
                    }),
            )
            .child(
                Button::new("gen-rsa-btn")
                    .label("生成 RSA-4096")
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w2.upgrade() {
                            v.update(cx, |this, cx| {
                                this.generate_key_ui(GeneratedKeyKind::Rsa(4096), cx);
                            });
                        }
                    }),
            )
            .child(
                Button::new("import-key-btn")
                    .label("导入私钥文件…")
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w3.upgrade() {
                            v.update(cx, |this, cx| this.import_key_ui(cx));
                        }
                    }),
            )
    });

    for (meta, used) in crate::vault_actions::list_keys_with_usage(&shell.paths.root) {
        let kid_copy = meta.id.clone();
        let kid_del = meta.id.clone();
        let kid_sel = meta.id.clone();
        let selected = shell.settings_view.selected_deploy_key.as_deref() == Some(meta.id.as_str());
        let used_txt = if used.is_empty() {
            "未被引用".to_string()
        } else {
            format!("被以下连接使用：{}", used.join("、"))
        };
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(color(&pal.layer))
                .border_1()
                .border_color(color(if selected { &pal.accent } else { &pal.stroke }))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(format!(
                                    "{} · {}{}",
                                    meta.name,
                                    meta.algorithm,
                                    if meta.encrypted {
                                        "（已加口令）"
                                    } else {
                                        ""
                                    }
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .child({
                                    let w = cx.weak_entity();
                                    Button::new(SharedString::from(format!("key-sel-{}", meta.id)))
                                        .label(if selected {
                                            "已选部署"
                                        } else {
                                            "选为部署"
                                        })
                                        .compact()
                                        .outline()
                                        .on_click(move |_, _, cx| {
                                            if let Some(v) = w.upgrade() {
                                                v.update(cx, |this, cx| {
                                                    this.toggle_select_deploy_key(&kid_sel, cx);
                                                });
                                            }
                                        })
                                })
                                .child({
                                    let w = cx.weak_entity();
                                    Button::new(SharedString::from(format!("key-pub-{}", meta.id)))
                                        .label("复制公钥")
                                        .compact()
                                        .ghost()
                                        .on_click(move |_, _, cx| {
                                            if let Some(v) = w.upgrade() {
                                                v.update(cx, |this, cx| {
                                                    this.copy_key_public_ui(&kid_copy, cx);
                                                });
                                            }
                                        })
                                })
                                .child({
                                    let w = cx.weak_entity();
                                    Button::new(SharedString::from(format!("key-del-{}", meta.id)))
                                        .label("删除")
                                        .compact()
                                        .danger()
                                        .on_click(move |_, _, cx| {
                                            if let Some(v) = w.upgrade() {
                                                v.update(cx, |this, cx| {
                                                    this.delete_key_ui(&kid_del, cx);
                                                });
                                            }
                                        })
                                }),
                        ),
                )
                .child(hint_line(meta.fingerprint.clone(), pal))
                .child(hint_line(used_txt, pal)),
        );
    }
    col
}

fn render_deploy_block(
    shell: &ShellView,
    pal: &rus_term_view_logic::Palette,
    cx: &mut Context<ShellView>,
) -> gpui_kit::Div {
    let mut col = div().flex().flex_col().gap_3();
    // 3. 部署公钥
    col = col.child(section_title("部署公钥到远端 authorized_keys", pal));
    col = col.child(hint_line(
        "点选上方密钥后，可点选下方已有连接（优先复用标签已建立的 SSH 连接，否则建立临时连接）或直接填写主机；部署前需二次确认目标。".into(),
        pal,
    ));
    col = col.child({
        let mut row = div().flex().flex_wrap().gap_1();
        for c in &shell.stored_connections {
            let Some(pid) = c.profile.id.clone() else {
                continue;
            };
            let sel = shell.settings_view.selected_deploy_profile.as_deref() == Some(pid.as_str());
            let b = Button::new(SharedString::from(format!("deploy-prof-{pid}")))
                .label(format!("{}{}", c.profile.name, if sel { " ✓" } else { "" }))
                .compact();
            let btn = if sel { b.primary() } else { b.outline() };
            let w = cx.weak_entity();
            row = row.child(btn.on_click(move |_, _, cx| {
                if let Some(v) = w.upgrade() {
                    v.update(cx, |this, cx| {
                        let next = if sel { None } else { Some(pid.clone()) };
                        this.toggle_select_deploy_profile(next, cx);
                    });
                }
            }));
        }
        row
    });
    col = col.child(
        div()
            .flex()
            .gap_2()
            .child(Input::new(&shell.settings_view.deploy_host_input))
            .child(
                div()
                    .w(px(120.))
                    .child(Input::new(&shell.settings_view.deploy_user_input)),
            )
            .child(
                div()
                    .w(px(80.))
                    .child(Input::new(&shell.settings_view.deploy_port_input)),
            ),
    );
    col = col.child(
        Button::new("deploy-key-btn")
            .label(if shell.settings_view.confirm_deploy_once {
                "确认部署到上述目标"
            } else {
                "部署选中公钥…"
            })
            .compact()
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.deploy_key_flow_ui(cx))),
    );
    col
}

fn render_creds_block(
    shell: &ShellView,
    pal: &rus_term_view_logic::Palette,
    cx: &mut Context<ShellView>,
) -> gpui_kit::Div {
    let mut col = div().flex().flex_col().gap_3();
    // 4. 共享凭据
    col = col.child(section_title(
        "共享凭据（DPAPI 加密；被引用凭据禁止删除）",
        pal,
    ));
    if let Ok(creds) = rus_term_vault::list_credential_summaries(&shell.paths.root) {
        for c in creds {
            let kind_label = crate::vault_actions::credential_kind_label(c.kind);
            let used_txt = if c.used_by.is_empty() {
                "未被引用".into()
            } else {
                format!("使用方：{}", c.used_by.join("、"))
            };
            let cid = c.id.clone();
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_2()
                    .rounded_md()
                    .bg(color(&pal.layer))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_xs().child(format!("{}（{kind_label}）", c.name)))
                            .child(hint_line(used_txt, pal)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cred-del-{cid}")))
                            .label("删除")
                            .compact()
                            .danger()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_cred_ui(&cid, cx);
                            })),
                    ),
            );
        }
    }
    col
}

fn render_ssh_block(
    shell: &ShellView,
    pal: &rus_term_view_logic::Palette,
    cx: &mut Context<ShellView>,
) -> gpui_kit::Div {
    let mut col = div().flex().flex_col().gap_3();
    // 5. ~/.ssh/config 导入预览
    col = col.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(section_title(
                "~/.ssh/config 别名（跳过通配符；已有匹配连接不覆盖）",
                pal,
            ))
            .child(
                Button::new("refresh-ssh-config")
                    .label("重新读取")
                    .compact()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_ssh_config_aliases(cx))),
            ),
    );
    for (idx, a) in shell.settings_view.ssh_aliases.iter().enumerate() {
        let detail = format!(
            "Host {}  ->  {}  ·  用户 {}  ·  端口 {}{}",
            a.alias,
            a.host_name,
            if a.user.is_empty() { "-" } else { &a.user },
            a.port,
            a.identity_files
                .first()
                .map(|p| format!("  ·  IdentityFile {p}"))
                .unwrap_or_default(),
        );
        let label = match &a.matched_profile_id {
            Some(_) => "已匹配现有连接".to_string(),
            None => "创建为新连接".to_string(),
        };
        col = col.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .p_2()
                .rounded_md()
                .bg(color(&pal.layer))
                .child(hint_line(detail, pal))
                .child(
                    Button::new(SharedString::from(format!("alias-add-{idx}")))
                        .label(label)
                        .compact()
                        .outline()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.create_from_alias_ui(idx, cx);
                        })),
                ),
        );
    }
    col
}

impl ShellView {
    pub(crate) fn render_keys_tab(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        render_keys_tab_impl(self, pal, cx)
    }
}
