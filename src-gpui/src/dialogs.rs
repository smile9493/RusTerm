//! 串行弹窗队列：并行恢复多个标签时密码、主机密钥、2FA、私钥口令与 tmux 选择依次弹出。
//! 弹窗 UI 构建见 `dialogs_modals.rs`，统一从此模块重导出。

use std::collections::VecDeque;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::{App, Window};
use rus_term_core::CoreHandle;
use rus_term_core::types::AuthReply;
use rus_term_view_logic::tmux::TmuxSessionEntry;

pub use crate::dialogs_modals::{
    ClosedCallback, HostKeyDialogData, KbdDialogData, reply_auth, reply_hostkey,
};

pub enum QueuedPrompt {
    HostKey {
        key: String,
        data: HostKeyDialogData,
    },
    Kbd {
        key: String,
        data: KbdDialogData,
    },
    Passphrase {
        key: String,
        id: String,
        prompt: String,
    },
    TmuxPick {
        pane_id: String,
        target_name: String,
        sessions: Vec<TmuxSessionEntry>,
        tx: tokio::sync::oneshot::Sender<Option<String>>,
    },
}

impl QueuedPrompt {
    pub fn matches_pane(&self, pane_id: &str) -> bool {
        match self {
            Self::HostKey { key, .. } | Self::Kbd { key, .. } | Self::Passphrase { key, .. } => {
                key == pane_id || key.starts_with(&format!("{pane_id}:"))
            }
            Self::TmuxPick { pane_id: id, .. } => id == pane_id,
        }
    }

    fn same_request(&self, other: &QueuedPrompt) -> bool {
        match (self, other) {
            (Self::HostKey { data: a, .. }, Self::HostKey { data: b, .. }) => a.id == b.id,
            (Self::Kbd { data: a, .. }, Self::Kbd { data: b, .. }) => a.id == b.id,
            (Self::Passphrase { id: a, .. }, Self::Passphrase { id: b, .. }) => a == b,
            (Self::TmuxPick { pane_id: a, .. }, Self::TmuxPick { pane_id: b, .. }) => a == b,
            _ => false,
        }
    }

    fn detached_copy(&self) -> Self {
        match self {
            Self::HostKey { key, data } => Self::HostKey {
                key: key.clone(),
                data: data.clone(),
            },
            Self::Kbd { key, data } => Self::Kbd {
                key: key.clone(),
                data: data.clone(),
            },
            Self::Passphrase { key, id, prompt } => Self::Passphrase {
                key: key.clone(),
                id: id.clone(),
                prompt: prompt.clone(),
            },
            Self::TmuxPick {
                pane_id,
                target_name,
                sessions,
                ..
            } => Self::TmuxPick {
                pane_id: pane_id.clone(),
                target_name: target_name.clone(),
                sessions: sessions.clone(),
                tx: tokio::sync::oneshot::channel().0,
            },
        }
    }
}

pub struct DialogQueue {
    pending: VecDeque<QueuedPrompt>,
    active: Option<QueuedPrompt>,
    active_dialog_id: Option<DialogId>,
}

impl Default for DialogQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl DialogQueue {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            active: None,
            active_dialog_id: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.active.is_some()
    }

    pub fn push_unique(&mut self, item: QueuedPrompt) {
        if self.active.as_ref().is_some_and(|q| q.same_request(&item)) {
            return;
        }
        if self.pending.iter().any(|q| q.same_request(&item)) {
            return;
        }
        self.pending.push_back(item);
    }

    /// 移除指定窗格尚未展示的排队项并回复取消；若正显示该窗格弹窗则关闭并取消，返回剩余项是否非空。
    pub fn remove_for_pane(&mut self, pane_id: &str) -> Vec<QueuedPrompt> {
        let mut cancelled = Vec::new();
        self.pending.retain(|item| {
            if item.matches_pane(pane_id) {
                cancelled.push(item.detached_copy());
                false
            } else {
                true
            }
        });
        cancelled
    }

    /// 关闭当前活跃的指定窗格弹窗（由 ShellView 在持有 Window 时调用）。
    pub fn close_active_for_pane(
        &mut self,
        pane_id: &str,
        core: &CoreHandle,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self
            .active
            .as_ref()
            .is_some_and(|q| q.matches_pane(pane_id))
        {
            if let Some(id) = self.active_dialog_id.take() {
                window.close_dialog_by_id(id, cx);
            }
            self.on_closed(core);
        }
    }

    pub fn pop_next(&mut self) -> Option<QueuedPrompt> {
        let next = self.pending.pop_front()?;
        self.active = Some(next.detached_copy());
        Some(next)
    }

    /// 关闭当前弹窗时兜底取消尚未回复的核心请求，然后推进队列。
    pub fn on_closed(&mut self, core: &CoreHandle) -> bool {
        if let Some(active) = self.active.take() {
            cancel_queued_prompt(core, active);
        }
        self.active_dialog_id = None;
        !self.pending.is_empty()
    }

    pub fn set_active_dialog_id(&mut self, id: DialogId) {
        self.active_dialog_id = Some(id);
    }
}

/// 回复尚未完成的认证/主机密钥请求；若 waiter 已被按钮消费则核心静默忽略，幂等安全。
pub fn cancel_queued_prompt(core: &CoreHandle, item: QueuedPrompt) {
    match item {
        QueuedPrompt::HostKey { data, .. } => {
            reply_hostkey(core, &data.id, false, false);
        }
        QueuedPrompt::Kbd { data, .. } => {
            reply_auth(core, &data.id, AuthReply::Kbd(None));
        }
        QueuedPrompt::Passphrase { id, .. } => {
            reply_auth(core, &id, AuthReply::Passphrase(None));
        }
        QueuedPrompt::TmuxPick { tx, .. } => drop(tx),
    }
}

pub fn present_queued_prompt(
    item: QueuedPrompt,
    core: CoreHandle,
    theme: &crate::theme::AppTheme,
    dark: bool,
    window: &mut Window,
    cx: &mut App,
    closed_cb: ClosedCallback,
) -> DialogId {
    crate::dialogs_modals::present_queued_prompt(item, core, theme, dark, window, cx, closed_cb)
}
