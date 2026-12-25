use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh::ChannelMsg;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;

use crate::auth::AuthParams;
use crate::handler::{HostKeyWaiters, KbdWaiters, PassWaiters, SessionHandler};
use crate::protocol;
use crate::ssh::{self, TargetSpec};
use crate::tunnels::{ForwardTable, TunnelHandle, Tunnels};

pub type Sessions = Arc<Mutex<HashMap<String, SessionHandle>>>;

/// 二进制帧类型（帧头第 1 字节），0x04..0xFF 保留
pub const FRAME_STDIN: u8 = 0x01;
pub const FRAME_STDOUT: u8 = 0x02;
pub const FRAME_STDERR: u8 = 0x03;

/// 一条已认证的 SSH 连接：PTY 会话、SFTP、隧道与后台 exec 共用
pub struct SharedConn {
    pub handle: russh::client::Handle<SessionHandler>,
    pub upstream: Vec<russh::client::Handle<SessionHandler>>,
    pub remote_forwards: ForwardTable,
}

impl SharedConn {
    pub async fn disconnect_all(&self) {
        let _ = self.handle.disconnect(russh::Disconnect::ByApplication, "", "").await;
        for up in &self.upstream {
            let _ = up.disconnect(russh::Disconnect::ByApplication, "", "").await;
        }
    }
}

pub struct SessionHandle {
    pub channel: u32,
    pub cmd_tx: mpsc::UnboundedSender<SessionCmd>,
    pub conn: Arc<SharedConn>,
}

pub enum SessionCmd {
    Data(Vec<u8>),
    Resize { cols: u32, rows: u32 },
    Close,
}

fn default_true() -> bool {
    true
}
fn default_keepalive() -> u64 {
    30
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
    /// 前端指定的会话字符串 id，同一连接内唯一
    pub id: String,
    /// IP、主机名，或 ~/.ssh/config 里的 Host 别名
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    /// 省略或为 {"type":"auto"} 时：Agent → IdentityFile/默认私钥 → 键盘交互
    #[serde(default)]
    pub auth: Option<AuthParams>,
    /// 默认 true：解析本机 ~/.ssh/config（含 User/Port/IdentityFile/ProxyJump/UserKnownHostsFile）
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    /// 秒；0 表示关闭 keepalive。开启时周期 send_ping 并上报 session.latency（rttMs）
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
    /// 显式指定 ProxyJump（如 "user@jump:22"），优先于 ssh config；空字符串表示不用跳板
    #[serde(default)]
    pub proxy_jump: Option<String>,
    #[serde(default = "default_cols")]
    pub cols: u32,
    #[serde(default = "default_rows")]
    pub rows: u32,
    #[serde(default = "default_term")]
    pub term: String,
}

/// 根据参数解析目标并建立 SSH 连接（供 session.open 与 sftp.connect / tunnel.start 复用）
pub async fn connect_target(
    host: &str,
    port: Option<u16>,
    username: Option<&str>,
    auth: Option<&AuthParams>,
    use_ssh_config: bool,
    proxy_jump: Option<&str>,
    conn_id: &str,
    out_tx: &mpsc::UnboundedSender<Message>,
    hostkey_waiters: &HostKeyWaiters,
    kbd_waiters: &KbdWaiters,
    pass_waiters: &PassWaiters,
) -> Result<Arc<SharedConn>, String> {
    let mut spec: TargetSpec = ssh::resolve_target(host, port, username, use_ssh_config);
    if let Some(jump) = proxy_jump {
        spec.proxy_jump = if jump.trim().is_empty() { None } else { Some(jump.trim().to_string()) };
    }
    let established = ssh::establish(
        &spec,
        auth,
        conn_id,
        out_tx,
        hostkey_waiters,
        kbd_waiters,
        pass_waiters,
    )
    .await?;
    Ok(Arc::new(SharedConn {
        handle: established.handle,
        upstream: established.upstream,
        remote_forwards: Arc::new(std::sync::Mutex::new(HashMap::new())),
    }))
}

/// 在当前连接上跑一条非交互 exec 命令（后台执行，不占用 PTY），供状态监控与前端工具调用
pub async fn run_exec(conn: &SharedConn, command: &str, timeout_secs: u64) -> Result<Value, String> {
    if command.len() > 8192 {
        return Err("exec command too long".into());
    }
    let fut = async {
        let mut ch = conn
            .handle
            .channel_open_session()
            .await
            .map_err(|e| format!("exec open channel: {e}"))?;
        ch.exec(true, command.as_bytes())
            .await
            .map_err(|e| format!("exec request: {e}"))?;

        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let mut exit_code: Option<u32> = None;
        while let Some(msg) = ch.wait().await {
            match msg {
                ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, ext: 1 } => stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => exit_code = Some(exit_status),
                ChannelMsg::Close => break,
                // SSH 中 eof 早于 exit-status，遇到 Eof 继续等 Close，不能提前 break
                _ => {}
            }
        }
        let _ = ch.close().await;
        Ok(json!({
            "stdout": String::from_utf8_lossy(&stdout),
            "stderr": String::from_utf8_lossy(&stderr),
            "code": exit_code,
        }))
    };
    tokio::time::timeout(Duration::from_secs(timeout_secs.clamp(1, 60)), fut)
        .await
        .map_err(|_| "exec timeout".to_string())?
}

pub async fn exec_for_session(
    sessions: &Sessions,
    id: &str,
    command: &str,
    timeout_secs: u64,
) -> Result<Value, String> {
    let conn = {
        let map = sessions.lock().await;
        map.get(id).map(|h| h.conn.clone())
    }
    .ok_or_else(|| format!("unknown session: {id}"))?;
    run_exec(&conn, command, timeout_secs).await
}

#[allow(clippy::too_many_arguments)]
pub async fn open(
    params: OpenParams,
    out_tx: mpsc::UnboundedSender<Message>,
    sessions: Sessions,
    tunnels: Tunnels,
    hostkey_waiters: HostKeyWaiters,
    kbd_waiters: KbdWaiters,
    pass_waiters: PassWaiters,
    next_channel: &std::sync::atomic::AtomicU32,
) -> Result<Value, String> {
    if params.id.is_empty() {
        return Err("session id must not be empty".into());
    }
    if sessions.lock().await.contains_key(&params.id) {
        return Err(format!("session id already exists: {}", params.id));
    }

    let mut spec: TargetSpec = ssh::resolve_target(
        &params.host,
        params.port,
        params.username.as_deref(),
        params.use_ssh_config,
    );
    if let Some(jump) = &params.proxy_jump {
        spec.proxy_jump = if jump.trim().is_empty() { None } else { Some(jump.trim().to_string()) };
    }

    let established = ssh::establish(
        &spec,
        params.auth.as_ref(),
        &params.id,
        &out_tx,
        &hostkey_waiters,
        &kbd_waiters,
        &pass_waiters,
    )
    .await?;
    let remote_forwards: ForwardTable = established.remote_forwards.clone();
    let conn = Arc::new(SharedConn {
        handle: established.handle,
        upstream: established.upstream,
        remote_forwards,
    });

    let channel = conn
        .handle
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
                    conn: conn.clone(),
                },
            );
            true
        }
    };
    if !inserted {
        conn.disconnect_all().await;
        return Err(format!("session id already exists: {}", params.id));
    }

    tokio::spawn(session_task(
        params.id.clone(),
        channel_num,
        channel,
        conn,
        params.keepalive_secs,
        cmd_rx,
        out_tx,
        sessions,
        tunnels,
    ));

    Ok(json!({
        "id": params.id,
        "channel": channel_num,
        "target": format!("{}@{}:{}", spec.username, spec.host, spec.port),
    }))
}

#[allow(clippy::too_many_arguments)]
async fn session_task(
    id: String,
    channel_num: u32,
    mut channel: russh::Channel<russh::client::Msg>,
    conn: Arc<SharedConn>,
    keepalive_secs: u64,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
    out_tx: mpsc::UnboundedSender<Message>,
    sessions: Sessions,
    tunnels: Tunnels,
) {
    let mut exit_code: Option<u32> = None;
    let mut clean_close = false;
    let mut last_rtt: Option<u64> = None;

    let mut keepalive_tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(keepalive_secs.max(1)),
        Duration::from_secs(keepalive_secs.max(1)),
    );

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
                    clean_close = true;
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
                    let kind = if ext == 1 { FRAME_STDERR } else { FRAME_STDOUT };
                    send_binary(&out_tx, channel_num, kind, &data);
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    exit_code = Some(exit_status);
                    clean_close = true;
                }
                Some(ChannelMsg::Close) | None => break,
                Some(_) => {}
            },
            _ = keepalive_tick.tick(), if keepalive_secs > 0 => {
                let t0 = Instant::now();
                match conn.handle.send_ping().await {
                    Ok(()) => {
                        let rtt_ms = t0.elapsed().as_millis() as u64;
                        last_rtt = Some(rtt_ms);
                        let _ = out_tx.send(Message::Text(protocol::event("session.latency", json!({
                            "id": id, "rttMs": rtt_ms,
                        })).into()));
                    }
                    Err(err) => {
                        send_error(&out_tx, &id, &format!("keepalive 失败，连接已断开: {err}"));
                        break;
                    }
                }
            }
        }
    }

    sessions.lock().await.remove(&id);
    // 关闭仍挂在该会话上的隧道（隧道任务同时收到 stop 信号）
    let owned: Vec<(String, tokio::sync::watch::Sender<bool>)> = tunnels
        .lock()
        .await
        .iter()
        .filter(|(_, h): &(&String, &TunnelHandle)| h.info.session_id.as_deref() == Some(id.as_str()))
        .map(|(tid, h)| (tid.clone(), h.stop_tx.clone()))
        .collect();
    for (_, tx) in owned {
        let _ = tx.send(true);
    }

    conn.disconnect_all().await;

    if !clean_close {
        let _ = out_tx.send(Message::Text(
            protocol::event("session.disconnected", json!({
                "id": id,
                "reason": if exit_code.is_some() { "remote closed" } else { "transport closed" },
                "rttMs": last_rtt,
            })).into(),
        ));
    }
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
