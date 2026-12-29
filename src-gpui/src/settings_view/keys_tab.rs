//! 设置「密钥与凭据」分区：SSH Agent 状态、密钥生成/导入/导出公钥/删除、公钥部署、
//! 共享凭据删除保护与 `~/.ssh/config` 别名导入。

use gpui_kit::{AppContext as _, ClipboardItem, Context};
use rus_term_vault::{GeneratedKeyKind, SshConfigAlias};
use zeroize::Zeroize;

use super::ShellView;

struct DeployTarget {
    existing_cid: Option<String>,
    profile: rus_term_view_logic::model::ConnectionProfile,
    pass_opt: Option<String>,
    pub_line: String,
    label: String,
}

async fn run_deploy_target(
    core: rus_term_core::CoreHandle,
    root: std::path::PathBuf,
    stored: Vec<rus_term_view_logic::storage::StoredConnection>,
    target: DeployTarget,
) -> Result<String, String> {
    if let Some(cid) = target.existing_cid {
        crate::vault_actions::deploy_key_on_connection(core, &cid, &target.pub_line).await
    } else {
        crate::vault_actions::deploy_key_with_temp_conn(
            core,
            &root,
            &stored,
            &target.profile,
            target.pass_opt.as_deref(),
            &target.pub_line,
        )
        .await
    }
}

impl ShellView {
    pub(crate) fn run_bg_vault_task<F>(&mut self, work: F, cx: &mut Context<Self>)
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        let core = self.controller.core.clone();
        let Some(rt) = core.runtime_handle() else {
            self.settings_view.busy = false;
            self.settings_view.status = "核心后台运行时不可用".into();
            cx.notify();
            return;
        };
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            let res = rt.spawn_blocking(work).await;
            let msg = match res {
                Ok(Ok(ok)) => ok,
                Ok(Err(err)) => err,
                Err(e) => format!("后台任务异常终止：{e}"),
            };
            app.update(|cx| {
                cx.defer(move |cx| {
                    let _ = cx.update_window(win, move |_, _, app| {
                        if let Some(v) = weak.upgrade() {
                            v.update(app, |this, cx| {
                                this.settings_view.busy = false;
                                this.settings_view.status = msg;
                                if !this.lock_state.locked {
                                    this.reload_connections_from_disk();
                                }
                                cx.notify();
                            });
                        }
                    });
                });
            });
        })
        .detach();
    }

    pub(crate) fn refresh_ssh_config_aliases(&mut self, cx: &mut Context<Self>) {
        let existing: Vec<(String, String, String)> = self
            .stored_connections
            .iter()
            .filter_map(|c| {
                c.profile
                    .id
                    .clone()
                    .map(|id| (id, c.profile.name.clone(), c.profile.host.clone()))
            })
            .collect();
        self.settings_view.ssh_aliases = rus_term_vault::read_home_ssh_config(&existing);
        cx.notify();
    }

    pub(crate) fn probe_agent_status_ui(&mut self, cx: &mut Context<Self>) {
        let core = self.controller.core.clone();
        let Some(rt) = core.runtime_handle() else {
            return;
        };
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            let Ok(st) = rt.spawn(rus_term_core::auth::probe_agent_status()).await else {
                return;
            };
            app.update(|cx| {
                cx.defer(move |cx| {
                    let _ = cx.update_window(win, move |_, _, app| {
                        if let Some(v) = weak.upgrade() {
                            v.update(app, |this, cx| {
                                this.settings_view.agent_status = Some(st);
                                cx.notify();
                            });
                        }
                    });
                });
            });
        })
        .detach();
    }

    pub(crate) fn generate_key_ui(&mut self, kind: GeneratedKeyKind, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked || self.settings_view.busy {
            self.settings_view.status = "当前状态禁止生成密钥".into();
            cx.notify();
            return;
        }
        let raw_name = self
            .settings_view
            .key_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let name = if raw_name.is_empty() {
            match kind {
                GeneratedKeyKind::Ed25519 => "ed25519-key".to_string(),
                GeneratedKeyKind::Rsa(_) => "rsa-key".to_string(),
            }
        } else {
            raw_name
        };
        let mut pass = self
            .settings_view
            .key_pass_input
            .read(cx)
            .value()
            .to_string();
        let pass_opt = (!pass.is_empty()).then(|| pass.clone());
        pass.zeroize();
        self.clear_secret_setting_inputs(cx);
        let kn = self.settings_view.key_name_input.clone();
        let win = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                kn.update(cx, |st, cx| st.set_value("", window, cx));
            });
        });
        let root = self.paths.root.clone();
        self.settings_view.busy = true;
        self.settings_view.status = format!("正在后台生成 {name}（内存中生成，私钥 DPAPI 落盘）…");
        self.run_bg_vault_task(
            move || {
                rus_term_vault::generate_key_pair(&root, kind, &name, pass_opt.as_deref())
                    .map(|(meta, _)| format!("已生成密钥 {}，指纹 {}", meta.name, meta.fingerprint))
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    pub(crate) fn import_key_ui(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked {
            self.settings_view.status = "锁屏状态下禁止导入密钥".into();
            cx.notify();
            return;
        }
        let mut pass = self
            .settings_view
            .key_pass_input
            .read(cx)
            .value()
            .to_string();
        let pass_opt = (!pass.is_empty()).then(|| pass.clone());
        pass.zeroize();
        self.clear_secret_setting_inputs(cx);
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 OpenSSH 私钥文件（≤ 256 KiB）".into()),
        });
        let root = self.paths.root.clone();
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(p) = paths.first().cloned()
            {
                app.update(|cx| {
                    cx.defer(move |cx| {
                        let _ = cx.update_window(win, move |_, _, app| {
                            if let Some(v) = weak.upgrade() {
                                v.update(app, |this, cx| {
                                    if this.lock_state.locked {
                                        return;
                                    }
                                    this.settings_view.busy = true;
                                    this.settings_view.status = "正在后台导入私钥…".into();
                                    cx.notify();
                                    this.run_bg_vault_task(
                                        move || {
                                            crate::vault_actions::import_key_checked(
                                                &root,
                                                &p,
                                                pass_opt.as_deref(),
                                            )
                                            .map(|(meta, added)| {
                                                if added {
                                                    format!(
                                                        "已导入密钥 {}（{}）",
                                                        meta.name, meta.fingerprint
                                                    )
                                                } else {
                                                    format!("密钥 {} 已存在，未重复导入", meta.name)
                                                }
                                            })
                                            .map_err(|e| e.to_string())
                                        },
                                        cx,
                                    );
                                });
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }

    pub(crate) fn copy_key_public_ui(&mut self, key_id: &str, cx: &mut Context<Self>) {
        let mut pass = self
            .settings_view
            .key_pass_input
            .read(cx)
            .value()
            .to_string();
        let pass_opt = (!pass.is_empty()).then(|| pass.clone());
        pass.zeroize();
        match crate::vault_actions::key_public_line(&self.paths.root, key_id, pass_opt.as_deref()) {
            Ok(line) => {
                cx.write_to_clipboard(ClipboardItem::new_string(line));
                self.settings_view.status = "公钥已复制到剪贴板".into();
            }
            Err(err) => {
                self.settings_view.status =
                    format!("导出公钥失败（若私钥有口令，请先在上方口令框填写）：{err}");
            }
        }
        cx.notify();
    }

    pub(crate) fn delete_key_ui(&mut self, key_id: &str, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked {
            return;
        }
        match crate::vault_actions::delete_key_checked(&self.paths.root, key_id) {
            Ok(()) => {
                self.settings_view.status = "密钥已删除".into();
                self.reload_connections_from_disk();
            }
            Err(err) => self.settings_view.status = format!("拒绝删除密钥：{err}"),
        }
        cx.notify();
    }

    pub(crate) fn delete_cred_ui(&mut self, cred_id: &str, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked {
            return;
        }
        match crate::vault_actions::delete_credential_checked(&self.paths.root, cred_id) {
            Ok(()) => {
                self.settings_view.status = "凭据已删除".into();
                self.reload_connections_from_disk();
            }
            Err(err) => self.settings_view.status = format!("拒绝删除凭据：{err}"),
        }
        cx.notify();
    }

    pub(crate) fn create_from_alias_ui(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        let Some(alias) = self.settings_view.ssh_aliases.get(idx).cloned() else {
            return;
        };
        if let Some(mid) = alias.matched_profile_id.as_deref() {
            self.settings_view.status = format!(
                "别名 {} 已匹配现有连接（{}），未重复创建且原有凭据绑定未改动",
                alias.alias, mid
            );
            cx.notify();
            return;
        }
        let profile = crate::vault_actions::profile_from_alias(&alias);
        let binding = crate::dialogs_extra::ProfileSecretBinding::default();
        self.upsert_profile_with_binding(profile, binding, true);
        self.refresh_ssh_config_aliases(cx);
        self.settings_view.status = format!("已从 ~/.ssh/config 创建连接「{}」", alias.alias);
        cx.notify();
    }

    pub(crate) fn toggle_select_deploy_key(&mut self, key_id: &str, cx: &mut Context<Self>) {
        self.settings_view.selected_deploy_key = Some(key_id.to_string());
        self.settings_view.confirm_deploy_once = false;
        cx.notify();
    }

    pub(crate) fn toggle_select_deploy_profile(
        &mut self,
        pid: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.settings_view.selected_deploy_profile = pid;
        self.settings_view.confirm_deploy_once = false;
        cx.notify();
    }

    /// 第一次点击确认目标详情并显示「确认部署到目标主机」，第二次才真正执行部署。
    pub(crate) fn deploy_key_flow_ui(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked || self.settings_view.busy {
            self.settings_view.status = "当前状态禁止部署公钥".into();
            cx.notify();
            return;
        }
        let target = match self.resolve_deploy_target(cx) {
            Ok(t) => t,
            Err(err) => {
                self.settings_view.status = err;
                cx.notify();
                return;
            }
        };
        if !self.settings_view.confirm_deploy_once {
            self.settings_view.confirm_deploy_once = true;
            self.settings_view.status = format!(
                "确认向目标「{}」的 ~/.ssh/authorized_keys 部署公钥？再次点击确认执行。",
                target.label
            );
            cx.notify();
            return;
        }
        self.settings_view.confirm_deploy_once = false;
        let core = self.controller.core.clone();
        let root = self.paths.root.clone();
        let stored = self.stored_connections.clone();
        let label = target.label.clone();
        let weak = cx.weak_entity();
        let win = self.window_handle;
        self.settings_view.busy = true;
        self.settings_view.status = format!("正在向 {label} 部署公钥…");
        cx.notify();
        cx.spawn(async move |_this, app| {
            let res = run_deploy_target(core, root, stored, target).await;
            app.update(|cx| {
                cx.defer(move |cx| {
                    let _ = cx.update_window(win, move |_, _, app| {
                        if let Some(v) = weak.upgrade() {
                            v.update(app, |this, cx| {
                                this.settings_view.busy = false;
                                this.settings_view.status = match res {
                                    Ok(ok) => ok,
                                    Err(err) => format!("公钥部署失败：{err}"),
                                };
                                cx.notify();
                            });
                        }
                    });
                });
            });
        })
        .detach();
    }

    fn resolve_deploy_target(&self, cx: &Context<Self>) -> Result<DeployTarget, String> {
        let key_id = self
            .settings_view
            .selected_deploy_key
            .clone()
            .ok_or_else(|| "请先在密钥列表点选一个要部署的密钥".to_string())?;
        let mut pass = self
            .settings_view
            .key_pass_input
            .read(cx)
            .value()
            .to_string();
        let pass_opt = (!pass.is_empty()).then(|| pass.clone());
        pass.zeroize();
        let pub_line =
            crate::vault_actions::key_public_line(&self.paths.root, &key_id, pass_opt.as_deref())
                .map_err(|err| format!("读取公钥失败：{err}"))?;
        // 优先使用选中的已有连接（复用已建立的 SSH 连接）。
        let existing_cid = self
            .settings_view
            .selected_deploy_profile
            .as_deref()
            .and_then(|pid| {
                self.tabs.tabs.iter().find_map(|t| {
                    let p = self.profile_for_pane(&t.active_pane_key)?;
                    (p.id.as_deref() == Some(pid)).then(|| {
                        self.controller
                            .tabs
                            .get(&t.id)
                            .filter(|tc| tc.established)
                            .map(|tc| tc.connection_id.clone())
                    })?
                })
            });
        let (label, profile) = self.deploy_destination(cx)?;
        Ok(DeployTarget {
            existing_cid,
            profile,
            pass_opt,
            pub_line,
            label,
        })
    }

    fn deploy_destination(
        &self,
        cx: &Context<Self>,
    ) -> Result<(String, rus_term_view_logic::model::ConnectionProfile), String> {
        if let Some(pid) = self.settings_view.selected_deploy_profile.as_deref() {
            let profile = self
                .profile_by_id(pid)
                .ok_or_else(|| "所选连接已不存在".to_string())?;
            let label = format!(
                "{} ({}:{})",
                profile.name,
                profile.host,
                profile.port.unwrap_or(22)
            );
            return Ok((label, profile));
        }
        let s = &self.settings_view;
        let host = s.deploy_host_input.read(cx).value().trim().to_string();
        let user = s.deploy_user_input.read(cx).value().trim().to_string();
        let port = s
            .deploy_port_input
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(22);
        if host.is_empty() {
            return Err(
                "请点选上方一个已有连接复用部署，或填写目标主机后部署（使用临时连接）".into(),
            );
        }
        let mut profile = crate::vault_actions::profile_from_alias(&SshConfigAlias {
            alias: host.clone(),
            host_name: host.clone(),
            user: user.clone(),
            port,
            identity_files: Vec::new(),
            proxy_jump: String::new(),
            matched_profile_id: None,
        });
        profile.auth_kind = rus_term_view_logic::model::AuthKind::Password;
        Ok((format!("{user}@{host}:{port}"), profile))
    }
}
