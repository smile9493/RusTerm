//! 原生多会话工作区主视图 `ShellView`：组合侧栏、标签条、二叉树分屏终端、弹窗队列、
//! 工作区持久化、tmux 启动流程与断线自动重连。

mod chrome;
mod legacy_import_ui;
mod persistence;
mod sessions;
mod splits;
mod tabs_ctrl;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Context, Entity, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Window, div, px,
};
use rus_term_core::{CoreEvent, CoreHandle};
use rus_term_view_logic::model::{AppSettings, ConnectionProfile};
use rus_term_view_logic::storage::{DataPaths, DebouncedStorage, StoredConnection};
use rus_term_view_logic::tabs_model::{TabModel, TabsModel};

use crate::connect_bar::ConnectBarState;
use crate::dialogs::{
    DialogQueue, HostKeyDialogData, KbdDialogData, QueuedPrompt, cancel_queued_prompt,
    present_queued_prompt,
};
use crate::panels::sidebar::{SidebarState, render_sidebar};
use crate::session_controller::SessionController;
use crate::split_resize_overlay::{BoundsCell, DragSlot, new_bounds_cell, new_drag_slot};
use crate::terminal_view::TerminalView;
use crate::theme::{AppTheme, color};

pub struct ShellView {
    pub dark: bool,
    pub theme: AppTheme,
    pub paths: DataPaths,
    pub settings: AppSettings,
    pub stored_connections: Vec<StoredConnection>,
    pub connections_dirty: bool,
    pub connections_readonly: bool,
    pub storage: DebouncedStorage,
    pub tabs: TabsModel,
    pub terminals: HashMap<String, Entity<TerminalView>>,
    pub last_grid: HashMap<String, (u16, u16)>,
    pub sidebar: SidebarState,
    pub sidebar_visible: bool,
    pub connect_bar: Entity<ConnectBarState>,
    pub connect_bar_visible: bool,
    pub controller: SessionController,
    pub dialog_queue: DialogQueue,
    pub window_handle: AnyWindowHandle,
    pub bounds_cell: BoundsCell,
    pub drag_slot: DragSlot,
    pub status: String,
    pub error: Option<String>,
    pub reconnecting_tabs: HashSet<String>,
    pub vault_locked: bool,
    pub passphrase_cache: HashMap<String, String>,
    pub import_overlay: Option<legacy_import_ui::ImportOverlayState>,
    pub import_dir_input: Option<gpui_kit::Entity<gpui_kit::component::input::InputState>>,
}

impl ShellView {
    pub fn new(
        core: CoreHandle,
        data_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let theme = AppTheme::load();
        let paths = DataPaths::new(data_dir.clone());
        let mut error = None;
        let (stored_connections, connections_readonly) =
            match rus_term_view_logic::storage::load_connections(&paths) {
                Ok(list) => (list, false),
                Err(err) => {
                    error = Some(format!(
                        "connections.json 读取失败（已禁止自动覆盖）：{err}"
                    ));
                    (Vec::new(), true)
                }
            };
        let settings = match rus_term_view_logic::storage::load_settings(&paths) {
            Ok(s) => s,
            Err(err) => {
                if error.is_none() {
                    error = Some(format!("settings.json 读取失败：{err}"));
                }
                AppSettings::default()
            }
        };
        let ws = rus_term_view_logic::storage::load_workspace(&paths).unwrap_or_default();

        let dark = match settings.theme_mode.as_deref() {
            Some("dark") => true,
            Some("light") => false,
            _ => window.appearance() == gpui_kit::WindowAppearance::Dark,
        };
        let controller = SessionController::new(core.clone());
        let connect_bar = cx.new(|cx| ConnectBarState::new(window, cx));
        let sidebar = SidebarState::new(window, cx);
        let tabs_model = TabsModel::restore_from_workspace(&ws);

        let mut view = Self {
            dark,
            theme,
            paths,
            settings,
            stored_connections,
            connections_dirty: false,
            connections_readonly,
            storage: DebouncedStorage::new(),
            tabs: tabs_model,
            terminals: HashMap::new(),
            last_grid: HashMap::new(),
            sidebar,
            sidebar_visible: true,
            connect_bar,
            connect_bar_visible: true,
            controller,
            dialog_queue: DialogQueue::new(),
            window_handle: window.window_handle(),
            bounds_cell: new_bounds_cell(),
            drag_slot: new_drag_slot(),
            status: "就绪".into(),
            error,
            reconnecting_tabs: HashSet::new(),
            vault_locked: false,
            passphrase_cache: HashMap::new(),
            import_overlay: None,
            import_dir_input: None,
        };
        view.ensure_terminals_for_existing_tabs(cx);
        let restored: Vec<(String, Vec<String>, HashMap<String, String>)> = view
            .tabs
            .tabs
            .iter()
            .map(|t| (t.id.clone(), t.leaves(), t.tmux_targets.clone()))
            .collect();
        for (tab_id, leaves, targets) in restored {
            view.launch_tab_panes(&tab_id, &leaves, &targets, cx);
        }
        if let Some(first) = view.tabs.active_tab().map(|t| t.active_pane_key.clone()) {
            view.focus_pane(&first, window, cx);
        }
        window.on_window_should_close(cx, move |_, _| true);
        cx.on_release(move |this, _cx| {
            this.controller.release_all();
            this.storage.flush_now();
            let _ = this.persist_workspace_now();
            let _ = this.persist_connections_now();
            this.storage.flush_now();
        })
        .detach();
        view
    }

    pub fn ensure_terminals_for_existing_tabs(&mut self, cx: &mut Context<Self>) {
        let all_panes: Vec<String> = self.tabs.tabs.iter().flat_map(TabModel::leaves).collect();
        for pid in all_panes {
            self.ensure_terminal(&pid, cx);
        }
    }

    pub(crate) fn ensure_terminal(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        if self.terminals.contains_key(pane_id) {
            return;
        }
        let core = self.controller.core.clone();
        let weak = cx.weak_entity();
        let pid = pane_id.to_string();
        let term = cx.new(move |cx| {
            let mut t = TerminalView::new_with_core(core, cx);
            t.dark = false;
            let weak_cb = weak.clone();
            let pid_cb = pid.clone();
            t.on_activate_pane = Some(std::rc::Rc::new(move |_window, app| {
                let weak_cb = weak_cb.clone();
                let pid_inner = pid_cb.clone();
                app.defer(move |cx| {
                    let _ = weak_cb.update(cx, |view, cx| {
                        view.set_active_pane_local(&pid_inner, cx);
                    });
                });
            }));
            t
        });
        self.terminals.insert(pane_id.to_string(), term);
    }

    pub(crate) fn set_active_pane_local(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        if let Some(idx) = self
            .tabs
            .tabs
            .iter()
            .position(|t| t.layout.contains(pane_id))
        {
            self.tabs.active_index = idx;
            self.tabs.tabs[idx].active_pane_key = pane_id.to_string();
        }
        cx.notify();
    }

    pub fn focus_pane(&mut self, pane_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(idx) = self
            .tabs
            .tabs
            .iter()
            .position(|t| t.layout.contains(pane_id))
        {
            self.tabs.active_index = idx;
            self.tabs.tabs[idx].active_pane_key = pane_id.to_string();
        }
        if let Some(term) = self.terminals.get(pane_id) {
            term.update(cx, |t, cx| t.focus(window, cx));
        }
        cx.notify();
    }

    pub fn handle_core_events(
        &mut self,
        events: Vec<CoreEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for ev in events {
            self.handle_prompt_event(&ev);
            let effects = self.controller.handle_event(&ev);
            self.apply_pane_effects(effects, window, cx);
        }
        self.pump_dialog_queue(cx);
        self.schedule_persist_workspace();
        self.check_grid_resize(window, cx);
        cx.notify();
    }

    fn handle_prompt_event(&mut self, ev: &CoreEvent) {
        match ev {
            CoreEvent::HostKeyPrompt {
                id,
                session_id,
                host,
                port,
                fingerprint,
                algorithm,
                changed,
                ..
            } => {
                let pane_id = self
                    .pane_for_session_or_conn(session_id)
                    .unwrap_or_default();
                self.dialog_queue.push_unique(QueuedPrompt::HostKey {
                    key: format!("{pane_id}:{session_id}"),
                    data: HostKeyDialogData {
                        id: id.clone(),
                        host: host.clone(),
                        port: *port,
                        fingerprint: fingerprint.clone(),
                        algorithm: algorithm.clone(),
                        changed: *changed,
                    },
                });
            }
            CoreEvent::KbdPrompt {
                id,
                session_id,
                name,
                instructions,
                prompts,
            } => {
                let pane_id = self
                    .pane_for_session_or_conn(session_id)
                    .unwrap_or_default();
                self.dialog_queue.push_unique(QueuedPrompt::Kbd {
                    key: format!("{pane_id}:{session_id}"),
                    data: KbdDialogData {
                        id: id.clone(),
                        name: name.clone(),
                        instructions: instructions.clone(),
                        prompts: prompts.clone(),
                    },
                });
            }
            CoreEvent::PassphrasePrompt {
                id,
                session_id,
                prompt,
            } => {
                let pane_id = self
                    .pane_for_session_or_conn(session_id)
                    .unwrap_or_default();
                self.dialog_queue.push_unique(QueuedPrompt::Passphrase {
                    key: format!("{pane_id}:{session_id}"),
                    id: id.clone(),
                    prompt: prompt.clone(),
                });
            }
            _ => {}
        }
    }

    fn pane_for_session_or_conn(&self, session_or_conn: &str) -> Option<String> {
        if let Some((pid, _)) = self.controller.pty_to_pane.get(session_or_conn) {
            return Some(pid.clone());
        }
        for (tid, tc) in &self.controller.tabs {
            if tc.connection_id == session_or_conn {
                return self
                    .tabs
                    .tabs
                    .iter()
                    .find(|t| &t.id == tid)
                    .map(|t| t.active_pane_key.clone());
            }
        }
        None
    }

    pub fn pump_dialog_queue(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.defer(move |cx| {
            let busy_or_opened = cx.update_window(win, |_, window, app| {
                if let Some(view) = weak.upgrade() {
                    view.update(app, |this, app_cx| {
                        if this.dialog_queue.is_busy() || window.has_active_dialog(app_cx) {
                            return true;
                        }
                        let Some(item) = this.dialog_queue.pop_next() else {
                            return true;
                        };
                        let core = this.controller.core.clone();
                        let theme = this.theme.clone();
                        let dark = this.dark;
                        let weak_closed = app_cx.weak_entity();
                        let win_closed = win;
                        let closed_cb: crate::dialogs::ClosedCallback =
                            Arc::new(move |_confirmed: bool, _w: &mut Window, cx: &mut App| {
                                let weak_closed = weak_closed.clone();
                                cx.defer(move |cx| {
                                    let _ = cx.update_window(win_closed, |_, window, app| {
                                        if let Some(v) = weak_closed.upgrade() {
                                            v.update(app, |this, cx| {
                                                let has_more = this
                                                    .dialog_queue
                                                    .on_closed(&this.controller.core);
                                                if has_more {
                                                    this.pump_dialog_queue(cx);
                                                }
                                                this.schedule_persist_workspace();
                                                if let Some(ap) = this
                                                    .tabs
                                                    .active_tab()
                                                    .map(|t| t.active_pane_key.clone())
                                                {
                                                    this.focus_pane(&ap, window, cx);
                                                }
                                                cx.notify();
                                            });
                                        }
                                    });
                                });
                            });
                        let id: DialogId = present_queued_prompt(
                            item, core, &theme, dark, window, app_cx, closed_cb,
                        );
                        this.dialog_queue.set_active_dialog_id(id);
                        true
                    })
                } else {
                    true
                }
            });
            if busy_or_opened.is_err() {
                tracing::warn!("failed to pump dialog queue: window unavailable");
            }
        });
    }

    pub fn cancel_prompts_for_pane(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let removed = self.dialog_queue.remove_for_pane(pane_id);
        for item in removed {
            cancel_queued_prompt(&self.controller.core, item);
        }
        let core = self.controller.core.clone();
        let pid = pane_id.to_string();
        let win = self.window_handle;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, app| {
                if let Some(v) = weak.upgrade() {
                    v.update(app, |this, inner_cx| {
                        this.dialog_queue
                            .close_active_for_pane(&pid, &core, window, inner_cx);
                    });
                }
            });
        });
    }

    pub fn save_all_now(&mut self) {
        self.storage.flush_now();
        let _ = self.persist_connections_now();
        let _ = self.persist_workspace_now();
        self.persist_settings_now();
        self.storage.flush_now();
    }

    pub fn profile_by_id(&self, profile_id: &str) -> Option<ConnectionProfile> {
        self.stored_connections
            .iter()
            .find(|c| c.profile.id.as_deref() == Some(profile_id))
            .map(|c| c.profile.clone())
    }

    pub fn is_shell_locked(&self) -> bool {
        self.vault_locked
    }

    pub fn profile_has_stored_password(&self, profile: &ConnectionProfile) -> bool {
        crate::vault_bridge::profile_has_resolved_auth(
            &self.paths.root,
            &self.stored_connections,
            profile,
            None,
            !self.vault_locked,
        )
    }

    pub fn resolved_auth_for(
        &self,
        profile: &ConnectionProfile,
    ) -> rus_term_core::auth::AuthParams {
        let runtime_pass = if self.vault_locked {
            None
        } else {
            self.controller.secret_for(profile)
        };
        let mut resolved = crate::vault_bridge::resolve_secrets(
            &self.paths.root,
            &self.stored_connections,
            profile,
            self.passphrase_cache
                .get(&profile.stable_id())
                .map(String::as_str),
            !self.vault_locked,
        );
        resolved.password = runtime_pass
            .map(|s| zeroize::Zeroizing::new(s.to_string()))
            .or(resolved.password);
        crate::vault_bridge::auth_params_with_vault(profile, None, &resolved)
    }

    pub(crate) fn close_pane_internal(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        self.cancel_prompts_for_pane(pane_id, cx);
        let (tab_id, remaining) = self.tabs.close_pane_in(pane_id);
        if let Some(term) = self.terminals.remove(pane_id) {
            term.update(cx, |t, _| t.clear_session());
        }
        self.controller.close_pane(pane_id);
        self.last_grid.remove(pane_id);
        if tab_id.is_empty() {
            return;
        }
        if remaining.is_empty() {
            self.controller.close_tab(&tab_id);
            self.reconnecting_tabs.remove(&tab_id);
        }
        self.schedule_persist_workspace();
        cx.notify();
    }
}

impl Render for ShellView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for term in self.terminals.values() {
            term.update(cx, |t, _| t.dark = self.dark);
        }
        let pal = self.theme.palette(self.dark).clone();
        let sidebar_input = self.build_sidebar_input(cx);
        let connecting_any = self.controller.tabs.values().any(|t| t.connecting);
        let connect_bar_entity = self.connect_bar.clone();
        let theme = self.theme.clone();
        let dark = self.dark;
        let show_quick = self.connect_bar_visible;
        let show_sidebar = self.sidebar_visible;

        let body = if show_sidebar {
            render_sidebar(&self.sidebar, &sidebar_input, cx)
        } else {
            div().w(px(0.)).into_any_element()
        };
        let workspace_area = self.render_workspace_body(&pal, cx);
        let mut root_with_body = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(&pal.window_bg))
            .text_color(color(&pal.ink))
            .font_family(theme.sans_font.clone())
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_workspace_key(ev, window, cx);
            }))
            .child(self.title_bar(&pal, cx))
            .child(self.tab_strip_bar(&pal, cx));
        if show_quick {
            let on_toggle_auth = cx.listener(|this, _, window, cx| {
                this.connect_bar
                    .update(cx, |bar, cx| bar.cycle_auth_mode(window, cx));
                cx.notify();
            });
            let on_submit = cx.listener(|this, _, window, cx| {
                this.quick_connect_new_tab(window, cx);
            });
            let quick_bar = connect_bar_entity.read(cx).render_bar(
                &theme,
                dark,
                connecting_any,
                on_toggle_auth,
                on_submit,
            );
            root_with_body = root_with_body.child(quick_bar);
        }
        root_with_body
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(body)
                    .child(div().flex_1().min_w(px(0.)).h_full().child(workspace_area)),
            )
            .child(self.status_bar(&pal, cx))
            .children(self.render_import_overlay(cx))
            .into_any_element()
    }
}
