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

/// 会话期私钥口令缓存（按提示标签或 key_id 索引），锁屏时 zeroize 清除，不落盘。
pub static PASSPHRASE_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, zeroize::Zeroizing<String>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

pub fn extract_key_hint_key(prompt: &str) -> Option<String> {
    let open = prompt.rfind('（')? + '（'.len_utf8();
    let close = prompt.rfind('）')?;
    if close <= open {
        return None;
    }
    let inner = prompt[open..close].trim();
    (!inner.is_empty()).then(|| format!("label:{inner}"))
}

pub fn cached_passphrase_for(key_id: &str) -> Option<String> {
    if key_id.is_empty() {
        return None;
    }
    PASSPHRASE_CACHE
        .lock()
        .ok()?
        .get(key_id)
        .map(|s| s.to_string())
}

pub fn cache_passphrase_for(key_id: &str, pass: &str) {
    if key_id.is_empty() || pass.is_empty() {
        return;
    }
    if let Ok(mut map) = PASSPHRASE_CACHE.lock() {
        map.insert(
            key_id.to_string(),
            zeroize::Zeroizing::new(pass.to_string()),
        );
    }
}

pub fn clear_passphrase_cache() {
    if let Ok(mut map) = PASSPHRASE_CACHE.lock() {
        for v in map.values_mut() {
            zeroize::Zeroize::zeroize(v);
        }
        map.clear();
    }
}

/// 私钥口令失败后剔除内存缓存中的错误口令，确保下一轮弹窗重新询问而不是死循环用坏口令。
pub fn invalidate_passphrase_for(key_id: &str) {
    if key_id.is_empty() {
        return;
    }
    if let Ok(mut map) = PASSPHRASE_CACHE.lock()
        && let Some(mut v) = map.remove(key_id)
    {
        zeroize::Zeroize::zeroize(&mut v);
    }
}

pub fn save_passphrase_hint_for_key(key_id: &str, pass: &str, root: &std::path::Path) {
    cache_passphrase_for(key_id, pass);
    if let Some(cred_id) = key_id.strip_prefix("cred:") {
        let _ = rus_term_vault::upsert_credential(
            root,
            Some(cred_id),
            "私钥口令",
            rus_term_vault::CredentialKind::Passphrase,
            pass,
        );
        return;
    }
    if let Some(label) = key_id.strip_prefix("label:") {
        let existing = rus_term_vault::list_credential_summaries(root)
            .unwrap_or_default()
            .into_iter()
            .find(|c| {
                c.kind == rus_term_vault::CredentialKind::Passphrase
                    && c.name == format!("私钥口令 {label}")
            });
        let id = existing.map(|c| c.id);
        let _ = rus_term_vault::upsert_credential(
            root,
            id.as_deref(),
            &format!("私钥口令 {label}"),
            rus_term_vault::CredentialKind::Passphrase,
            pass,
        );
    }
}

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
        key_id: String,
        /// 连接已绑定的 `passphraseId`（若存在），供勾选“加密保存”时直接更新对应凭据。
        passphrase_id: Option<String>,
        /// 原生数据目录（默认 `resolve_data_dir()`，测试与隔离环境显式传入）。
        root: Option<std::path::PathBuf>,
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
            Self::Passphrase {
                key,
                id,
                prompt,
                key_id,
                passphrase_id,
                root,
            } => Self::Passphrase {
                key: key.clone(),
                id: id.clone(),
                prompt: prompt.clone(),
                key_id: key_id.clone(),
                passphrase_id: passphrase_id.clone(),
                root: root.clone(),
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
    locked: bool,
    deferred: VecDeque<QueuedPrompt>,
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
            locked: false,
            deferred: VecDeque::new(),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.active.is_some()
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn push_unique(&mut self, item: QueuedPrompt) {
        if self.locked {
            if !self.deferred.iter().any(|q| q.same_request(&item)) {
                self.deferred.push_back(item);
            }
            return;
        }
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

    /// 进入锁屏：停止弹出队列并把当前活跃项放回延后队列（锁屏关闭弹窗会取消核心请求，重连/手动重试时重新触发）。
    pub fn defer_all_for_lock(&mut self) {
        self.locked = true;
        if let Some(active) = self.active.take() {
            self.deferred.push_front(active);
        }
        while let Some(item) = self.pending.pop_front() {
            self.deferred.push_back(item);
        }
        self.active_dialog_id = None;
    }

    pub fn clear_active_state(&mut self) {
        self.active = None;
        self.active_dialog_id = None;
    }

    /// 解锁后把锁屏期间延后未弹出的认证请求放回待弹队列，再触发泵送；
    /// 返回被去重剔除的过期请求以便回复取消，避免后台核心线程无限等待。
    pub fn release_deferred_after_lock(&mut self) -> Vec<QueuedPrompt> {
        self.locked = false;
        let mut stale = Vec::new();
        while let Some(item) = self.deferred.pop_back() {
            let dup = self.pending.iter().any(|q| q.same_request(&item))
                || self.active.as_ref().is_some_and(|q| q.same_request(&item));
            if !dup {
                self.pending.push_front(item);
            } else {
                stale.push(item);
            }
        }
        stale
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
