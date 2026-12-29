use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use tokio::sync::mpsc;

use crate::handler::{HostKeyWaiters, KbdWaiters, PassWaiters, Prompter};
use crate::session::{Connections, Sessions};
use crate::sftp::Sftps;
use crate::stats::StatMonitors;
use crate::tunnels::{ForwardTable, Tunnels};
use crate::types::CoreEvent;

/// 核心运行时共享状态，由 CoreHandle 后台任务持有。
pub struct CoreContext {
    pub connections: Connections,
    pub sessions: Sessions,
    pub sftps: Sftps,
    pub tunnels: Tunnels,
    pub stats_monitors: StatMonitors,
    pub hostkey_waiters: HostKeyWaiters,
    pub kbd_waiters: KbdWaiters,
    pub pass_waiters: PassWaiters,
    pub event_tx: mpsc::UnboundedSender<CoreEvent>,
    pub next_channel: AtomicU32,
    /// 已上报过整条连接断开的 connection_id，避免 keepalive / transport / 多 PTY 重复上报。
    pub disconnected_once: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// 用户/控制器主动关闭的连接，PTY 退出时不视为意外断线。
    pub intentional_disconnects: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

impl CoreContext {
    /// 尝试标记连接断开；首次返回 true 并由调用方发出事件，后续重复调用返回 false。
    pub fn mark_disconnected_once(&self, connection_id: &str) -> bool {
        self.disconnected_once
            .lock()
            .map(|mut set| set.insert(connection_id.to_string()))
            .unwrap_or(false)
    }

    pub fn new(event_tx: mpsc::UnboundedSender<CoreEvent>) -> Arc<Self> {
        Arc::new(Self {
            connections: Default::default(),
            sessions: Default::default(),
            sftps: Default::default(),
            tunnels: Default::default(),
            stats_monitors: Default::default(),
            hostkey_waiters: Default::default(),
            kbd_waiters: Default::default(),
            pass_waiters: Default::default(),
            event_tx,
            next_channel: AtomicU32::new(1),
            disconnected_once: Default::default(),
            intentional_disconnects: Default::default(),
        })
    }

    pub fn prompter(&self, session_id: &str) -> Prompter {
        Prompter {
            session_id: session_id.to_string(),
            event_tx: self.event_tx.clone(),
            hostkey_waiters: self.hostkey_waiters.clone(),
            kbd_waiters: self.kbd_waiters.clone(),
            pass_waiters: self.pass_waiters.clone(),
        }
    }

    pub fn new_forward_table(&self) -> ForwardTable {
        Default::default()
    }

    pub async fn shutdown(&self) {
        let handles = std::mem::take(&mut *self.sessions.lock().await);
        for (_, handle) in handles {
            let _ = handle.cmd_tx.send(crate::session::SessionCmd::Close);
        }
        crate::tunnels::close_all(&self.tunnels).await;
        crate::sftp::close_all(&self.sftps).await;
        crate::stats::stop_all(&self.stats_monitors).await;
        self.connections.lock().await.clear();
    }
}
