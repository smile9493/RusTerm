use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use russh::client::Handler;
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::hostkeys;
use crate::types::{AuthReply, CoreEvent};

pub type HostKeyWaiters =
    Arc<Mutex<HashMap<String, oneshot::Sender<crate::handler::HostKeyDecision>>>>;
pub type KbdWaiters = Arc<Mutex<HashMap<String, oneshot::Sender<Option<Vec<String>>>>>>;
pub type PassWaiters = Arc<Mutex<HashMap<String, oneshot::Sender<Option<String>>>>>;

static PROMPT_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_prompt_id(session_id: &str, kind: &str) -> String {
    format!(
        "{session_id}:{kind}:{}",
        PROMPT_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Debug, Clone, Copy)]
pub struct HostKeyDecision {
    pub accept: bool,
    pub remember: bool,
}

pub async fn respond_hostkey(
    waiters: &HostKeyWaiters,
    prompt_id: &str,
    accept: bool,
    remember: bool,
) -> Result<(), String> {
    let tx = waiters
        .lock()
        .await
        .remove(prompt_id)
        .ok_or_else(|| format!("no pending host key request: {prompt_id}"))?;
    tx.send(HostKeyDecision { accept, remember })
        .map_err(|_| format!("host key prompt already closed: {prompt_id}"))
}

pub async fn respond_auth(
    kbd: &KbdWaiters,
    pass: &PassWaiters,
    prompt_id: &str,
    reply: AuthReply,
) -> Result<(), String> {
    match reply {
        AuthReply::Kbd(responses) => {
            let tx =
                kbd.lock().await.remove(prompt_id).ok_or_else(|| {
                    format!("no pending keyboard-interactive prompt: {prompt_id}")
                })?;
            let _ = tx.send(responses);
            Ok(())
        }
        AuthReply::Passphrase(passphrase) => {
            let tx = pass
                .lock()
                .await
                .remove(prompt_id)
                .ok_or_else(|| format!("no pending passphrase prompt: {prompt_id}"))?;
            let _ = tx.send(passphrase);
            Ok(())
        }
    }
}

/// 交互式认证提示回调，按 sessionId 归属外层会话，经 CoreEvent 发给 UI 或 WS 薄壳。
#[derive(Clone)]
pub struct Prompter {
    pub session_id: String,
    pub event_tx: mpsc::UnboundedSender<CoreEvent>,
    pub hostkey_waiters: HostKeyWaiters,
    pub kbd_waiters: KbdWaiters,
    pub pass_waiters: PassWaiters,
}

impl Prompter {
    pub async fn ask_host_key(
        &self,
        host: &str,
        port: u16,
        fingerprint: &str,
        algorithm: &str,
        changed: bool,
    ) -> HostKeyDecision {
        let id = next_prompt_id(&self.session_id, "hk");
        let (tx, rx) = oneshot::channel();
        self.hostkey_waiters.lock().await.insert(id.clone(), tx);
        let _ = self.event_tx.send(CoreEvent::HostKeyPrompt {
            id: id.clone(),
            session_id: self.session_id.clone(),
            host: host.to_string(),
            port,
            fingerprint: fingerprint.to_string(),
            algorithm: algorithm.to_string(),
            known: false,
            changed,
        });
        match tokio::time::timeout(Duration::from_secs(120), rx).await {
            Ok(Ok(decision)) => decision,
            _ => {
                self.hostkey_waiters.lock().await.remove(&id);
                HostKeyDecision {
                    accept: false,
                    remember: false,
                }
            }
        }
    }

    pub async fn ask_kbd(
        &self,
        name: &str,
        instructions: &str,
        prompts: &[(String, bool)],
    ) -> Option<Vec<String>> {
        let id = next_prompt_id(&self.session_id, "kbd");
        let (tx, rx) = oneshot::channel();
        self.kbd_waiters.lock().await.insert(id.clone(), tx);
        let _ = self.event_tx.send(CoreEvent::KbdPrompt {
            id: id.clone(),
            session_id: self.session_id.clone(),
            name: name.to_string(),
            instructions: instructions.to_string(),
            prompts: prompts.to_vec(),
        });
        match tokio::time::timeout(Duration::from_secs(180), rx).await {
            Ok(Ok(responses)) => responses,
            _ => {
                self.kbd_waiters.lock().await.remove(&id);
                None
            }
        }
    }

    pub async fn ask_passphrase(&self, hint: &str) -> Option<String> {
        let id = next_prompt_id(&self.session_id, "pass");
        let (tx, rx) = oneshot::channel();
        self.pass_waiters.lock().await.insert(id.clone(), tx);
        let _ = self.event_tx.send(CoreEvent::PassphrasePrompt {
            id: id.clone(),
            session_id: self.session_id.clone(),
            prompt: hint.to_string(),
        });
        match tokio::time::timeout(Duration::from_secs(180), rx).await {
            Ok(Ok(pass)) => pass.filter(|s| !s.is_empty()),
            _ => {
                self.pass_waiters.lock().await.remove(&id);
                None
            }
        }
    }
}

pub struct SessionHandler {
    pub prompter: Prompter,
    pub host: String,
    pub port: u16,
    pub strict_host_key: bool,
    pub known_hosts_path: Option<PathBuf>,
    pub remote_forwards: crate::tunnels::ForwardTable,
    pub disconnect_notify: Option<crate::ssh::DisconnectNotify>,
}

impl Handler for SessionHandler {
    type Error = russh::Error;

    async fn disconnected(
        &mut self,
        reason: russh::client::DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        if let Some(cb) = &self.disconnect_notify {
            let text = match &reason {
                russh::client::DisconnectReason::ReceivedDisconnect(info) => {
                    format!(
                        "remote disconnect ({:?}): {}",
                        info.reason_code, info.message
                    )
                }
                russh::client::DisconnectReason::Error(err) => format!("transport error: {err}"),
            };
            cb(&text);
        }
        Ok(())
    }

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
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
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
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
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
        let default_path = hostkeys::known_hosts_path().ok();
        let target_path = self.known_hosts_path.as_ref().or(default_path.as_ref());
        let (known, changed) = hostkeys::check_at(
            target_path.map(|p| p.as_path()),
            &self.host,
            self.port,
            &key,
        );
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
            let target = target_path;
            if let Some(path) = target
                && let Err(err) = hostkeys::remember_at(path, &self.host, self.port, &key, changed)
            {
                tracing::warn!(error = %err, host = %self.host, "记录主机密钥失败");
            }
        }
        Ok(decision.accept)
    }
}
