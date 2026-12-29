//! 标签级共享 SSH 连接、多窗格 PTY 生命周期、事件分发、启动流程与断线自动重连。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use crate::dialogs_extra::open_secret_input_dialog;
use crate::session_controller::{
    PaneEventEffect, PanePhase, build_conn_open_params, build_pane_pty_params,
    is_auto_reconnectable_error, reconnect_backoff_secs,
};
use crate::tmux_flow::start_pane_boot;
use futures_util::future::join_all;
use gpui_kit::{AppContext as _, Context, Window};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile};

use super::ShellView;
use super::tabs_ctrl::update_in_window;

struct TabLaunchSpec {
    tab_id: String,
    connection_id: String,
    generation: u64,
    profile: ConnectionProfile,
    auth: rus_term_core::auth::AuthParams,
    need_connect: bool,
    /// `(pane_id, pty_id, cols, rows)`
    ptys: Vec<(String, String, u16, u16)>,
}

impl ShellView {
    pub fn remember_tmux_target(&mut self, tab_id: &str, pane_id: &str, target: &str) {
        if let Some(tab) = self.tabs.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.tmux_targets
                .insert(pane_id.to_string(), target.to_string());
        }
        if let Some(rt) = self.controller.panes.get_mut(pane_id) {
            rt.tmux_session_name = Some(target.to_string());
        }
        self.schedule_persist_workspace();
    }

    pub fn launch_tab_panes(
        &mut self,
        tab_id: &str,
        pane_ids: &[String],
        targets: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        if pane_ids.is_empty() {
            return;
        }
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止发起新连接，请先解锁".into();
            cx.notify();
            return;
        }
        let Some(profile) = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.profile.clone())
        else {
            return;
        };
        for pid in pane_ids {
            self.ensure_terminal(pid, cx);
            if let Some(t) = targets.get(pid).cloned() {
                self.remember_tmux_target(tab_id, pid, &t);
            }
        }
        if !self.is_shell_locked()
            && profile.auth_kind == AuthKind::Password
            && self
                .controller
                .secret_for(&profile)
                .is_none_or(str::is_empty)
            && !self.profile_has_stored_password(&profile)
        {
            self.prompt_tab_password(tab_id, &profile, pane_ids, targets, cx);
            return;
        }
        self.error = None;
        let spec = self.prepare_tab_launch(tab_id, &profile, pane_ids, targets, cx);
        self.spawn_tab_launch_task(spec, cx);
    }

    fn prompt_tab_password(
        &mut self,
        tab_id: &str,
        profile: &ConnectionProfile,
        pane_ids: &[String],
        targets: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let win = self.window_handle;
        let prof = profile.clone();
        let pids = pane_ids.to_vec();
        let tgts = targets.clone();
        let tid = tab_id.to_string();
        self.status = format!("等待为「{}」输入连接密码…", profile.name);
        cx.defer(move |cx| {
            if let Err(err) = cx.update_window(win, |_, window, cx| {
                open_secret_input_dialog(
                    &format!("连接密码 · {}", prof.name),
                    "密码仅在当前进程内存缓存（用于分屏/重连），不会写入磁盘。取消则不自动连接。",
                    Arc::new(move |pass, cx| {
                        update_in_window(&weak, win, cx, {
                            let pass = pass.clone();
                            let prof = prof.clone();
                            let pids = pids.clone();
                            let tgts = tgts.clone();
                            let tid = tid.clone();
                            move |this, _window, cx| {
                                if pass.is_empty() {
                                    this.status =
                                        format!("「{}」未输入密码，可点击侧栏重连", prof.name);
                                    cx.notify();
                                    return;
                                }
                                this.controller.cache_secret(&prof.stable_id(), pass);
                                this.launch_tab_panes(&tid, &pids, &tgts, cx);
                            }
                        });
                    }),
                    window,
                    cx,
                );
            }) {
                tracing::warn!("open password dialog failed: {err}");
            }
        });
    }

    fn prepare_tab_launch(
        &mut self,
        tab_id: &str,
        profile: &ConnectionProfile,
        pane_ids: &[String],
        targets: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) -> TabLaunchSpec {
        let auth = self.resolved_auth_for(profile);
        let (cid, generation, need_connect) = self.controller.ensure_tab_connection(tab_id, None);
        let mut ptys = Vec::new();
        for pid in pane_ids {
            if !self
                .tabs
                .tabs
                .iter()
                .any(|t| t.id == tab_id && t.layout.contains(pid))
            {
                continue;
            }
            self.controller.pending_close_panes.remove(pid);
            let pty_id = self.controller.prepare_pane_pty(pid, tab_id, generation);
            if let Some(rt) = self.controller.panes.get_mut(pid) {
                rt.tmux_session_name = targets
                    .get(pid)
                    .cloned()
                    .or_else(|| rt.tmux_session_name.clone());
            }
            let (cols, rows) = if let Some(term) = self.terminals.get(pid) {
                let mut size = (120, 30);
                term.update(cx, |t, _| {
                    t.clear_session();
                    t.pending_session_id = Some(pty_id.clone());
                    let g = t.grid_size;
                    size = (g.cols, g.rows);
                });
                size
            } else {
                (120, 30)
            };
            ptys.push((pid.clone(), pty_id, cols, rows));
        }
        TabLaunchSpec {
            tab_id: tab_id.to_string(),
            connection_id: cid,
            generation,
            profile: profile.clone(),
            auth,
            need_connect,
            ptys,
        }
    }

    fn spawn_tab_launch_task(&self, spec: TabLaunchSpec, cx: &mut Context<Self>) {
        let core = self.controller.core.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_this, app| {
            run_tab_launch(core, weak, spec, app).await;
        })
        .detach();
    }

    pub fn on_pane_pty_ready(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let preset = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.tmux_targets.get(pane_id).cloned());
        let profile = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.profile.clone());
        if let Some(rt) = self.controller.panes.get_mut(pane_id) {
            rt.session_id = Some(session_id.to_string());
            rt.phase = PanePhase::Open;
        }
        if let Some(term) = self.terminals.get(pane_id) {
            term.update(cx, |t, cx| t.on_pty_opened(session_id.to_string(), cx));
        }
        if let Some(profile) = profile {
            self.reconnecting_tabs.remove(tab_id);
            self.controller.reset_retry_attempt(tab_id);
            self.status = format!("已连接 · {}", profile.name);
            start_pane_boot(self, pane_id, preset, &profile, cx);
        }
        let _ = tab_id;
    }

    pub fn apply_pane_effects(
        &mut self,
        effects: Vec<PaneEventEffect>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut disconnected_tabs: HashSet<String> = HashSet::new();
        for eff in effects {
            match eff {
                PaneEventEffect::Output {
                    pane_id,
                    session_id,
                    data,
                } => {
                    if let Some(term) = self.terminals.get(&pane_id) {
                        let title = term.update(cx, |t, cx| {
                            if t.session_id.as_deref() != Some(session_id.as_str()) {
                                return t.title().to_string();
                            }
                            t.feed_pty_bytes(&data, cx);
                            t.title().to_string()
                        });
                        if !title.is_empty()
                            && let Some(tab) = self
                                .tabs
                                .tabs
                                .iter_mut()
                                .find(|tb| tb.layout.contains(&pane_id))
                        {
                            tab.osc_titles.insert(pane_id, title);
                        }
                    }
                }
                PaneEventEffect::Disconnected { pane_id } => {
                    if let Some(term) = self.terminals.get(&pane_id) {
                        term.update(cx, |t, _| t.clear_session());
                    }
                    if let Some(tid) = self
                        .controller
                        .panes
                        .get(&pane_id)
                        .map(|p| p.tab_id.clone())
                    {
                        disconnected_tabs.insert(tid);
                    }
                }
                PaneEventEffect::Exited { pane_id, code } => {
                    if let Some(term) = self.terminals.get(&pane_id) {
                        term.update(cx, |t, _| t.clear_session());
                    }
                    self.status = format!("远端 Shell 已退出（code={code:?}），可手动重连");
                }
                PaneEventEffect::Failed { pane_id, message } => {
                    if let Some(term) = self.terminals.get(&pane_id) {
                        term.update(cx, |t, _| t.clear_session());
                    }
                    self.status = format!("会话错误：{message}");
                }
                PaneEventEffect::LatencyUpdated => {}
            }
        }
        for tid in disconnected_tabs {
            self.maybe_schedule_auto_reconnect(&tid, None, cx);
        }
    }

    pub fn maybe_schedule_auto_reconnect(
        &mut self,
        tab_id: &str,
        last_error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked
            || self.vault_locked
            || !self.settings.auto_reconnect
            || self.reconnecting_tabs.contains(tab_id)
        {
            return;
        }
        if let Some(err) = last_error
            && !is_auto_reconnectable_error(err)
        {
            self.status = format!("{err}（请手动重连）");
            return;
        }
        let Some(tab_conn) = self.controller.tabs.get(tab_id) else {
            return;
        };
        if tab_conn.retry_attempt >= 3 {
            self.reconnecting_tabs.remove(tab_id);
            self.status = "标签自动重连已达 3 次上限，请手动重连".into();
            return;
        }
        // 若整个标签的所有窗格均已因 `exit` 正常退出而非连接断开，不触发自动重连。
        let panes_in_tab: Vec<_> = self
            .controller
            .panes
            .values()
            .filter(|p| p.tab_id == tab_id)
            .collect();
        if !panes_in_tab.is_empty()
            && panes_in_tab
                .iter()
                .all(|p| matches!(p.phase, PanePhase::Exited))
        {
            return;
        }
        let attempt = tab_conn.retry_attempt + 1;
        let wait_secs = reconnect_backoff_secs(attempt);
        self.reconnecting_tabs.insert(tab_id.to_string());
        let tid = tab_id.to_string();
        let timer = cx
            .background_executor()
            .timer(Duration::from_secs(wait_secs));
        let weak = cx.weak_entity();
        cx.spawn(async move |_this, app| {
            timer.await;
            let _ = weak.update(app, |view, cx| {
                view.reconnecting_tabs.remove(&tid);
                let alive = view
                    .controller
                    .tabs
                    .get(&tid)
                    .is_some_and(|t| t.disconnected_reason.is_some() && t.retry_attempt < 3);
                if alive {
                    view.reset_tab_connection_for_retry(&tid, cx);
                }
            });
        })
        .detach();
    }

    pub fn reset_tab_connection_for_retry(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        self.cancel_tab_prompts(tab_id, cx);
        self.close_tab_ptys_only(tab_id, cx);
        let (cid, generation, attempt) = self.controller.reset_for_tab_reconnect(tab_id)?;
        let profile = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)?
            .profile
            .clone();
        self.reopen_tab_ptys_after_connect(tab_id, &cid, generation, profile, attempt, cx);
        Some(attempt)
    }

    pub fn reconnect_tab_now(
        &mut self,
        tab_id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止重连".into();
            cx.notify();
            return;
        }
        self.cancel_tab_prompts(tab_id, cx);
        self.close_tab_ptys_only(tab_id, cx);
        self.controller.close_tab(tab_id);
        self.controller.tabs.remove(tab_id);
        self.reconnecting_tabs.remove(tab_id);
        self.controller.reset_retry_attempt(tab_id);
        let leaves = self_tab_leaves(self, tab_id);
        let targets = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.tmux_targets.clone())
            .unwrap_or_default();
        self.launch_tab_panes(tab_id, &leaves, &targets, cx);
    }

    fn reopen_tab_ptys_after_connect(
        &mut self,
        tab_id: &str,
        cid: &str,
        generation: u64,
        profile: ConnectionProfile,
        attempt: u32,
        cx: &mut Context<Self>,
    ) {
        let leaves = self_tab_leaves(self, tab_id);
        let targets = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.tmux_targets.clone())
            .unwrap_or_default();
        let auth = self.resolved_auth_for(&profile);
        let ptys: Vec<_> = leaves
            .iter()
            .filter(|pid| {
                self.tabs
                    .tabs
                    .iter()
                    .any(|t| t.id == tab_id && t.layout.contains(pid))
            })
            .map(|pid| {
                self.controller.pending_close_panes.remove(pid);
                (
                    pid.clone(),
                    self.controller.prepare_pane_pty(pid, tab_id, generation),
                )
            })
            .collect();
        let (cols, rows) = self
            .terminals
            .get(leaves.first().map(String::as_str).unwrap_or(""))
            .map(|t| {
                let g = t.read(cx).grid_size;
                (g.cols, g.rows)
            })
            .unwrap_or((120, 30));
        let core = self.controller.core.clone();
        let cid = cid.to_string();
        let tid = tab_id.to_string();
        let weak = cx.weak_entity();
        self.status = format!("正在第 {attempt} 次重连 {}…", profile.name);
        cx.spawn(async move |_this, app| {
            reconnect_async(
                ReconnectTask {
                    core,
                    tab_id: tid,
                    connection_id: cid,
                    generation,
                    profile,
                    auth,
                    ptys,
                    targets,
                    cols,
                    rows,
                    attempt,
                },
                weak,
                app,
            )
            .await;
        })
        .detach();
    }

    fn cancel_tab_prompts(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let pids: Vec<String> = self
            .controller
            .panes
            .values()
            .filter(|p| p.tab_id == tab_id)
            .map(|p| p.pane_id.clone())
            .collect();
        for pid in pids {
            self.cancel_prompts_for_pane(&pid, cx);
        }
    }

    fn close_tab_ptys_only(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let pids: Vec<String> = self
            .controller
            .panes
            .values()
            .filter(|p| p.tab_id == tab_id)
            .map(|p| p.pane_id.clone())
            .collect();
        for pid in pids {
            self.controller.close_pane(&pid);
            if let Some(term) = self.terminals.get(&pid) {
                term.update(cx, |t, _| t.clear_session());
            }
        }
    }
}

struct ReconnectTask {
    core: rus_term_core::CoreHandle,
    tab_id: String,
    connection_id: String,
    generation: u64,
    profile: ConnectionProfile,
    auth: rus_term_core::auth::AuthParams,
    ptys: Vec<(String, String)>,
    targets: HashMap<String, String>,
    cols: u16,
    rows: u16,
    attempt: u32,
}

async fn reconnect_async(
    task: ReconnectTask,
    weak: gpui_kit::WeakEntity<ShellView>,
    app: &mut gpui_kit::AsyncApp,
) {
    let params = build_conn_open_params(&task.connection_id, &task.profile, task.auth.clone());
    if let Err(err) = task.core.connection_open(params).await {
        let _ = weak.update(app, |this, cx| {
            if this.controller.tab_connection_matches_gen(
                &task.tab_id,
                &task.connection_id,
                task.generation,
            ) {
                this.controller.handle_tab_connect_error(&task.tab_id, &err);
                this.status = format!("第 {} 次重连失败：{err}", task.attempt);
                this.maybe_schedule_auto_reconnect(&task.tab_id, Some(&err), cx);
                cx.notify();
            }
        });
        return;
    }
    let futs: Vec<_> = task
        .ptys
        .iter()
        .map(|(pid, pty_id)| {
            let core_t = task.core.clone();
            let cid_t = task.connection_id.clone();
            let prof_t = task.profile.clone();
            let auth_t = task.auth.clone();
            let pid_c = pid.clone();
            let pty_c = pty_id.clone();
            let rows = task.rows;
            let cols = task.cols;
            async move {
                let params = build_pane_pty_params(&cid_t, &prof_t, auth_t, cols, rows);
                let res = core_t.pty_open(&pty_c, params).await;
                (pid_c, res)
            }
        })
        .collect();
    let results = join_all(futs).await;
    let _ = weak.update(app, |this, cx| {
        for (pid, res) in results {
            let still_exists = this.controller.panes.contains_key(&pid)
                && this.controller.tab_connection_matches_gen(
                    &task.tab_id,
                    &task.connection_id,
                    task.generation,
                );
            if !still_exists {
                if let Ok(info) = &res {
                    let _ = task.core.pty_close(&info.id);
                }
                continue;
            }
            match res {
                Ok(info) => this.on_pane_pty_ready(&task.tab_id, &pid, &info.id, cx),
                Err(err) => {
                    this.controller
                        .handle_pane_open_failed(&pid, task.generation, &err);
                }
            }
        }
        for (pane_id, target) in &task.targets {
            this.remember_tmux_target(&task.tab_id, pane_id, target);
        }
        this.reconnecting_tabs.remove(&task.tab_id);
        this.schedule_persist_workspace();
        cx.notify();
    });
}

async fn run_tab_launch(
    core: rus_term_core::CoreHandle,
    weak: gpui_kit::WeakEntity<ShellView>,
    spec: TabLaunchSpec,
    app: &mut gpui_kit::AsyncApp,
) {
    if spec.need_connect {
        let params = build_conn_open_params(&spec.connection_id, &spec.profile, spec.auth.clone());
        if let Err(err) = core.connection_open(params).await {
            let _ = weak.update(app, |this, cx| {
                if this.controller.tab_connection_matches_gen(
                    &spec.tab_id,
                    &spec.connection_id,
                    spec.generation,
                ) {
                    this.controller.handle_tab_connect_error(&spec.tab_id, &err);
                    this.status = format!("连接失败：{err}");
                    this.maybe_schedule_auto_reconnect(&spec.tab_id, Some(&err), cx);
                    cx.notify();
                }
            });
            return;
        }
    }
    let futs: Vec<_> = spec
        .ptys
        .iter()
        .map(|(pid, pty_id, cols, rows)| {
            let core_t = core.clone();
            let cid_t = spec.connection_id.clone();
            let prof_t = spec.profile.clone();
            let auth_t = spec.auth.clone();
            let pid_c = pid.clone();
            let pty_c = pty_id.clone();
            let (c, r) = (*cols, *rows);
            async move {
                let params = build_pane_pty_params(&cid_t, &prof_t, auth_t, c, r);
                let res = core_t.pty_open(&pty_c, params).await;
                (pid_c, pty_c, res)
            }
        })
        .collect();
    let results = join_all(futs).await;
    let _ = weak.update(app, |this, cx| {
        for (pid, pty_id, res) in results {
            let still_open = this.controller.is_pane_pty_current(&pid, &pty_id)
                && this.controller.tab_connection_matches_gen(
                    &spec.tab_id,
                    &spec.connection_id,
                    spec.generation,
                );
            if !still_open {
                if let Ok(info) = &res {
                    let _ = core.pty_close(&info.id);
                }
                continue;
            }
            match res {
                Ok(info) => this.on_pane_pty_ready(&spec.tab_id, &pid, &info.id, cx),
                Err(err) => {
                    this.controller
                        .handle_pane_open_failed(&pid, spec.generation, &err);
                }
            }
        }
        cx.notify();
    });
}

fn self_tab_leaves(view: &ShellView, tab_id: &str) -> Vec<String> {
    view.tabs
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .map(|t| t.leaves())
        .unwrap_or_default()
}
