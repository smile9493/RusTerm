//! 会话控制器纯状态：标签级共享 SSH `connection_id`、稳定 `pane_id` 与临时 PTY id 映射、
//! 连接代次隔离、生命周期清理、内存口令缓存与重连退避（不直接依赖 GPUI）。

use std::collections::{HashMap, HashSet};

use rus_term_core::auth::AuthParams;
use rus_term_core::types::{ConnectionParams, PtyInfo, PtyOpenParams};
use rus_term_core::{CoreEvent, CoreHandle};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile, new_uuid_v4};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanePhase {
    Connecting,
    Open,
    Disconnected(String),
    Exited,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct PaneRuntime {
    pub pane_id: String,
    pub tab_id: String,
    pub generation: u64,
    pub phase: PanePhase,
    pub session_id: Option<String>,
    pub last_pty_id: String,
    pub rtt_ms: Option<u64>,
    pub tmux_session_name: Option<String>,
    pub tmux_mouse_enabled: bool,
    pub notice: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TabConnection {
    pub tab_id: String,
    pub connection_id: String,
    pub generation: u64,
    pub connecting: bool,
    pub established: bool,
    pub target: String,
    pub rtt_ms: Option<u64>,
    pub disconnected_reason: Option<String>,
    pub retry_attempt: u32,
}

#[derive(Debug)]
pub enum PaneEventEffect {
    Output {
        pane_id: String,
        session_id: String,
        data: bytes::Bytes,
    },
    Disconnected {
        pane_id: String,
    },
    Exited {
        pane_id: String,
        code: Option<u32>,
    },
    Failed {
        pane_id: String,
        message: String,
    },
    LatencyUpdated,
}

pub struct SessionController {
    pub core: CoreHandle,
    pub tabs: HashMap<String, TabConnection>,
    pub panes: HashMap<String, PaneRuntime>,
    pub pty_to_pane: HashMap<String, (String, u64)>,
    pub pending_close_panes: HashSet<String>,
    pub secrets: HashMap<String, String>,
    pub intentionally_closed_conns: HashSet<String>,
}

impl SessionController {
    pub fn new(core: CoreHandle) -> Self {
        Self {
            core,
            tabs: HashMap::new(),
            panes: HashMap::new(),
            pty_to_pane: HashMap::new(),
            pending_close_panes: HashSet::new(),
            secrets: HashMap::new(),
            intentionally_closed_conns: HashSet::new(),
        }
    }

    pub fn cache_secret(&mut self, key: &str, secret: String) {
        self.secrets.insert(key.to_string(), secret);
    }

    pub fn secret_for(&self, profile: &ConnectionProfile) -> Option<&str> {
        self.secrets.get(&profile.stable_id()).map(String::as_str)
    }

    pub fn clear_secrets(&mut self) {
        for value in self.secrets.values_mut() {
            value.clear();
        }
        self.secrets.clear();
    }

    /// 返回 `(connection_id, generation, 是否需要发起 connection_open)`。
    pub fn ensure_tab_connection(
        &mut self,
        tab_id: &str,
        requested_cid: Option<String>,
    ) -> (String, u64, bool) {
        if let Some(existing) = self.tabs.get(tab_id)
            && (existing.established || existing.connecting)
            && existing.disconnected_reason.is_none()
        {
            return (existing.connection_id.clone(), existing.generation, false);
        }
        let prev_gen = self.tabs.get(tab_id).map(|t| t.generation).unwrap_or(0);
        let connection_id = requested_cid.unwrap_or_else(|| format!("tab-conn-{}", new_uuid_v4()));
        self.tabs.insert(
            tab_id.to_string(),
            TabConnection {
                tab_id: tab_id.to_string(),
                connection_id: connection_id.clone(),
                generation: prev_gen + 1,
                connecting: true,
                established: false,
                target: String::new(),
                rtt_ms: None,
                disconnected_reason: None,
                retry_attempt: 0,
            },
        );
        (connection_id, prev_gen + 1, true)
    }

    pub fn tab_connection_matches_gen(&self, tab_id: &str, cid: &str, generation: u64) -> bool {
        self.tabs
            .get(tab_id)
            .is_some_and(|t| t.connection_id == cid && t.generation == generation)
    }

    pub fn is_pane_pty_current(&self, pane_id: &str, pty_id: &str) -> bool {
        if !self.panes.contains_key(pane_id) {
            return false;
        }
        self.pty_to_pane
            .get(pty_id)
            .is_some_and(|(pid, generation)| {
                pid == pane_id
                    && self
                        .panes
                        .get(pane_id)
                        .is_some_and(|p| p.generation == *generation)
            })
    }

    /// 在打开 PTY 前预登记映射，使先到或后台到达的输出都能命中目标窗格。
    pub fn prepare_pane_pty(&mut self, pane_id: &str, tab_id: &str, generation: u64) -> String {
        let pty_id = format!("pty-{}", new_uuid_v4());
        self.pty_to_pane
            .insert(pty_id.clone(), (pane_id.to_string(), generation));
        let tmux_name = self
            .panes
            .get(pane_id)
            .and_then(|p| p.tmux_session_name.clone());
        if let Some(old) = self
            .panes
            .insert(
                pane_id.to_string(),
                PaneRuntime {
                    pane_id: pane_id.to_string(),
                    tab_id: tab_id.to_string(),
                    generation,
                    phase: PanePhase::Connecting,
                    session_id: None,
                    last_pty_id: pty_id.clone(),
                    rtt_ms: None,
                    tmux_session_name: tmux_name,
                    tmux_mouse_enabled: false,
                    notice: None,
                },
            )
            .and_then(|p| p.session_id)
        {
            self.pty_to_pane.remove(&old);
        }
        pty_id
    }

    pub fn route_pty_output(&self, session_id: &str) -> Option<(String, u64)> {
        let (pane_id, generation) = self.pty_to_pane.get(session_id)?;
        let pane = self.panes.get(pane_id)?;
        (pane.generation == *generation).then(|| (pane_id.clone(), *generation))
    }

    pub fn handle_pty_opened(&mut self, info: &PtyInfo) -> Option<String> {
        let (pane_id, generation) = self.pty_to_pane.get(&info.id)?.clone();
        let valid = self.panes.get(&pane_id).is_some_and(|p| {
            p.generation == generation
                && self
                    .tabs
                    .get(&p.tab_id)
                    .is_some_and(|t| t.connection_id == info.connection_id)
        });
        let cancelled_while_opening = self.pending_close_panes.remove(&pane_id);
        if !valid || cancelled_while_opening {
            let _ = self.core.pty_close(&info.id);
            self.pty_to_pane.remove(&info.id);
            return None;
        }
        // 若当前窗格已登记本次连接的新 PTY id（prepared last_pty_id 与 info.id 一致），直接接纳；
        // 否则若 session_id 已设置且不同，说明旧 PTY 迟到，释放掉。
        let pane = self.panes.get_mut(&pane_id)?;
        if let Some(existing) = &pane.session_id
            && existing != &info.id
            && pane.last_pty_id != info.id
        {
            let _ = self.core.pty_close(&info.id);
            self.pty_to_pane.remove(&info.id);
            return None;
        }
        pane.session_id = Some(info.id.clone());
        pane.phase = PanePhase::Open;
        Some(pane_id)
    }

    pub fn handle_pane_open_failed(&mut self, pane_id: &str, generation: u64, err: &str) -> bool {
        self.pending_close_panes.remove(pane_id);
        if !self.panes.contains_key(pane_id) {
            return false;
        }
        if let Some(pane) = self.panes.get_mut(pane_id)
            && pane.generation == generation
        {
            pane.phase = PanePhase::Failed(err.to_string());
            pane.notice = Some(err.to_string());
            return true;
        }
        false
    }

    pub fn handle_session_disconnected(
        &mut self,
        session_id: &str,
        reason: &str,
    ) -> Option<String> {
        let (pane_id, _) = self.route_pty_output(session_id)?;
        let pane = self.panes.get_mut(&pane_id)?;
        if !matches!(pane.phase, PanePhase::Exited) {
            pane.phase = PanePhase::Disconnected(reason.to_string());
        }
        Some(pane_id)
    }

    pub fn handle_pty_exit(&mut self, session_id: &str) -> Option<String> {
        let (pane_id, _) = self.route_pty_output(session_id)?;
        let pane = self.panes.get_mut(&pane_id)?;
        if !matches!(pane.phase, PanePhase::Disconnected(_)) {
            pane.phase = PanePhase::Exited;
        }
        Some(pane_id)
    }

    pub fn handle_connection_opened(&mut self, connection_id: &str, target: &str) {
        for tab in self
            .tabs
            .values_mut()
            .filter(|t| t.connection_id == connection_id)
        {
            tab.connecting = false;
            tab.established = true;
            tab.target = target.to_string();
            tab.disconnected_reason = None;
        }
    }

    pub fn handle_tab_connect_error(&mut self, tab_id: &str, err: &str) -> Vec<String> {
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.connecting = false;
            tab.established = false;
            tab.disconnected_reason = Some(err.to_string());
        }
        self.fail_connecting_panes_in_tab(tab_id, err)
    }

    pub fn fail_connecting_panes_in_tab(&mut self, tab_id: &str, err: &str) -> Vec<String> {
        let mut out = Vec::new();
        for pane in self.panes.values_mut().filter(|p| p.tab_id == tab_id) {
            if pane.phase == PanePhase::Connecting {
                pane.phase = PanePhase::Failed(err.to_string());
                pane.notice = Some(err.to_string());
                out.push(pane.pane_id.clone());
            }
        }
        out
    }

    /// 意外断线：标记该连接下未正常退出的窗格，返回需参与重连的 pane_id。
    pub fn mark_connection_disconnected(
        &mut self,
        connection_id: &str,
        reason: &str,
    ) -> Vec<String> {
        if self.intentionally_closed_conns.contains(connection_id) {
            return Vec::new();
        }
        let mut affected = Vec::new();
        for tab in self
            .tabs
            .values_mut()
            .filter(|t| t.connection_id == connection_id)
        {
            tab.connecting = false;
            tab.established = false;
            tab.disconnected_reason = Some(reason.to_string());
            for pane in self.panes.values_mut().filter(|p| p.tab_id == tab.tab_id) {
                if matches!(pane.phase, PanePhase::Open | PanePhase::Connecting) {
                    pane.phase = PanePhase::Disconnected(reason.to_string());
                    affected.push(pane.pane_id.clone());
                }
            }
        }
        affected
    }

    pub fn reset_retry_attempt(&mut self, tab_id: &str) {
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.retry_attempt = 0;
        }
    }

    pub fn reset_for_tab_reconnect(&mut self, tab_id: &str) -> Option<(String, u64, u32)> {
        let old_cid = self.tabs.get(tab_id)?.connection_id.clone();
        self.release_tab_connection(&old_cid);
        let tab = self.tabs.get_mut(tab_id)?;
        tab.connection_id = format!("tab-conn-{}", new_uuid_v4());
        tab.generation += 1;
        tab.connecting = true;
        tab.established = false;
        tab.disconnected_reason = None;
        tab.retry_attempt += 1;
        let cid = tab.connection_id.clone();
        let generation = tab.generation;
        let attempt = tab.retry_attempt;
        for pane in self.panes.values_mut().filter(|p| p.tab_id == tab_id) {
            if let Some(old) = pane.session_id.take() {
                self.pty_to_pane.remove(&old);
            }
            pane.generation = generation;
            pane.phase = PanePhase::Connecting;
            pane.tmux_mouse_enabled = false;
        }
        Some((cid, generation, attempt))
    }

    pub fn update_latency(&mut self, connection_id: &str, rtt_ms: u64) -> bool {
        let mut changed = false;
        for tab in self
            .tabs
            .values_mut()
            .filter(|t| t.connection_id == connection_id)
        {
            if tab.rtt_ms != Some(rtt_ms) {
                tab.rtt_ms = Some(rtt_ms);
                changed = true;
            }
        }
        changed
    }

    /// 只关闭该窗格 PTY，不关闭标签共享连接；返回所属 tab_id。
    pub fn close_pane(&mut self, pane_id: &str) -> Option<String> {
        let pane = self.panes.remove(pane_id)?;
        self.pending_close_panes.remove(pane_id);
        if let Some(sid) = &pane.session_id {
            let _ = self.core.pty_close(sid);
            self.pty_to_pane.remove(sid);
        }
        self.pending_close_panes.insert(pane_id.to_string());
        let _ = self.core.pty_close(&pane.last_pty_id);
        self.pty_to_pane.remove(&pane.last_pty_id);
        Some(pane.tab_id)
    }

    /// 标记窗格「连接中取消」：其 PTY 异步返回后会由 `handle_pty_opened` 立即释放。
    pub fn mark_pending_close(&mut self, pane_id: &str) {
        let connecting = self
            .panes
            .get(pane_id)
            .is_some_and(|p| p.session_id.is_none());
        self.close_pane(pane_id);
        if connecting {
            self.pending_close_panes.insert(pane_id.to_string());
        }
    }

    pub fn close_tab(&mut self, tab_id: &str) {
        for pid in self.panes_in_tab(tab_id) {
            self.mark_pending_close(&pid);
        }
        if let Some(tab) = self.tabs.remove(tab_id) {
            self.release_tab_connection(&tab.connection_id);
        }
    }

    pub fn release_tab_connection(&mut self, connection_id: &str) {
        self.intentionally_closed_conns
            .insert(connection_id.to_string());
        let _ = self.core.connection_close(connection_id);
    }

    pub fn release_all(&mut self) {
        let tab_ids: Vec<String> = self.tabs.keys().cloned().collect();
        for tid in tab_ids {
            self.close_tab(&tid);
        }
        self.clear_secrets();
    }

    pub fn panes_in_tab(&self, tab_id: &str) -> Vec<String> {
        self.panes
            .values()
            .filter(|p| p.tab_id == tab_id)
            .map(|p| p.pane_id.clone())
            .collect()
    }

    pub fn is_tab_connected(&self, tab_id: &str) -> bool {
        self.tabs
            .get(tab_id)
            .is_some_and(|t| t.established && t.disconnected_reason.is_none())
    }

    pub fn handle_event(&mut self, ev: &CoreEvent) -> Vec<PaneEventEffect> {
        match ev {
            CoreEvent::PtyOpened { info } => {
                self.handle_pty_opened(info);
                Vec::new()
            }
            CoreEvent::PtyOutput {
                session_id, data, ..
            } => self
                .route_pty_output(session_id)
                .map_or_else(Vec::new, |(pid, _)| {
                    vec![PaneEventEffect::Output {
                        pane_id: pid,
                        session_id: session_id.clone(),
                        data: data.clone(),
                    }]
                }),
            CoreEvent::PtyLatency { session_id, rtt_ms } => self
                .route_pty_output(session_id)
                .and_then(|(pid, _)| {
                    self.panes.get_mut(&pid).map(|p| {
                        p.rtt_ms = Some(*rtt_ms);
                        vec![PaneEventEffect::LatencyUpdated]
                    })
                })
                .unwrap_or_default(),
            CoreEvent::ConnectionLatency {
                connection_id,
                rtt_ms,
            } => {
                if self.update_latency(connection_id, *rtt_ms) {
                    vec![PaneEventEffect::LatencyUpdated]
                } else {
                    Vec::new()
                }
            }
            CoreEvent::ConnectionOpened {
                connection_id,
                target,
            } => {
                self.handle_connection_opened(connection_id, target);
                vec![PaneEventEffect::LatencyUpdated]
            }
            CoreEvent::ConnectionDisconnected {
                connection_id,
                reason,
            } => self
                .mark_connection_disconnected(connection_id, reason)
                .into_iter()
                .map(|pane_id| PaneEventEffect::Disconnected { pane_id })
                .collect(),
            CoreEvent::SessionDisconnected { session_id, .. } => self
                .handle_session_disconnected(session_id, "pty transport closed")
                .map_or_else(Vec::new, |pane_id| {
                    vec![PaneEventEffect::Disconnected { pane_id }]
                }),
            CoreEvent::PtyExit { session_id, code } => self
                .handle_pty_exit(session_id)
                .map_or_else(Vec::new, |pane_id| {
                    vec![PaneEventEffect::Exited {
                        pane_id,
                        code: *code,
                    }]
                }),
            CoreEvent::PtyError {
                session_id,
                message,
            } => {
                self.route_pty_output(session_id)
                    .map_or_else(Vec::new, |(pane_id, generation)| {
                        self.handle_pane_open_failed(&pane_id, generation, message);
                        vec![PaneEventEffect::Failed {
                            pane_id,
                            message: message.clone(),
                        }]
                    })
            }
            _ => Vec::new(),
        }
    }
}

impl Drop for SessionController {
    fn drop(&mut self) {
        self.clear_secrets();
    }
}

pub fn auth_params_for_profile(profile: &ConnectionProfile, secret: Option<&str>) -> AuthParams {
    match profile.auth_kind {
        AuthKind::Password => AuthParams::password {
            password: secret.unwrap_or("").to_string(),
        },
        AuthKind::Key => AuthParams::Key {
            private_key: None,
            private_key_path: profile.private_key_path.clone(),
            passphrase: None,
        },
        AuthKind::Agent => AuthParams::Agent { fingerprint: None },
        AuthKind::KeyboardInteractive => AuthParams::KeyboardInteractive,
        AuthKind::Auto => AuthParams::Auto,
    }
}

pub fn build_conn_open_params(
    cid: &str,
    profile: &ConnectionProfile,
    secret: Option<&str>,
) -> ConnectionParams {
    ConnectionParams {
        id: Some(cid.to_string()),
        host: profile.host.clone(),
        port: Some(profile.port.unwrap_or(22)),
        username: profile.username.clone(),
        auth: Some(auth_params_for_profile(profile, secret)),
        use_ssh_config: true,
        keepalive_secs: 15,
        proxy_jump: profile.proxy_jump.clone(),
    }
}

pub fn build_pane_pty_params(
    connection_id: &str,
    profile: &ConnectionProfile,
    secret: Option<&str>,
    cols: u16,
    rows: u16,
) -> PtyOpenParams {
    PtyOpenParams {
        connection_id: Some(connection_id.to_string()),
        host: profile.host.clone(),
        port: Some(profile.port.unwrap_or(22)),
        username: profile.username.clone(),
        auth: Some(auth_params_for_profile(profile, secret)),
        use_ssh_config: true,
        keepalive_secs: 0,
        proxy_jump: profile.proxy_jump.clone(),
        cols: u32::from(cols.max(20)),
        rows: u32::from(rows.max(4)),
        term: "xterm-256color".into(),
    }
}

pub fn reconnect_backoff_secs(attempt: u32) -> u64 {
    match attempt {
        0 | 1 => 1,
        2 => 2,
        _ => 4,
    }
}

/// 认证失败、主机密钥被拒绝或口令缺失不属于瞬时网络故障，禁止自动重连重试（交由用户手动重连）。
pub fn is_auto_reconnectable_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    [
        "auth fail",
        "authentication failed",
        "authentication rejected",
        "permission denied",
        "wrong password",
        "host key",
        "hostkey",
        "no pending host key",
        "no pending passphrase",
        "no pending keyboard",
        "passphrase",
        "口令认证失败",
        "口令认证被拒绝",
        "公钥认证失败",
        "公钥认证被拒绝",
        "键盘交互也失败",
        "keyboard-interactive",
        "私钥文件不存在",
        "已取消输入私钥口令",
        "私钥口令多次错误",
        "用户取消 2fa",
        "agent 中的密钥",
        "缺少用户名",
    ]
    .iter()
    .all(|kw| !lower.contains(kw))
}
