//! ShellView 的右侧片段/历史面板状态、统一片段执行 `run_snippet`、快捷键分发与跨机历史搜索。

use gpui_kit::component::input::InputEvent;
use gpui_kit::{App, AppContext as _, Context, Window};
use rus_term_view_logic::history::add_history_entry;
use rus_term_view_logic::model::{ConnectionProfile, EnvLevel, conn_key_for_profile};
use rus_term_view_logic::snippet_packs::{
    delete_user_snippet, import_pack_file, list_all_snippets, pack_info_list, remove_imported_pack,
    set_pack_enabled, upsert_user_snippet,
};
use rus_term_view_logic::snippets::{
    Snippet, SnippetRisk, SnippetVars, expand_snippet_vars, shortcut_matches,
};

use crate::dialogs_extra::{ConfirmDialogSpec, open_confirm_dialog};
use crate::panels::history::{
    CrossHistorySearchState, HistoryPanelState, render_cross_history_overlay, render_history_panel,
};
use crate::panels::snippets::{SnippetsPanelState, render_snippets_panel};

use super::ShellView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightPanelKind {
    Snippets,
    History,
}

pub struct RightPanels {
    pub kind: Option<RightPanelKind>,
    pub snippets: SnippetsPanelState,
    pub history: HistoryPanelState,
    pub cross_history: Option<CrossHistorySearchState>,
    pub cross_history_subscribed: bool,
}

impl RightPanels {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            kind: None,
            snippets: SnippetsPanelState::new(window, cx),
            history: HistoryPanelState::new(window, cx),
            cross_history: None,
            cross_history_subscribed: false,
        }
    }
}

impl ShellView {
    pub fn toggle_right_panel(&mut self, kind: RightPanelKind, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        self.right_panels.kind = if self.right_panels.kind == Some(kind) {
            None
        } else {
            Some(kind)
        };
        cx.notify();
    }

    pub fn close_right_panel(&mut self, cx: &mut Context<Self>) {
        self.right_panels.kind = None;
        cx.notify();
    }

    pub fn toggle_snippet_packs_view(&mut self, cx: &mut Context<Self>) {
        self.right_panels.snippets.show_packs = !self.right_panels.snippets.show_packs;
        self.right_panels.snippets.editor = None;
        cx.notify();
    }

    pub fn set_snippet_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        self.right_panels.snippets.group_filter = group;
        cx.notify();
    }

    pub fn set_pack_enabled_ui(&mut self, pack_id: &str, enabled: bool, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止修改片段包".into();
            cx.notify();
            return;
        }
        let result = set_pack_enabled(&self.paths.root, pack_id, enabled);
        self.right_panels.snippets.hint = result.err();
        cx.notify();
    }

    pub fn remove_imported_pack_ui(&mut self, pack_id: &str, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        let result = remove_imported_pack(&self.paths.root, pack_id);
        self.right_panels.snippets.hint = result.err();
        cx.notify();
    }

    pub fn import_snippet_pack(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止导入片段包".into();
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择片段包 JSON".into()),
        });
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(first) = paths.first().cloned()
            {
                app.update(|cx| {
                    cx.defer(move |cx| {
                        let _ = cx.update_window(win, move |_, _window, app| {
                            if let Some(view) = weak.upgrade() {
                                view.update(app, |this, cx| {
                                    if this.lock_state.locked {
                                        return;
                                    }
                                    let r = import_pack_file(&this.paths.root, &first);
                                    this.right_panels.snippets.hint = Some(match r {
                                        Ok(p) => format!(
                                            "已导入「{}」（默认禁用，请在指令包列表开启）",
                                            p.name
                                        ),
                                        Err(e) => e,
                                    });
                                    cx.notify();
                                });
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }

    pub fn open_snippet_editor(
        &mut self,
        snippet: Option<Snippet>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked {
            return;
        }
        match snippet {
            Some(s) => self.right_panels.snippets.open_editor(&s, window, cx),
            None => self.right_panels.snippets.empty_editor(window, cx),
        }
        self.right_panels.kind = Some(RightPanelKind::Snippets);
        cx.notify();
    }

    pub fn close_snippet_editor(&mut self, cx: &mut Context<Self>) {
        self.right_panels.snippets.editor = None;
        cx.notify();
    }

    pub fn cycle_editor_risk(&mut self, cx: &mut Context<Self>) {
        if let Some(ed) = self.right_panels.snippets.editor.as_mut() {
            ed.risk = match ed.risk {
                SnippetRisk::Read => SnippetRisk::Mutate,
                SnippetRisk::Mutate => SnippetRisk::Deploy,
                SnippetRisk::Deploy => SnippetRisk::Read,
            };
        }
        cx.notify();
    }

    pub fn toggle_editor_no_enter(&mut self, cx: &mut Context<Self>) {
        if let Some(ed) = self.right_panels.snippets.editor.as_mut() {
            ed.no_enter = !ed.no_enter;
        }
        cx.notify();
    }

    pub fn toggle_editor_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(ed) = self.right_panels.snippets.editor.as_mut() {
            ed.confirm = !ed.confirm;
        }
        cx.notify();
    }

    pub fn save_snippet_editor(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            self.right_panels.snippets.hint = Some("锁屏状态下禁止修改片段".into());
            cx.notify();
            return;
        }
        let Some(ed) = self.right_panels.snippets.editor.as_ref() else {
            return;
        };
        let input = Snippet {
            id: ed.id.clone(),
            name: ed.name.read(cx).value().to_string(),
            command: ed.command.read(cx).value().to_string(),
            group: Some(ed.group.read(cx).value().to_string()).filter(|s| !s.trim().is_empty()),
            shortcut: Some(ed.shortcut.read(cx).value().to_string())
                .filter(|s| !s.trim().is_empty()),
            no_enter: ed.no_enter,
            confirm: ed.confirm,
            risk: ed.risk,
            pack_id: None,
        };
        match upsert_user_snippet(&self.paths.root, input) {
            Ok(_) => {
                self.right_panels.snippets.editor = None;
                self.right_panels.snippets.hint = None;
            }
            Err(err) => self.right_panels.snippets.hint = Some(err),
        }
        cx.notify();
    }

    pub fn delete_snippet_ui(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        if let Err(err) = delete_user_snippet(&self.paths.root, id) {
            self.right_panels.snippets.hint = Some(err);
        }
        cx.notify();
    }

    pub(crate) fn open_cross_history_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked {
            return;
        }
        if self.right_panels.cross_history.is_none() {
            self.right_panels.cross_history = Some(CrossHistorySearchState::new(window, cx));
            self.right_panels.cross_history_subscribed = false;
        }
        cx.notify();
    }

    pub fn close_cross_history_search(&mut self, cx: &mut Context<Self>) {
        self.right_panels.cross_history = None;
        self.right_panels.cross_history_subscribed = false;
        cx.notify();
    }

    pub fn render_cross_history_if_open(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        if self.lock_state.locked {
            return None;
        }
        if let Some(state) = self.right_panels.cross_history.as_ref() {
            let inp = state.input.clone();
            if !self.right_panels.cross_history_subscribed {
                self.right_panels.cross_history_subscribed = true;
                cx.subscribe(&inp, |this, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.cross_history_enter(cx);
                    }
                })
                .detach();
            }
        }
        let state_ref = self.right_panels.cross_history.as_ref()?;
        Some(render_cross_history_overlay(
            state_ref,
            &self.paths.root,
            &self.theme,
            self.dark,
            self.lock_state.locked,
            &cx.weak_entity(),
            cx,
        ))
    }

    pub fn render_right_panel(&mut self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        if self.lock_state.locked {
            return None;
        }
        let kind = self.right_panels.kind?;
        let weak = cx.weak_entity();
        let el = match kind {
            RightPanelKind::Snippets => {
                let items = list_all_snippets(&self.paths.root);
                let packs = pack_info_list(&self.paths.root);
                render_snippets_panel(
                    &self.right_panels.snippets,
                    &items,
                    &packs,
                    &self.theme,
                    self.dark,
                    &weak,
                    cx,
                )
            }
            RightPanelKind::History => {
                let profile = self.active_profile(cx);
                let ck = profile
                    .as_ref()
                    .map(conn_key_for_profile)
                    .unwrap_or_default();
                render_history_panel(
                    &crate::panels::history::HistoryPanelView {
                        state: &self.right_panels.history,
                        conn_key: &ck,
                        root_dir: &self.paths.root,
                        theme: &self.theme,
                        dark: self.dark,
                        locked: self.lock_state.locked,
                    },
                    &weak,
                    cx,
                )
            }
        };
        Some(el)
    }

    pub fn active_profile(&self, _cx: &App) -> Option<ConnectionProfile> {
        self.tabs.active_tab().map(|t| t.profile.clone())
    }

    pub fn snippet_vars_for_active(&self, cx: &App) -> SnippetVars {
        match self.active_profile(cx) {
            Some(p) => SnippetVars {
                host: p.host,
                user: p.username.unwrap_or_default(),
                port: p.port.unwrap_or(22).to_string(),
                name: p.name,
            },
            None => SnippetVars::default(),
        }
    }

    /// 统一片段执行入口：片段单击与快捷键共用，处理风险确认、`noEnter` 与生产护栏。
    pub fn run_snippet(&mut self, id: &str, insert_only: bool, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            self.status = "锁屏状态下拒绝执行片段".into();
            cx.notify();
            return;
        }
        let Some(snippet) = list_all_snippets(&self.paths.root)
            .into_iter()
            .find(|s| s.id == id)
        else {
            return;
        };
        let vars = self.snippet_vars_for_active(cx);
        let expanded = expand_snippet_vars(&snippet.command, &vars);
        let text = if snippet.effective_no_enter(insert_only) {
            expanded
        } else {
            format!("{expanded}\r")
        };
        let env_prod = self.active_profile(cx).and_then(|p| p.env_level) == Some(EnvLevel::Prod);
        if snippet.needs_confirm(insert_only, env_prod) {
            self.confirm_snippet_send(text, snippet.name.clone(), cx);
        } else {
            self.insert_text_into_active_pane(&text, cx);
        }
    }

    pub fn dispatch_snippet_shortcut(
        &mut self,
        ev: &gpui_kit::KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.lock_state.locked {
            return false;
        }
        let ks = &ev.keystroke;
        for s in list_all_snippets(&self.paths.root) {
            if let Some(combo) = &s.shortcut
                && shortcut_matches(
                    ks.modifiers.control,
                    ks.modifiers.shift,
                    ks.modifiers.alt,
                    &ks.key,
                    combo,
                )
            {
                self.run_snippet(&s.id, false, cx);
                return true;
            }
        }
        false
    }

    pub fn insert_text_into_active_pane(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            self.status = "锁屏状态下拒绝插入".into();
            cx.notify();
            return;
        }
        let Some(tab) = self.tabs.active_tab() else {
            self.status = "当前没有已连接的终端可插入".into();
            cx.notify();
            return;
        };
        let pid = tab.active_pane_key.clone();
        let weak_self = self
            .terminals
            .get(&pid)
            .map(gpui_kit::Entity::downgrade)
            .unwrap_or_else(|| panic!("terminal entity must exist for active pane"));
        if let Some(term) = self.terminals.get(&pid).cloned() {
            if term.read(cx).is_guard_in_flight() {
                self.status = "请等待当前护栏确认完成".into();
                cx.notify();
                return;
            }
            term.update(cx, |t, _| {
                t.send_inserted_text(text, false, weak_self);
            });
            self.status = "已发送到当前终端".into();
        } else {
            self.status = "当前没有已连接的终端可插入".into();
        }
        cx.notify();
    }

    fn confirm_snippet_send(&mut self, text: String, name: String, cx: &mut Context<Self>) {
        let win = self.window_handle;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, app| {
                open_confirm_dialog(
                    ConfirmDialogSpec {
                        title: &format!("确认执行片段「{name}」"),
                        message: "该片段属于变更/部署操作或设置了执行确认，确定发送吗？",
                        confirm_label: "执行",
                        danger: true,
                    },
                    std::sync::Arc::new(move |app| {
                        let t = text.clone();
                        let _ = weak.update(app, |this, cx| {
                            this.insert_text_into_active_pane(&t, cx);
                        });
                    }),
                    window,
                    app,
                );
            });
        });
    }

    pub fn record_startup_for_profile(&self, cmd: &str, profile: &ConnectionProfile) {
        if self.lock_state.locked {
            return;
        }
        for line in cmd.split(['\r', '\n']) {
            let line = line.trim();
            if line.len() >= 2 {
                let _ = add_history_entry(
                    &self.paths.root,
                    rus_term_view_logic::history::NewHistoryEntry {
                        command: line,
                        conn_key: &conn_key_for_profile(profile),
                        profile_id: profile.id.as_deref(),
                        host: Some(&profile.host),
                        name: Some(&profile.name),
                        group: profile.group.as_deref(),
                        source: "startup",
                    },
                    self.lock_state.locked,
                );
            }
        }
    }

    pub fn cross_history_enter(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.right_panels.cross_history.as_ref() else {
            return;
        };
        let q = state.input.read(cx).value().to_string();
        let first = rus_term_view_logic::history::search_history_all(
            &self.paths.root,
            &q,
            1,
            self.lock_state.locked,
        )
        .into_iter()
        .next();
        if let Some(r) = first {
            self.insert_text_into_active_pane(&r.command, cx);
            self.close_cross_history_search(cx);
        }
    }
}
