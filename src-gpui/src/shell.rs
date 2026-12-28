//! 原生多会话工作区主视图 `ShellView`：组合侧栏、标签条、二叉树分屏终端、弹窗队列、
//! 工作区持久化、tmux 启动流程与断线自动重连。

mod persistence;
mod sessions;
mod splits;
mod tabs_ctrl;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::TitleBar;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, Styled, Window, div, px,
};
use rus_term_core::{CoreEvent, CoreHandle};
use rus_term_view_logic::model::{AppSettings, ConnectionProfile, TabTitleMode};
use rus_term_view_logic::split_layout::{NavDir, SplitDir};
use rus_term_view_logic::storage::{DataPaths, DebouncedStorage, StoredConnection};
use rus_term_view_logic::tabs_model::{TabModel, TabsModel};

use crate::connect_bar::ConnectBarState;
use crate::dialogs::{
    DialogQueue, HostKeyDialogData, KbdDialogData, QueuedPrompt, cancel_queued_prompt,
    present_queued_prompt,
};
use crate::panels::sidebar::{SidebarState, render_sidebar};
use crate::session_controller::{PanePhase, SessionController};
use crate::split_resize_overlay::{BoundsCell, DragSlot, new_bounds_cell, new_drag_slot};
use crate::tabs::{TabEntry, render_tab_bar};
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

    fn title_bar(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        TitleBar::new()
            .h(px(44.))
            .bg(color(&pal.layer_strong))
            .border_b_1()
            .border_color(color(&pal.stroke_strong))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("toggle-sidebar")
                            .label(if self.sidebar_visible {
                                "侧栏 ◀"
                            } else {
                                "侧栏 ▶"
                            })
                            .compact()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_visible = !this.sidebar_visible;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_sm()
                            .text_color(color(&pal.ink))
                            .child("RusTerm"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(color(&pal.ink3))
                            .child("原生多会话工作区"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("toggle-quick-bar")
                            .label("快速连接")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.connect_bar_visible = !this.connect_bar_visible;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("toggle-auto-reconnect")
                            .label(if self.settings.auto_reconnect {
                                "自动重连：开"
                            } else {
                                "自动重连：关"
                            })
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.auto_reconnect = !this.settings.auto_reconnect;
                                this.persist_settings_now();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("toggle-title-mode")
                            .label(match self.settings.tab_title_mode {
                                TabTitleMode::Osc => "标题：OSC",
                                TabTitleMode::Profile => "标题：连接名",
                            })
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.tab_title_mode = match this.settings.tab_title_mode {
                                    TabTitleMode::Osc => TabTitleMode::Profile,
                                    TabTitleMode::Profile => TabTitleMode::Osc,
                                };
                                this.persist_settings_now();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("split-row-btn")
                            .label("左右分屏")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.split_active_pane(SplitDir::Row, window, cx);
                            })),
                    )
                    .child(
                        Button::new("split-col-btn")
                            .label("上下分屏")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.split_active_pane(SplitDir::Col, window, cx);
                            })),
                    )
                    .child(
                        Button::new("toggle-theme")
                            .label(if self.dark { "浅色" } else { "深色" })
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dark = !this.dark;
                                this.settings.theme_mode =
                                    Some(if this.dark { "dark" } else { "light" }.into());
                                this.persist_settings_now();
                                cx.notify();
                            })),
                    ),
            )
    }

    fn tab_strip_bar(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let entries: Vec<TabEntry> = self
            .tabs
            .tabs
            .iter()
            .map(|t| {
                let connected = self.controller.is_tab_connected(&t.id);
                let connecting = self
                    .controller
                    .tabs
                    .get(&t.id)
                    .is_some_and(|tc| tc.connecting);
                let osc = t.osc_titles.get(&t.active_pane_key).cloned().or_else(|| {
                    self.terminals
                        .get(&t.active_pane_key)
                        .map(|term| term.read(cx).title().to_string())
                });
                TabEntry {
                    id: t.id.clone(),
                    profile_name: t.profile.name.clone(),
                    custom_title: t.custom_title.clone(),
                    group_tag: t.group_tag.clone(),
                    osc_title: osc,
                    connected,
                    connecting,
                }
            })
            .collect();
        let actions = self.tab_actions(cx);
        div()
            .h(px(36.))
            .w_full()
            .flex()
            .items_center()
            .bg(color(&pal.layer_strong))
            .border_b_1()
            .border_color(color(&pal.stroke))
            .child(div().flex_1().min_w(px(0.)).h_full().child(render_tab_bar(
                &entries,
                self.tabs.active_tab_id().as_deref(),
                self.settings.tab_title_mode,
                self.settings.tab_group_tags,
                pal,
                actions,
            )))
            .into_any_element()
    }

    fn status_bar(&self, pal: &rus_term_view_logic::Palette, cx: &App) -> impl IntoElement {
        let active = self.tabs.active_tab();
        let mut size_text = String::from("80×24");
        let mut rtt_text = String::from("RTT -");
        let mut state_text = String::from("未连接");
        if let Some(tab) = active {
            if let Some(term) = self.terminals.get(&tab.active_pane_key) {
                let g = term.read(cx).grid_size;
                size_text = format!("{}×{}", g.cols, g.rows);
            }
            if let Some(p) = self.controller.panes.get(&tab.active_pane_key) {
                state_text = match &p.phase {
                    PanePhase::Open => "已连接".into(),
                    PanePhase::Connecting => "连接中…".into(),
                    PanePhase::Disconnected(_) => "已断线".into(),
                    PanePhase::Exited => "Shell 已退出".into(),
                    PanePhase::Failed(_) => "连接失败".into(),
                };
            }
            let rtt = self
                .controller
                .panes
                .get(&tab.active_pane_key)
                .and_then(|p| p.rtt_ms)
                .or_else(|| self.controller.tabs.get(&tab.id).and_then(|t| t.rtt_ms));
            if let Some(r) = rtt {
                rtt_text = format!("RTT {r} ms");
            }
        }
        let left = self.error.clone().unwrap_or_else(|| self.status.clone());
        div()
            .h(px(28.))
            .px(px(14.))
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(color(&pal.stroke))
            .bg(color(&pal.layer))
            .text_xs()
            .text_color(color(&pal.ink3))
            .child(div().child(SharedString::from(left)))
            .child(div().child(format!(
                "{state_text} · {size_text} · {rtt_text} · {} 标签",
                self.tabs.tabs.len()
            )))
    }

    fn handle_workspace_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let k = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if m.control && m.shift {
            match k {
                "d" => {
                    cx.stop_propagation();
                    self.split_active_pane(SplitDir::Row, window, cx);
                    return;
                }
                "e" => {
                    cx.stop_propagation();
                    self.split_active_pane(SplitDir::Col, window, cx);
                    return;
                }
                "t" => {
                    cx.stop_propagation();
                    self.reopen_closed_tab(window, cx);
                    return;
                }
                "b" => {
                    cx.stop_propagation();
                    self.sidebar_visible = !self.sidebar_visible;
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if m.control && !m.alt && k == "tab" {
            cx.stop_propagation();
            self.cycle_tab(if m.shift { -1 } else { 1 }, window, cx);
            return;
        }
        if m.alt && !m.control {
            let nav = match k {
                "left" => Some(NavDir::Left),
                "right" => Some(NavDir::Right),
                "up" => Some(NavDir::Up),
                "down" => Some(NavDir::Down),
                _ => None,
            };
            if let Some(dir) = nav {
                cx.stop_propagation();
                self.navigate_active_pane(dir, window, cx);
                return;
            }
            if k == "enter" {
                cx.stop_propagation();
                self.toggle_maximize_active(cx);
            }
        }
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

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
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
            let quick_bar: gpui_kit::AnyElement = connect_bar_entity.read(cx).render_bar(
                &theme,
                dark,
                connecting_any,
                on_toggle_auth,
                on_submit,
            );
            root = root.child(quick_bar);
        }
        let body = if show_sidebar {
            render_sidebar(&self.sidebar, &sidebar_input, cx)
        } else {
            div().w(px(0.)).into_any_element()
        };
        let workspace_area = self.render_workspace_body(&pal, cx);
        root.child(
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .child(body)
                .child(div().flex_1().min_w(px(0.)).h_full().child(workspace_area)),
        )
        .child(self.status_bar(&pal, cx))
    }
}
