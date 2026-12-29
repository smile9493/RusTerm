//! 标签条动作与左侧栏交互：新建/关闭/重开/切换/重命名/分组/拖拽排序，单击复用与右键菜单。

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{AnyWindowHandle, App, AppContext as _, Context, Window};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile, new_uuid_v4};
use rus_term_view_logic::tabs_model::TabModel;

use crate::dialogs_extra::{
    ConfirmDialogSpec, ProfileEditorOptions, ProfileEditorVaultData, ProfileSecretBinding,
    RenameDialogSpec, open_confirm_dialog, open_profile_editor_with_vault, open_rename_dialog,
    open_secret_input_dialog,
};
use crate::panels::sidebar::{EntryConnState, SidebarCallbacks, SidebarRenderInput};
use crate::tabs::TabRenderActions;

use super::ShellView;

impl ShellView {
    pub fn tab_actions(&self, cx: &Context<Self>) -> TabRenderActions {
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let select = {
            let weak = weak.clone();
            Arc::new(move |tab_id: String, _window: &mut Window, cx: &mut App| {
                let tid = tab_id.clone();
                update_in_window(&weak, win, cx, move |this, window, cx| {
                    this.tabs.set_active_by_id(&tid);
                    if let Some(tab) = this.tabs.active_tab() {
                        let active = tab.active_pane_key.clone();
                        this.focus_pane(&active, window, cx);
                    }
                    this.schedule_persist_workspace();
                    cx.notify();
                });
            })
        };
        let close = {
            let weak = weak.clone();
            Arc::new(move |tab_id: String, _window: &mut Window, cx: &mut App| {
                let tid = tab_id.clone();
                update_in_window(&weak, win, cx, move |this, window, cx| {
                    this.close_tab_by_id(&tid, window, cx);
                });
            })
        };
        let rename = {
            let weak = weak.clone();
            Arc::new(move |tab_id: String, _window: &mut Window, cx: &mut App| {
                let tid = tab_id.clone();
                update_in_window(&weak, win, cx, move |this, window, cx| {
                    this.open_rename_dialog_for_tab(&tid, window, cx);
                });
            })
        };
        let group_click = {
            let weak = weak.clone();
            Arc::new(move |tab_id: String, _window: &mut Window, cx: &mut App| {
                let tid = tab_id.clone();
                update_in_window(&weak, win, cx, move |this, window, cx| {
                    this.open_group_dialog_for_tab(&tid, window, cx);
                });
            })
        };
        let move_group = group_click.clone();
        let reorder = {
            let weak = weak.clone();
            Arc::new(
                move |dragged: String, target: String, _window: &mut Window, cx: &mut App| {
                    let d = dragged.clone();
                    let t = target.clone();
                    update_in_window(&weak, win, cx, move |this, _w, cx| {
                        if this.tabs.reorder_before(&d, &t) {
                            this.schedule_persist_workspace();
                            cx.notify();
                        }
                    });
                },
            )
        };
        TabRenderActions {
            select,
            close,
            rename,
            group_click,
            move_group,
            reorder,
        }
    }

    pub fn close_tab_by_id(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(idx) = self.tabs.index_of(tab_id) {
            let pane_ids = self.tabs.tabs[idx].leaves();
            self.tabs.close_index(idx);
            for pid in &pane_ids {
                self.cancel_prompts_for_pane(pid, cx);
                self.controller.mark_pending_close(pid);
                if let Some(term) = self.terminals.remove(pid) {
                    term.update(cx, |t, _| t.clear_session());
                }
                self.last_grid.remove(pid);
            }
            self.controller.close_tab(tab_id);
            self.reconnecting_tabs.remove(tab_id);
            if let Some(tab) = self.tabs.active_tab() {
                let active = tab.active_pane_key.clone();
                self.focus_pane(&active, window, cx);
            }
            self.schedule_persist_workspace();
            cx.notify();
        }
    }

    pub fn cycle_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.cycle_active(delta).is_some()
            && let Some(tab) = self.tabs.active_tab()
        {
            let active = tab.active_pane_key.clone();
            self.focus_pane(&active, window, cx);
        }
        self.schedule_persist_workspace();
    }

    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        let Some(tab_id) = self.tabs.reopen_last_closed() else {
            return;
        };
        let Some(tab) = self.tabs.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let leaves = tab.leaves();
        let targets = tab.tmux_targets.clone();
        let active_pane = tab.active_pane_key.clone();
        self.ensure_terminals_for_existing_tabs(cx);
        self.launch_tab_panes(&tab_id, &leaves, &targets, cx);
        self.focus_pane(&active_pane, window, cx);
        self.schedule_persist_workspace();
        cx.notify();
    }

    pub fn quick_connect_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止新建连接".into();
            cx.notify();
            return;
        }
        let (profile, secret) = match self.connect_bar.read(cx).build_profile(cx) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        self.open_profile_in_new_tab(profile, secret, true, window, cx);
    }

    pub fn build_sidebar_input(&self, cx: &mut Context<Self>) -> SidebarRenderInput {
        let mut profiles: Vec<ConnectionProfile> = self
            .stored_connections
            .iter()
            .map(|c| c.profile.clone())
            .collect();
        profiles.sort_by(|a, b| a.name.cmp(&b.name));
        let mut has_secret_ref = HashMap::new();
        for c in &self.stored_connections {
            if let Some(id) = &c.profile.id {
                has_secret_ref.insert(
                    id.clone(),
                    c.raw_field("secretId").is_some() || c.raw_field("secretEnc").is_some(),
                );
            }
        }
        let mut entry_states: HashMap<String, EntryConnState> = HashMap::new();
        for tab in &self.tabs.tabs {
            let Some(pid) = tab.profile.id.as_deref() else {
                continue;
            };
            let state = if self
                .controller
                .tabs
                .get(&tab.id)
                .is_some_and(|t| t.connecting)
            {
                EntryConnState::Connecting
            } else if self.controller.is_tab_connected(&tab.id) {
                EntryConnState::Connected
            } else if self.controller.tabs.contains_key(&tab.id) {
                EntryConnState::Disconnected
            } else {
                EntryConnState::None
            };
            entry_states.entry(pid.to_string()).or_insert(state);
        }
        SidebarRenderInput {
            profiles,
            has_secret_ref,
            entry_states,
            theme: self.theme.clone(),
            dark: self.dark,
            callbacks: self.sidebar_callbacks(cx),
        }
    }

    pub(crate) fn sidebar_callbacks(&self, cx: &Context<Self>) -> SidebarCallbacks {
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let connect = {
            let weak = weak.clone();
            Arc::new(
                move |pid: String, force_new: bool, _w: &mut Window, cx: &mut App| {
                    let p = pid.clone();
                    update_in_window(&weak, win, cx, move |this, window, cx| {
                        this.connect_sidebar_profile(&p, force_new, window, cx);
                    });
                },
            )
        };
        let edit = {
            let weak = weak.clone();
            Arc::new(move |pid: String, _w: &mut Window, cx: &mut App| {
                let p = pid.clone();
                update_in_window(&weak, win, cx, move |this, window, cx| {
                    this.open_profile_editor(Some(&p), window, cx);
                });
            })
        };
        let clone_profile = {
            let weak = weak.clone();
            Arc::new(move |pid: String, _w: &mut Window, cx: &mut App| {
                let p = pid.clone();
                update_in_window(&weak, win, cx, move |this, _w, cx| {
                    this.clone_profile_action(&p);
                    cx.notify();
                });
            })
        };
        let delete = {
            let weak = weak.clone();
            Arc::new(move |pid: String, _window: &mut Window, cx: &mut App| {
                let pid_c = pid.clone();
                // 菜单项点击后 PopupMenu 还会执行 dismiss，必须 defer 到主窗口上下文再弹确认框，
                // 否则确认框会被菜单关闭连带清掉。
                update_in_window(&weak, win, cx, move |_this, window, cx| {
                    let weak2 = cx.weak_entity();
                    let win2 = window.window_handle();
                    open_confirm_dialog(
                        ConfirmDialogSpec {
                            title: "删除连接",
                            message: "确定删除该保存的连接？（不影响正在打开的标签）",
                            confirm_label: "删除",
                            danger: true,
                        },
                        Arc::new(move |cx| {
                            let p = pid_c.clone();
                            update_in_window(&weak2, win2, cx, move |this, _w, cx| {
                                this.delete_profile_action(&p);
                                cx.notify();
                            });
                        }),
                        window,
                        cx,
                    );
                });
            })
        };
        let new_profile = {
            let weak = weak.clone();
            Arc::new(move |_w: &mut Window, cx: &mut App| {
                update_in_window(&weak, win, cx, |this, window, cx| {
                    this.open_profile_editor(None, window, cx);
                });
            })
        };
        let toggle_group = {
            let weak = weak.clone();
            Arc::new(move |group: String, cx: &mut App| {
                let g = group.clone();
                update_in_window(&weak, win, cx, move |this, _window, cx| {
                    this.sidebar.toggle_group(&g);
                    cx.notify();
                });
            })
        };
        SidebarCallbacks {
            connect,
            edit,
            clone_profile,
            delete,
            new_profile,
            toggle_group,
            import_hint: Self::sidebar_import_hint_callback(cx.weak_entity()),
        }
    }

    fn sidebar_import_hint_callback(
        weak: gpui_kit::WeakEntity<ShellView>,
    ) -> crate::panels::sidebar::WindowCallback {
        Arc::new(move |window: &mut Window, cx: &mut App| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |this, cx| this.open_legacy_import_overlay(window, cx));
            }
        })
    }

    pub fn connect_sidebar_profile(
        &mut self,
        profile_id: &str,
        force_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止连接".into();
            cx.notify();
            return;
        }
        self.sidebar.selected_profile_id = Some(profile_id.to_string());
        let Some(profile) = self.profile_by_id(profile_id) else {
            return;
        };
        if !force_new && let Some(idx) = self.tabs.find_by_profile_id(profile_id) {
            self.tabs.active_index = idx;
            let tab_id = self.tabs.tabs[idx].id.clone();
            let disconnected = !self.controller.is_tab_connected(&tab_id)
                && self
                    .controller
                    .tabs
                    .get(&tab_id)
                    .is_none_or(|t| !t.connecting);
            if disconnected {
                self.ensure_password_then(&tab_id, window, cx);
            } else {
                let active = self.tabs.tabs[idx].active_pane_key.clone();
                self.focus_pane(&active, window, cx);
            }
            self.schedule_persist_workspace();
            cx.notify();
            return;
        }
        self.open_profile_in_new_tab(profile, None, true, window, cx);
    }

    pub fn open_profile_in_new_tab(
        &mut self,
        profile: ConnectionProfile,
        secret: Option<String>,
        check_password_prompt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止新建连接".into();
            cx.notify();
            return;
        }
        if check_password_prompt
            && profile.auth_kind == AuthKind::Password
            && secret.as_deref().is_none_or(str::is_empty)
            && self.controller.secret_for(&profile).is_none()
            && !self.profile_has_stored_password(&profile)
        {
            self.prompt_for_new_tab(profile, None, window, cx);
            return;
        }
        self.materialize_new_tab(profile, secret, window, cx);
    }

    fn prompt_for_new_tab(
        &self,
        profile: ConnectionProfile,
        existing_tab_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let prof = profile.clone();
        open_secret_input_dialog(
            &format!("连接密码 · {}", profile.name),
            "输入密码后连接（仅在当前进程内存缓存，不写入磁盘）",
            Arc::new(move |pass, cx| {
                if pass.is_empty() {
                    return;
                }
                let p = prof.clone();
                let tid = existing_tab_id.clone();
                update_in_window(&weak, win, cx, move |this, window, cx| {
                    this.controller.cache_secret(&p.stable_id(), pass.clone());
                    if let Some(tid) = tid {
                        if this.tabs.index_of(&tid).is_some() {
                            this.reconnect_tab_now(&tid, window, cx);
                        }
                    } else {
                        this.materialize_new_tab(p.clone(), Some(pass.clone()), window, cx);
                    }
                });
            }),
            window,
            cx,
        );
    }

    pub fn ensure_password_then(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.profile.clone())
        else {
            return;
        };
        if profile.auth_kind == AuthKind::Password
            && self
                .controller
                .secret_for(&profile)
                .is_none_or(str::is_empty)
            && !self.profile_has_stored_password(&profile)
        {
            self.prompt_for_new_tab(profile, Some(tab_id.to_string()), window, cx);
            return;
        }
        self.reconnect_tab_now(tab_id, window, cx);
    }

    pub(crate) fn materialize_new_tab(
        &mut self,
        profile: ConnectionProfile,
        secret: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sec) = secret.filter(|s| !s.is_empty()) {
            self.controller.cache_secret(&profile.stable_id(), sec);
        }
        if self.lock_state.locked {
            return;
        }
        let pane_id = new_uuid_v4();
        let mut tab = TabModel::new(profile, pane_id.clone());
        tab.id = new_uuid_v4();
        let tab_id = tab.id.clone();
        self.tabs.push_tab(tab);
        self.ensure_terminal(&pane_id, cx);
        self.launch_tab_panes(&tab_id, std::slice::from_ref(&pane_id), &HashMap::new(), cx);
        self.focus_pane(&pane_id, window, cx);
        self.schedule_persist_workspace();
        cx.notify();
    }

    pub fn open_profile_editor(
        &mut self,
        profile_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = profile_id.and_then(|id| self.profile_by_id(id));
        let raw_fields = existing
            .as_ref()
            .and_then(|p| p.id.as_deref())
            .and_then(|id| {
                self.stored_connections
                    .iter()
                    .find(|c| c.profile.id.as_deref() == Some(id))
            })
            .map(|s| {
                (
                    s.raw_field("secretId"),
                    s.raw_field("passphraseId"),
                    s.raw_field("privateKeyId"),
                    s.raw_field("secretEnc"),
                )
            });
        let as_str = |v: Option<&serde_json::Value>| {
            v.and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let (init_secret, init_pp, init_key, has_secret_ref) =
            raw_fields.map_or((None, None, None, false), |(a, b, c, d)| {
                (
                    as_str(a),
                    as_str(b),
                    as_str(c),
                    a.is_some() || b.is_some() || c.is_some() || d.is_some(),
                )
            });
        let data_dir = self.paths.root.clone();
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let on_saved_refs: crate::dialogs_extra::ProfileWithRefsSavedCallback = Arc::new(
            move |profile: ConnectionProfile, binding: ProfileSecretBinding, cx: &mut App| {
                update_in_window(&weak, win, cx, move |this, _window, cx| {
                    if this.vault_locked {
                        this.status = "锁屏状态下禁止修改凭据绑定".into();
                        cx.notify();
                        return;
                    }
                    this.upsert_profile_with_binding(profile, binding, true);
                    cx.notify();
                });
            },
        );
        let vd = ProfileEditorVaultData {
            credentials: rus_term_vault::list_credential_summaries(&data_dir).unwrap_or_default(),
            keys: rus_term_vault::list_keys(&data_dir).unwrap_or_default(),
            initial_secret_id: init_secret,
            initial_passphrase_id: init_pp,
            initial_key_id: init_key,
            save_to_vault_default: !self.vault_locked,
            on_saved_refs,
        };
        open_profile_editor_with_vault(
            ProfileEditorOptions {
                theme: self.theme.clone(),
                dark: self.dark,
                existing,
                has_secret_ref,
            },
            vd,
            window,
            cx,
        );
    }

    fn open_rename_dialog_for_tab(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| {
                t.custom_title
                    .clone()
                    .unwrap_or_else(|| t.profile.name.clone())
            })
            .unwrap_or_default();
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let tid = tab_id.to_string();
        open_rename_dialog(
            RenameDialogSpec {
                initial: &initial,
                title: "重命名标签",
            },
            Arc::new(move |new_title: String, cx| {
                let title_c = new_title.clone();
                let tid_c = tid.clone();
                update_in_window(&weak, win, cx, move |this, _w, cx| {
                    if let Some(tab) = this.tabs.tabs.iter_mut().find(|t| t.id == tid_c) {
                        let trimmed = title_c.trim().to_string();
                        tab.custom_title = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed)
                        };
                    }
                    this.schedule_persist_workspace();
                    cx.notify();
                });
            }),
            window,
            cx,
        );
    }

    fn open_group_dialog_for_tab(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.group_tag.clone())
            .unwrap_or_default();
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let tid = tab_id.to_string();
        open_rename_dialog(
            RenameDialogSpec {
                initial: &initial,
                title: "设置标签分组标记",
            },
            Arc::new(move |new_tag: String, cx| {
                let tag_c = new_tag.clone();
                let tid_c = tid.clone();
                update_in_window(&weak, win, cx, move |this, _w, cx| {
                    if let Some(tab) = this.tabs.tabs.iter_mut().find(|t| t.id == tid_c) {
                        let trimmed = tag_c.trim().to_string();
                        tab.group_tag = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed)
                        };
                    }
                    this.schedule_persist_workspace();
                    cx.notify();
                });
            }),
            window,
            cx,
        );
    }
}

/// 在点击、菜单或订阅回调里安全地回到 ShellView：这些回调本身已借用 Window，
/// 重入 `cx.update_window` 会直接报错。统一经 `cx.defer` 延后到本轮事件分发完成后再执行。
pub(crate) fn update_in_window(
    weak: &gpui_kit::WeakEntity<ShellView>,
    win: AnyWindowHandle,
    cx: &mut App,
    f: impl FnOnce(&mut ShellView, &mut Window, &mut Context<ShellView>) + 'static,
) {
    let weak = weak.clone();
    cx.defer(move |cx| {
        if let Err(err) = cx.update_window(win, move |_, window, cx| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |this, cx| f(this, window, cx));
            }
        }) {
            tracing::warn!("update shell window deferred closure failed: {err}");
        }
    });
}
