//! 窗格启动流程：普通 shell 80ms 延时启动命令，以及 tmux 探测、固化名分配、
//! 会话选择、attach 后轮询 attached 确认、开启鼠标与发送 `startupCommand`（对齐旧版 `renderer.ts`）。

use std::time::{Duration, Instant};

use gpui_kit::{BackgroundExecutor, WeakEntity};
use rus_term_core::CoreHandle;
use rus_term_view_logic::model::{ConnectionProfile, TmuxMode};
use rus_term_view_logic::tmux::{
    TMUX_LIST_COMMAND, TMUX_PROBE_COMMAND, TmuxAction, TmuxSessionEntry,
    allocate_tmux_session_name, build_enable_mouse_command, decide_tmux_action,
    parse_tmux_sessions, resolve_picked_tmux,
};

use crate::dialogs::QueuedPrompt;
use crate::session_controller::PanePhase;
use crate::shell::ShellView;

#[derive(Clone)]
struct BootContext {
    pane_id: String,
    tab_id: String,
    generation: u64,
    connection_id: String,
    session_id: String,
}

pub fn start_pane_boot(
    view: &mut ShellView,
    pane_id: &str,
    preset_target: Option<String>,
    profile: &ConnectionProfile,
    cx: &mut gpui_kit::Context<ShellView>,
) {
    let weak = &cx.weak_entity();
    let timer_exec = cx.background_executor().clone();
    let Some(boot) = resolve_boot_on(view, pane_id) else {
        return;
    };
    let boot_cmd = profile
        .startup_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if profile.tmux_mode == TmuxMode::Off {
        if let Some(cmd) = boot_cmd {
            let weak_task = weak.clone();
            cx.spawn(async move |_this, cx| {
                timer_exec.timer(Duration::from_millis(80)).await;
                if let Some(core) = core_if_alive(&weak_task, &boot, cx) {
                    record_boot_history(&weak_task, &boot, &cmd, cx);
                    let _ = core.pty_write(&boot.session_id, format!("{cmd}\r").into_bytes());
                }
            })
            .detach();
        }
        return;
    }

    let target_name = resolve_target_name_on(view, &boot, preset_target, profile);
    let core = view.controller.core.clone();
    let profile_for_task = profile.clone();
    let weak_task = weak.clone();
    cx.spawn(async move |_this, cx| {
        TmuxFlowTask {
            weak: weak_task,
            core,
            timer_exec,
            boot,
            target_name,
            profile: profile_for_task,
            boot_cmd,
        }
        .execute(cx)
        .await;
    })
    .detach();
}

fn resolve_boot_on(view: &ShellView, pane_id: &str) -> Option<BootContext> {
    let rt = view.controller.panes.get(pane_id)?;
    let session_id = rt.session_id.clone()?;
    let tab_id = rt.tab_id.clone();
    let generation = rt.generation;
    let connection_id = view.controller.tabs.get(&tab_id)?.connection_id.clone();
    Some(BootContext {
        pane_id: pane_id.to_string(),
        tab_id,
        generation,
        connection_id,
        session_id,
    })
}

fn resolve_target_name_on(
    view: &mut ShellView,
    boot: &BootContext,
    preset: Option<String>,
    profile: &ConnectionProfile,
) -> String {
    if let Some(name) = preset.filter(|s| !s.trim().is_empty()) {
        view.remember_tmux_target(&boot.tab_id, &boot.pane_id, &name);
        return name;
    }
    if let Some(name) = view
        .tabs
        .tabs
        .iter()
        .find(|t| t.id == boot.tab_id)
        .and_then(|t| t.tmux_targets.get(&boot.pane_id).cloned())
    {
        return name;
    }
    let mut used = Vec::new();
    for (pid, rt) in &view.controller.panes {
        if pid != &boot.pane_id
            && rt.tab_id == boot.tab_id
            && let Some(name) = &rt.tmux_session_name
        {
            used.push(name.clone());
        }
    }
    let name = allocate_tmux_session_name(profile, &used);
    view.remember_tmux_target(&boot.tab_id, &boot.pane_id, &name);
    name
}

fn pane_alive_in_view(view: &ShellView, boot: &BootContext) -> bool {
    view.controller.panes.get(&boot.pane_id).is_some_and(|p| {
        p.generation == boot.generation
            && p.session_id.as_deref() == Some(boot.session_id.as_str())
            && p.phase == PanePhase::Open
    })
}

fn record_boot_history(
    weak: &WeakEntity<ShellView>,
    boot: &BootContext,
    cmd: &str,
    cx: &mut gpui_kit::AsyncApp,
) {
    let _ = weak.update(cx, |view, _cx| {
        if let Some(profile) = view.profile_for_pane(&boot.pane_id) {
            view.record_startup_for_profile(cmd, &profile);
        }
    });
}

fn core_if_alive(
    weak: &WeakEntity<ShellView>,
    boot: &BootContext,
    cx: &mut gpui_kit::AsyncApp,
) -> Option<CoreHandle> {
    weak.read_with(cx, |view, _| {
        pane_alive_in_view(view, boot).then(|| view.controller.core.clone())
    })
    .ok()
    .flatten()
}

fn set_pane_notice(
    weak: &WeakEntity<ShellView>,
    boot: &BootContext,
    notice: String,
    cx: &mut gpui_kit::AsyncApp,
) {
    let _ = weak.update(cx, |view, cx| {
        if pane_alive_in_view(view, boot)
            && let Some(rt) = view.controller.panes.get_mut(&boot.pane_id)
        {
            rt.notice = Some(notice);
            cx.notify();
        }
    });
}

fn is_primary_pane(
    weak: &WeakEntity<ShellView>,
    boot: &BootContext,
    cx: &mut gpui_kit::AsyncApp,
) -> bool {
    weak.read_with(cx, |view, _| {
        view.tabs
            .tabs
            .iter()
            .find(|t| t.id == boot.tab_id)
            .is_none_or(|t| t.is_primary_pane(&boot.pane_id))
    })
    .unwrap_or(true)
}

struct TmuxFlowTask {
    weak: WeakEntity<ShellView>,
    core: CoreHandle,
    timer_exec: BackgroundExecutor,
    boot: BootContext,
    target_name: String,
    profile: ConnectionProfile,
    boot_cmd: Option<String>,
}

impl TmuxFlowTask {
    async fn execute(mut self, cx: &mut gpui_kit::AsyncApp) {
        self.timer_exec.timer(Duration::from_millis(250)).await;
        if core_if_alive(&self.weak, &self.boot, cx).is_none() {
            return;
        }

        let (installed, sessions) = probe_tmux(&self.core, &self.boot.connection_id).await;
        if core_if_alive(&self.weak, &self.boot, cx).is_none() {
            return;
        }

        let is_primary = is_primary_pane(&self.weak, &self.boot, cx);
        let action = decide_tmux_action(
            self.profile.tmux_mode,
            &self.profile,
            &self.target_name,
            is_primary,
            installed,
            &sessions,
        );

        let mut action = match action {
            TmuxAction::AskPick { sessions, .. } => self.ask_pick(sessions, cx).await,
            other => Some(other),
        };
        if core_if_alive(&self.weak, &self.boot, cx).is_none() {
            return;
        }
        let Some(act) = action.take() else {
            return;
        };

        let mut attached: Option<(String, bool)> = None;
        match &act {
            TmuxAction::Fallback { notice } => {
                if !notice.is_empty() {
                    set_pane_notice(&self.weak, &self.boot, notice.clone(), cx);
                }
            }
            TmuxAction::Enter {
                command,
                target_name,
            } => {
                self.target_name = target_name.clone();
                attached = self.enter_and_wait(command, target_name, cx).await;
            }
            TmuxAction::AskPick { .. } => return,
        }

        if let Some((final_target, confirmed)) = &attached {
            self.after_attach(final_target, *confirmed, cx).await;
        }
        if let Some(cmd) = &self.boot_cmd
            && let Some(core_now) = core_if_alive(&self.weak, &self.boot, cx)
        {
            record_boot_history(&self.weak, &self.boot, cmd, cx);
            let _ = core_now.pty_write(&self.boot.session_id, format!("{cmd}\r").into_bytes());
        }
    }

    async fn ask_pick(
        &self,
        sessions: Vec<rus_term_view_logic::tmux::TmuxSessionEntry>,
        cx: &mut gpui_kit::AsyncApp,
    ) -> Option<TmuxAction> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .weak
            .update(cx, |view, cx| {
                view.dialog_queue.push_unique(QueuedPrompt::TmuxPick {
                    pane_id: self.boot.pane_id.clone(),
                    target_name: self.target_name.clone(),
                    sessions,
                    tx,
                });
                view.pump_dialog_queue(cx);
            })
            .is_err()
        {
            return None;
        }
        let picked: Option<String> = rx.await.unwrap_or(None);
        match resolve_picked_tmux(&self.target_name, picked.as_deref(), &self.profile) {
            Some((command, final_target)) => Some(TmuxAction::Enter {
                command,
                target_name: final_target,
            }),
            None => Some(TmuxAction::Fallback {
                notice: "[tmux] 已取消会话接回，停留在普通 shell".into(),
            }),
        }
    }

    async fn enter_and_wait(
        &self,
        command: &str,
        final_target: &str,
        cx: &mut gpui_kit::AsyncApp,
    ) -> Option<(String, bool)> {
        let sent = self
            .weak
            .update(cx, |view, _| {
                if !pane_alive_in_view(view, &self.boot) {
                    return false;
                }
                view.remember_tmux_target(&self.boot.tab_id, &self.boot.pane_id, final_target);
                view.controller
                    .core
                    .pty_write(&self.boot.session_id, format!("{command}\r").into_bytes())
                    .is_ok()
            })
            .unwrap_or(false);
        if !sent {
            return None;
        }
        let confirmed = wait_for_attached(
            &self.weak,
            &self.core,
            &self.boot,
            &self.timer_exec,
            final_target,
            cx,
        )
        .await;
        if core_if_alive(&self.weak, &self.boot, cx).is_some() {
            Some((final_target.to_string(), confirmed))
        } else {
            None
        }
    }

    async fn after_attach(&self, final_target: &str, confirmed: bool, cx: &mut gpui_kit::AsyncApp) {
        if profile_wants_mouse(&self.weak, &self.boot, cx) {
            let mut ok = confirmed
                && enable_tmux_mouse(&self.core, &self.boot.connection_id, final_target).await;
            if !ok {
                self.timer_exec.timer(Duration::from_millis(800)).await;
                if core_if_alive(&self.weak, &self.boot, cx).is_some() {
                    ok =
                        enable_tmux_mouse(&self.core, &self.boot.connection_id, final_target).await;
                }
            }
            if core_if_alive(&self.weak, &self.boot, cx).is_some() {
                let _ = self.weak.update(cx, |view, _| {
                    if let Some(rt) = view.controller.panes.get_mut(&self.boot.pane_id) {
                        rt.tmux_mouse_enabled = ok;
                        if !ok {
                            rt.notice =
                                Some(format!("[tmux] 会话 {final_target} 开启鼠标模式失败"));
                        }
                    }
                });
            }
        }
        if !confirmed {
            set_pane_notice(
                &self.weak,
                &self.boot,
                format!("[tmux] 未能确认会话 {final_target} 已接回，启动命令仍在当前终端执行"),
                cx,
            );
        }
    }
}

fn profile_wants_mouse(
    weak: &WeakEntity<ShellView>,
    boot: &BootContext,
    cx: &mut gpui_kit::AsyncApp,
) -> bool {
    weak.read_with(cx, |view, _| {
        view.tabs
            .tabs
            .iter()
            .find(|t| t.id == boot.tab_id)
            .is_none_or(|t| t.profile.tmux_mouse)
    })
    .unwrap_or(true)
}

async fn probe_tmux(core: &CoreHandle, connection_id: &str) -> (bool, Vec<TmuxSessionEntry>) {
    let probe = core.exec(connection_id, TMUX_PROBE_COMMAND, 5).await;
    match probe {
        Ok(r) if r.code == Some(0) && !r.stdout.trim().is_empty() => {
            let list = core.exec(connection_id, TMUX_LIST_COMMAND, 5).await;
            let sessions = list
                .ok()
                .filter(|r| r.code == Some(0))
                .map(|r| parse_tmux_sessions(&r.stdout))
                .unwrap_or_default();
            (true, sessions)
        }
        _ => (false, Vec::new()),
    }
}

async fn enable_tmux_mouse(core: &CoreHandle, cid: &str, target: &str) -> bool {
    core.exec(cid, &build_enable_mouse_command(target), 5)
        .await
        .is_ok_and(|r| r.code == Some(0))
}

async fn wait_for_attached(
    weak: &WeakEntity<ShellView>,
    core: &CoreHandle,
    boot: &BootContext,
    timer_exec: &BackgroundExecutor,
    target_name: &str,
    cx: &mut gpui_kit::AsyncApp,
) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) {
        if core_if_alive(weak, boot, cx).is_none() {
            return false;
        }
        if let Ok(res) = core.exec(&boot.connection_id, TMUX_LIST_COMMAND, 5).await
            && res.code == Some(0)
        {
            let entries = parse_tmux_sessions(&res.stdout);
            if entries
                .iter()
                .any(|s| s.name == target_name && s.attached >= 1)
            {
                return true;
            }
        }
        timer_exec.timer(Duration::from_millis(200)).await;
    }
    false
}
