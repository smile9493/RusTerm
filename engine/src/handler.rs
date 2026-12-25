use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use russh::client::Handler;
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::hostkeys;
use crate::protocol;

pub type HostKeyWaiters = Arc<Mutex<HashMap<String, oneshot::Sender<HostKeyDecision>>>>;
pub type KbdWaiters = Arc<Mutex<HashMap<String, oneshot::Sender<Option<Vec<String>>>>>>;
pub type PassWaiters = Arc<Mutex<HashMap<String, oneshot::Sender<Option<String>>>>>;

static PROMPT_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_prompt_id(session_id: &str, kind: &str) -> String {
    format!("{session_id}:{kind}:{}", PROMPT_SEQ.fetch_add(1, Ordering::Relaxed))
}

#[derive(Debug, Clone, Copy)]
pub struct HostKeyDecision {
    pub accept: bool,
    pub remember: bool,
}

/// 一组弹窗回调通道，按 sessionId 归属外层会话（多级跳板共用外层会话 id，便于前端定位标签）
#[derive(Clone)]
pub struct Prompter {
    pub session_id: String,
    pub out_tx: mpsc::UnboundedSender<Message>,
    pub hostkey_waiters: HostKeyWaiters,
    pub kbd_waiters: KbdWaiters,
    pub pass_waiters: PassWaiters,
}

impl Prompter {
    fn send_event(&self, name: &str, data: serde_json::Value) {
        let _ = self.out_tx.send(Message::Text(protocol::event(name, data).into()));
    }

    pub async fn ask_host_key(
        &self,
        host: &str,
        port: u16,
        fingerprint: &str,
        algorithm: &str,
        changed: bool,
    ) -> HostKeyDecision {
        let prompt_id = next_prompt_id(&self.session_id, "hk");
        let (tx, rx) = oneshot::channel();
        self.hostkey_waiters.lock().await.insert(prompt_id.clone(), tx);

        self.send_event(
            "hostkey.verify",
            serde_json::json!({
                "id": prompt_id,
                "sessionId": self.session_id,
                "host": host,
                "port": port,
                "fingerprint": fingerprint,
                "algorithm": algorithm,
                "known": false,
                "changed": changed,
            }),
        );

        match tokio::time::timeout(Duration::from_secs(120), rx).await {
            Ok(Ok(decision)) => decision,
            _ => {
                self.hostkey_waiters.lock().await.remove(&prompt_id);
                HostKeyDecision { accept: false, remember: false }
            }
        }
    }

    pub async fn ask_kbd(
        &self,
        name: &str,
        instructions: &str,
        prompts: &[(String, bool)],
    ) -> Option<Vec<String>> {
        let prompt_id = next_prompt_id(&self.session_id, "kbd");
        let (tx, rx) = oneshot::channel();
        self.kbd_waiters.lock().await.insert(prompt_id.clone(), tx);

        let items: Vec<serde_json::Value> = prompts
            .iter()
            .map(|(text, echo)| serde_json::json!({"prompt": text, "echo": *echo}))
            .collect();
        self.send_event(
            "auth.kbdinteractive",
            serde_json::json!({
                "id": prompt_id,
                "sessionId": self.session_id,
                "name": name,
                "instructions": instructions,
                "prompts": items,
            }),
        );

        match tokio::time::timeout(Duration::from_secs(180), rx).await {
            Ok(Ok(responses)) => responses,
            _ => {
                self.kbd_waiters.lock().await.remove(&prompt_id);
                None
            }
        }
    }

    pub async fn ask_passphrase(&self, hint: &str) -> Option<String> {
        let prompt_id = next_prompt_id(&self.session_id, "pass");
        let (tx, rx) = oneshot::channel();
        self.pass_waiters.lock().await.insert(prompt_id.clone(), tx);

        self.send_event(
            "auth.passphrase",
            serde_json::json!({
                "id": prompt_id,
                "sessionId": self.session_id,
                "prompt": hint,
            }),
        );

        match tokio::time::timeout(Duration::from_secs(180), rx).await {
            Ok(Ok(pass)) => pass.filter(|s| !s.is_empty()),
            _ => {
                self.pass_waiters.lock().await.remove(&prompt_id);
                None
            }
        }
    }
}

pub struct SessionHandler {
    pub prompter: Prompter,
    pub host: String,
    pub port: u16,
    /// StrictHostKeyChecking=no 时不校验主机密钥
    pub strict_host_key: bool,
    /// UserKnownHostsFile；None 用引擎默认 ~/.ssh/known_hosts
    pub known_hosts_path: Option<PathBuf>,
    /// 远端转发端口 → 本地目标映射（键：`tcp:<port>` / `unix:<path>`）
    pub remote_forwards: crate::tunnels::ForwardTable,
}

impl Handler for SessionHandler {
    type Error = russh::Error;

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<russh::client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: russh::client::ChannelOpenHandle,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let target = self
            .remote_forwards
            .lock()
            .ok()
            .and_then(|map| map.get(&format!("tcp:{connected_port}")).cloned());
        match target {
            Some(target) => {
                reply.accept().await;
                crate::tunnels::handle_forwarded_channel(channel, target);
            }
            None => {
                reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            }
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        channel: russh::Channel<russh::client::Msg>,
        socket_path: &str,
        reply: russh::client::ChannelOpenHandle,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let target = self
            .remote_forwards
            .lock()
            .ok()
            .and_then(|map| map.get(&format!("unix:{socket_path}")).cloned());
        match target {
            Some(target) => {
                reply.accept().await;
                crate::tunnels::handle_forwarded_channel(channel, target);
            }
            None => {
                reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            }
        }
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        if !self.strict_host_key {
            return Ok(true);
        }

        let key = server_public_key.public_key();
        let (known, changed) =
            hostkeys::check_at(self.known_hosts_path.as_deref(), &self.host, self.port, &key);
        if known {
            return Ok(true);
        }

        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let algorithm = key.algorithm().as_str().to_string();
        let decision = self
            .prompter
            .ask_host_key(&self.host, self.port, &fingerprint, &algorithm, changed)
            .await;

        if decision.accept && decision.remember {
            let default_path = hostkeys::known_hosts_path().ok();
            let target = self.known_hosts_path.as_ref().or(default_path.as_ref());
            if let Some(path) = target {
                if let Err(err) =
                    hostkeys::remember_at(path, &self.host, self.port, &key, changed)
                {
                    tracing::warn!(error = %err, host = %self.host, "记录主机密钥失败");
                }
            }
        }
        Ok(decision.accept)
    }
}
