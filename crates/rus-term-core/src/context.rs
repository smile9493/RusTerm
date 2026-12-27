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
}

impl CoreContext {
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
