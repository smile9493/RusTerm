use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, Handler};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::hostkeys;
use crate::protocol;

pub type Sessions = Arc<Mutex<HashMap<String, SessionHandle>>>;

#[derive(Debug, Clone, Copy)]
pub struct HostKeyDecision {
    pub accept: bool,
    pub remember: bool,
}

pub type HostKeyWaiters = Arc<Mutex<HashMap<String, oneshot::Sender<HostKeyDecision>>>>;

/// 二进制帧类型（帧头第 1 字节），0x04..0xFF 保留
pub const FRAME_STDIN: u8 = 0x01;
pub const FRAME_STDOUT: u8 = 0x02;
pub const FRAME_STDERR: u8 = 0x03;

pub struct SessionHandle {
    pub channel: u32,
    pub cmd_tx: mpsc::UnboundedSender<SessionCmd>,
}

pub enum SessionCmd {
    Data(Vec<u8>),
    Resize { cols: u32, rows: u32 },
    Close,
}

fn default_port() -> u16 {
    22
}
fn default_cols() -> u32 {
    80
}
fn default_rows() -> u32 {
    24
}
fn default_term() -> String {
    "xterm-256color".into()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenParams {
    pub id: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    pub auth: AuthParams,
    #[serde(default = "default_cols")]
    pub cols: u32,
    #[serde(default = "default_rows")]
    pub rows: u32,
    #[serde(default = "default_term")]
    pub term: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum AuthParams {
    Password {
        password: String,
    },
    Key {
        #[serde(default)]
        private_key: Option<String>,
        #[serde(default)]
        private_key_path: Option<String>,
        #[serde(default)]
        passphrase: Option<String>,
    },
}

struct SessionHandler {
    session_id: String,
    host: String,
    port: u16,
    out_tx: mpsc::UnboundedSender<Message>,
    waiters: HostKeyWaiters,
}

impl Handler for SessionHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let algorithm = key.algorithm().as_str().to_string();

        let (known, changed) = match keys::check_known_hosts(&self.host, self.port, &key) {
            Ok(true) => (true, false),
            Ok(false) => (false, false),
            Err(keys::Error::KeyChanged { .. }) => (false, true),
            Err(_) => (false, false),
        };
        if known {
            return Ok(true);
        }

        let (tx, rx) = oneshot::channel();
        self.waiters.lock().await.insert(self.session_id.clone(), tx);

        let evt = protocol::event(
            "hostkey.verify",
            json!({
                "id": self.session_id.as_str(),
                "host": self.host.as_str(),
                "port": self.port,
                "fingerprint": fingerprint,
                "algorithm": algorithm,
                "known": known,
                "changed": changed,
            }),
        );
        let _ = self.out_tx.send(Message::Text(evt.into()));

        match tokio::time::timeout(Duration::from_secs(120), rx).await {
            Ok(Ok(decision)) => {
                if decision.accept && decision.remember {
                    // 落盘失败只记警告，不阻断已确认的连接
                    if let Err(err) =
                        hostkeys::remember(&self.host, self.port, &key, changed)
                    {
                        tracing::warn!(error = %err, host = %self.host, "记录主机密钥失败");
                    }
                }
                Ok(decision.accept)
            }
            _ => {
                self.waiters.lock().await.remove(&self.session_id);
                Ok(false)
            }
        }
    }
}

pub async fn open(
    params: OpenParams,
    out_tx: mpsc::UnboundedSender<Message>,
    sessions: Sessions,
    waiters: HostKeyWaiters,
    next_channel: &std::sync::atomic::AtomicU32,
) -> Result<Value, String> {
    if params.id.is_empty() {
        return Err("session id must not be empty".into());
    }
    if sessions.lock().await.contains_key(&params.id) {
        return Err(format!("session id already exists: {}", params.id));
    }

    let mut config = client::Config::default();
    config.inactivity_timeout = None;
    let config = Arc::new(config);
    let handler = SessionHandler {
        session_id: params.id.clone(),
        host: params.host.clone(),
        port: params.port,
        out_tx: out_tx.clone(),
        waiters: waiters.clone(),
    };
    let mut handle = client::connect(config, (params.host.as_str(), params.port), handler)
        .await
        .map_err(|err| format!("connect {}:{} failed: {err}", params.host, params.port))?;

    let auth_result = match &params.auth {
        AuthParams::Password { password } => handle
            .authenticate_password(params.username.clone(), password.clone())
            .await
            .map_err(|err| format!("authenticate: {err}"))?,
        AuthParams::Key {
            private_key,
            private_key_path,
            passphrase,
        } => {
            let key = if let Some(pem) = private_key {
                keys::decode_secret_key(pem, passphrase.as_deref())
                    .map_err(|err| format!("invalid private key: {err}"))?
            } else if let Some(path) = private_key_path {
                keys::load_secret_key(path, passphrase.as_deref())
                    .map_err(|err| format!("load private key {path}: {err}"))?
            } else {
                return Err("auth: privateKey or privateKeyPath required".into());
            };
            let hash_alg = handle
                .best_supported_rsa_hash()
                .await
                .map_err(|err| format!("rsa hash probe: {err}"))?
                .flatten();
            handle
                .authenticate_publickey(
                    params.username.clone(),
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                )
                .await
                .map_err(|err| format!("authenticate: {err}"))?
        }
    };
    if !auth_result.success() {
        let _ = handle
            .disconnect(Disconnect::ByApplication, "authentication failed", "en")
            .await;
        return Err("authentication rejected by server".into());
    }

    let channel = handle
        .channel_open_session()
        .await
        .map_err(|err| format!("open session channel: {err}"))?;
    channel
        .request_pty(false, &params.term, params.cols, params.rows, 0, 0, &[])
        .await
        .map_err(|err| format!("request pty: {err}"))?;
    channel
        .request_shell(true)
        .await
        .map_err(|err| format!("request shell: {err}"))?;

    let channel_num = next_channel.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let inserted = {
        let mut map = sessions.lock().await;
        if map.contains_key(&params.id) {
            false
        } else {
            map.insert(
                params.id.clone(),
                SessionHandle {
                    channel: channel_num,
                    cmd_tx,
                },
            );
            true
        }
    };
    if !inserted {
        let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
        return Err(format!("session id already exists: {}", params.id));
    }

    tokio::spawn(session_task(
        params.id.clone(),
        channel_num,
        channel,
        handle,
        cmd_rx,
        out_tx,
        sessions,
    ));

    Ok(json!({"id": params.id, "channel": channel_num}))
}

async fn session_task(
    id: String,
    channel_num: u32,
    mut channel: russh::Channel<russh::client::Msg>,
    handle: client::Handle<SessionHandler>,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
    out_tx: mpsc::UnboundedSender<Message>,
    sessions: Sessions,
) {
    let mut exit_code: Option<u32> = None;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(SessionCmd::Data(bytes)) => {
                    if let Err(err) = channel.data_bytes(bytes).await {
                        send_error(&out_tx, &id, &format!("write failed: {err}"));
                        break;
                    }
                }
                Some(SessionCmd::Resize { cols, rows }) => {
                    if let Err(err) = channel.window_change(cols, rows, 0, 0).await {
                        tracing::debug!(session = %id, error = %err, "window_change failed");
                    }
                }
                Some(SessionCmd::Close) | None => {
                    let _ = channel.eof().await;
                    let _ = channel.close().await;
                    break;
                }
            },
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) => {
                    send_binary(&out_tx, channel_num, FRAME_STDOUT, &data);
                }
                Some(ChannelMsg::ExtendedData { data, ext }) => {
                    // SSH 里 ext=1 表示 stderr，其余按 stdout 处理
                    let kind = if ext == 1 { FRAME_STDERR } else { FRAME_STDOUT };
                    send_binary(&out_tx, channel_num, kind, &data);
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    exit_code = Some(exit_status);
                }
                Some(ChannelMsg::Close) | None => break,
                Some(_) => {}
            }
        }
    }

    sessions.lock().await.remove(&id);
    let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
    let _ = out_tx.send(Message::Text(
        protocol::event("session.exit", json!({"id": id, "code": exit_code})).into(),
    ));
}

/// 帧格式：`[u8 frame_type][u32 channel_id BE][payload]`，共 5 字节帧头
fn send_binary(out_tx: &mpsc::UnboundedSender<Message>, channel: u32, kind: u8, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let mut frame = Vec::with_capacity(5 + data.len());
    frame.push(kind);
    frame.extend_from_slice(&channel.to_be_bytes());
    frame.extend_from_slice(data);
    let _ = out_tx.send(Message::Binary(frame.into()));
}

fn send_error(out_tx: &mpsc::UnboundedSender<Message>, id: &str, message: &str) {
    let _ = out_tx.send(Message::Text(
        protocol::event("session.error", json!({"id": id, "message": message})).into(),
    ));
}
