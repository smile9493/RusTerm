//! 会话认证弹窗事件：主机密钥、多轮 keyboard-interactive 与私钥口令（重试 / 缓存 / 加密保存）。

use rus_term_core::CoreEvent;
use serde_json::Value;

use crate::dialogs::{
    HostKeyDialogData, KbdDialogData, QueuedPrompt, extract_key_hint_key,
    invalidate_passphrase_for, reply_auth,
};
use crate::session_controller::PanePhase;

use super::ShellView;

impl ShellView {
    pub fn record_passphrase_replied(&mut self, session_id: &str) {
        if !session_id.is_empty() {
            self.passphrase_prompt_counts
                .entry(session_id.to_string())
                .and_modify(|n| *n = n.saturating_add(1))
                .or_insert(1);
        }
    }

    pub fn clear_passphrase_retry_state(&mut self, session_id: &str) {
        self.passphrase_prompt_counts.remove(session_id);
    }

    pub fn handle_prompt_event(&mut self, ev: &CoreEvent) {
        match ev {
            CoreEvent::PassphrasePrompt {
                id,
                session_id,
                prompt,
            } => {
                self.handle_passphrase_prompt(id, session_id, prompt);
            }
            CoreEvent::ConnectionOpened { connection_id, .. } => {
                let stale: Vec<String> = self
                    .passphrase_prompt_counts
                    .keys()
                    .filter(|k| *k != connection_id && k.starts_with(&format!("{connection_id}:")))
                    .cloned()
                    .collect();
                for k in stale {
                    self.passphrase_prompt_counts.remove(&k);
                }
            }
            CoreEvent::ConnectionDisconnected { connection_id, .. } => {
                self.clear_passphrase_retry_state(connection_id);
                for rt in self.controller.panes.values() {
                    if let Some(sid) = &rt.session_id {
                        self.passphrase_prompt_counts.remove(sid);
                    }
                }
            }
            CoreEvent::PtyOpened { info } => {
                self.clear_passphrase_retry_state(&info.id);
            }
            CoreEvent::SessionDisconnected { session_id, .. }
            | CoreEvent::PtyExit { session_id, .. } => {
                self.clear_passphrase_retry_state(session_id);
            }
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
            _ => {}
        }
    }

    fn handle_passphrase_prompt(&mut self, id: &str, session_id: &str, prompt: &str) {
        let pane_id = self
            .pane_for_session_or_conn(session_id)
            .unwrap_or_default();
        let queue_key = format!("{pane_id}:{session_id}");
        if self.lock_state.locked {
            let hint_key = extract_key_hint_key(prompt).unwrap_or_default();
            self.dialog_queue.push_unique(QueuedPrompt::Passphrase {
                key: queue_key,
                id: id.to_string(),
                prompt: prompt.to_string(),
                key_id: hint_key,
                passphrase_id: None,
                root: Some(self.paths.root.clone()),
            });
            return;
        }

        let hint_key = extract_key_hint_key(prompt);
        let is_retry = self
            .passphrase_prompt_counts
            .get(session_id)
            .copied()
            .unwrap_or(0)
            > 0;
        if !is_retry {
            let auto = self
                .vault_passphrase_for_pane(&pane_id)
                .or_else(|| self.mem_passphrase_for_pane(&pane_id))
                .or_else(|| {
                    hint_key
                        .as_deref()
                        .and_then(crate::dialogs::cached_passphrase_for)
                });
            if let Some(pass) = auto.filter(|s| !s.is_empty()) {
                self.record_passphrase_replied(session_id);
                reply_auth(
                    &self.controller.core,
                    id,
                    rus_term_core::AuthReply::Passphrase(Some(pass)),
                );
                return;
            }
        } else if let Some(k) = hint_key.as_deref() {
            // 上一次提交的口令被拒：清掉内存缓存中的错误口令，弹出对话框重新输入。
            invalidate_passphrase_for(k);
        }

        let passphrase_id = self.passphrase_id_for_pane(&pane_id);
        self.dialog_queue.push_unique(QueuedPrompt::Passphrase {
            key: queue_key,
            id: id.to_string(),
            prompt: prompt.to_string(),
            key_id: hint_key.unwrap_or_default(),
            passphrase_id,
            root: Some(self.paths.root.clone()),
        });
    }

    fn vault_passphrase_for_pane(&self, pane_id: &str) -> Option<String> {
        if self.vault_locked {
            return None;
        }
        let cred_id = self.passphrase_id_for_pane(pane_id)?;
        let cred = rus_term_vault::load_credentials(&self.paths.root)
            .ok()?
            .into_iter()
            .find(|c| c.id == cred_id)?;
        rus_term_vault::decrypt_credential_secret(&cred)
            .ok()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
    }

    fn mem_passphrase_for_pane(&self, pane_id: &str) -> Option<String> {
        let profile = self.profile_for_pane(pane_id)?;
        self.passphrase_cache.get(&profile.stable_id()).cloned()
    }

    pub(crate) fn passphrase_id_for_pane(&self, pane_id: &str) -> Option<String> {
        let profile = self.profile_for_pane(pane_id)?;
        let pid = profile.id.as_deref()?;
        self.stored_connections
            .iter()
            .find(|c| c.profile.id.as_deref() == Some(pid))
            .and_then(|c| c.raw_field("passphraseId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn pane_for_session_or_conn(&self, session_or_conn: &str) -> Option<String> {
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
        for (pid, rt) in &self.controller.panes {
            if rt.session_id.as_deref() == Some(session_or_conn)
                && matches!(rt.phase, PanePhase::Open | PanePhase::Connecting)
            {
                return Some(pid.clone());
            }
        }
        None
    }
}
