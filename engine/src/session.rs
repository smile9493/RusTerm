use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh::ChannelMsg;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;

use crate::auth::AuthParams;
use crate::handler::{HostKeyWaiters, KbdWaiters, PassWaiters};
use crate::protocol;
use crate::ssh::{self, TargetSpec};

pub type Sessions = Arc<Mutex<HashMap<String, SessionHandle>>>;
/// 已建立的逻辑 SSH 连接表（每个显式 connection.open 一条）
pub type Connections = Arc<Mutex<HashMap<String, Arc<Connection>>>>;

/// 二进制帧类型（帧头第 1 字节），0x04..0xFF 保留
pub const FRAME_STDIN: u8 = 0x01;
pub const FRAME_STDOUT: u8 = 0x02;
pub const FRAME_STDERR: u8 = 0x03;

/// 一条已认证的 SSH 连接底层句柄
pub struct SharedConn {
    pub handle: russh::client::Handle<crate::handler::SessionHandler>,
    pub upstream: Vec<russh::client::Handle<crate::handler::SessionHandler>>,
    pub remote_forwards: crate::tunnels::ForwardTable,
}

impl SharedConn {
    pub async fn disconnect_all(&self) {
        let _ = self.handle.disconnect(russh::Disconnect::ByApplication, "", "").await;
        for up in &self.upstream {
            let _ = up.disconnect(russh::Disconnect::ByApplication, "", "").await;
        }
    }
}

/// A2：独立 Connection 实体。PTY / SFTP / 隧道 / 监控各持 `Arc<Connection>`，
/// 最后一个强引用释放（或显式 disconnect）时关闭底层 SSH，互不因单个 PTY 退出而连带断开。
pub struct Connection {
    pub id: String,
    pub shared: Arc<SharedConn>,
    pub target: String,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let shared = self.shared.clone();
        tokio::spawn(async move {
            shared.disconnect_all().await;
        });
    }
}

pub struct SessionHandle {
    pub channel: u32,
    pub cmd_tx: mpsc::UnboundedSender<SessionCmd>,
    pub connection_id: String,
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

/// `connection.open` 参数：只描述如何登录目标机
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionOpenParams {
    /// 可选指定 id；省略则引擎生成 UUID
    #[serde(default)]
    pub id: Option<String>,
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub auth: Option<AuthParams>,
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
    #[serde(default)]
    pub proxy_jump: Option<String>,
}

/// `session.open`：传 `connectionId` 时只在已有连接上开 PTY；
/// 兼容旧调用：未传 `connectionId` 但给了 `host` 时内部隐式 `connection.open`。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenParams {
    pub id: String,
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub auth: Option<AuthParams>,
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
    #[serde(default)]
    pub proxy_jump: Option<String>,
    #[serde(default = "default_cols")]
    pub cols: u32,
    #[serde(default = "default_rows")]
    pub rows: u32,
    #[serde(default = "default_term")]
    pub term: String,
}

/// 解析目标并建立底层 SSH 连接（供 Connection 与旧独立连接复用）
pub async fn connect_shared(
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
) -> Result<(Arc<SharedConn>, String), String> {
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
    let target = format!("{}@{}:{}", spec.username, spec.host, spec.port);
    Ok((
        Arc::new(SharedConn {
            handle: established.handle,
            upstream: established.upstream,
            remote_forwards: established.remote_forwards,
        }),
        target,
    ))
}

/// 每条 Connection 只跑一个 keepalive 任务；持有 Weak 引用，Connection 释放后自动停止。
fn spawn_keepalive(
    conn: &Arc<Connection>,
    keepalive_secs: u64,
    sessions: Sessions,
    out_tx: mpsc::UnboundedSender<Message>,
) {
    if keepalive_secs == 0 {
        return;
    }
    let weak = Arc::downgrade(conn);
    let conn_id = conn.id.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(keepalive_secs.max(1)),
            Duration::from_secs(keepalive_secs.max(1)),
        );
        loop {
            interval.tick().await;
            let Some(conn) = weak.upgrade() else { break };
            let t0 = Instant::now();
            match conn.shared.handle.send_ping().await {
                Ok(()) => {
                    let rtt_ms = t0.elapsed().as_millis() as u64;
                    let _ = out_tx.send(Message::Text(protocol::event("connection.latency", json!({
                        "id": conn_id, "rttMs": rtt_ms,
                    })).into()));
                    // 兼容既有 session.latency 消费者：向该连接下各活跃 PTY 同步 RTT
                    let ids: Vec<String> = sessions
                        .lock()
                        .await
                        .iter()
                        .filter(|(_, h)| h.connection_id == conn_id)
                        .map(|(sid, _)| sid.clone())
                        .collect();
                    for sid in ids {
                        let _ = out_tx.send(Message::Text(protocol::event("session.latency", json!({
                            "id": sid, "rttMs": rtt_ms,
                        })).into()));
                    }
                }
                Err(err) => {
                    let _ = out_tx.send(Message::Text(protocol::event("connection.disconnected", json!({
                        "id": conn_id, "reason": format!("keepalive failed: {err}"),
                    })).into()));
                    break;
                }
            }
        }
    });
}

pub async fn open_connection(
    params: ConnectionOpenParams,
    out_tx: mpsc::UnboundedSender<Message>,
    connections: Connections,
    sessions: Sessions,
    hostkey_waiters: HostKeyWaiters,
    kbd_waiters: KbdWaiters,
    pass_waiters: PassWaiters,
) -> Result<Value, String> {
    let id = params.id.unwrap_or_else(|| uuid_v4());
    if connections.lock().await.contains_key(&id) {
        return Err(format!("connection id already exists: {id}"));
    }
    let (shared, target) = connect_shared(
        &params.host,
        params.port,
        params.username.as_deref(),
        params.auth.as_ref(),
        params.use_ssh_config,
        params.proxy_jump.as_deref(),
        &id,
        &out_tx,
        &hostkey_waiters,
        &kbd_waiters,
        &pass_waiters,
    )
    .await?;
    let conn = Arc::new(Connection {
        id: id.clone(),
        shared,
        target: target.clone(),
    });
    connections.lock().await.insert(id.clone(), conn.clone());
    spawn_keepalive(&conn, params.keepalive_secs, sessions, out_tx);
    Ok(json!({ "connectionId": id, "id": id, "target": target }))
}

pub async fn close_connection(connections: &Connections, id: &str) -> Result<(), String> {
    let conn = connections.lock().await.remove(id).ok_or_else(|| format!("unknown connection: {id}"))?;
    conn.shared.disconnect_all().await;
    Ok(())
}

pub async fn exec_for_connection(
    connections: &Connections,
    connection_id: &str,
    command: &str,
    timeout_secs: u64,
) -> Result<Value, String> {
    let conn = connections
        .lock()
        .await
        .get(connection_id)
        .cloned()
        .ok_or_else(|| format!("unknown connection: {connection_id}"))?;
    run_exec(&conn.shared, command, timeout_secs).await
}

/// 在当前连接上跑一条非交互 exec 命令（后台执行，不占用 PTY）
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
    connections: &Connections,
    id: &str,
    command: &str,
    timeout_secs: u64,
) -> Result<Value, String> {
    let target_conn_id = {
        let map = sessions.lock().await;
        map.get(id).map(|h| h.connection_id.clone())
    };
    let cid = target_conn_id.unwrap_or_else(|| id.to_string());
    exec_for_connection(connections, &cid, command, timeout_secs).await
}

/// 根据连接标识（优先 connectionId，兼容 sessionId）解析出 Arc<Connection> 或共享底层连接
pub async fn resolve_connection_ref(
    connections: &Connections,
    sessions: &Sessions,
    connection_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<Option<Arc<Connection>>, String> {
    if let Some(cid) = connection_id.map(str::trim).filter(|s| !s.is_empty()) {
        let conn = connections
            .lock()
            .await
            .get(cid)
            .cloned()
            .ok_or_else(|| format!("unknown connection: {cid}"))?;
        return Ok(Some(conn));
    }
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        let map = sessions.lock().await;
        if let Some(h) = map.get(sid) {
            let cid = h.connection_id.clone();
            drop(map);
            if let Some(conn) = connections.lock().await.get(&cid).cloned() {
                return Ok(Some(conn));
            }
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub async fn open(
    params: OpenParams,
    out_tx: mpsc::UnboundedSender<Message>,
    connections: Connections,
    sessions: Sessions,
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

    let (conn, implicit, target) = if let Some(cid) = params.connection_id.as_deref().filter(|s| !s.is_empty()) {
        let conn = connections
            .lock()
            .await
            .get(cid)
            .cloned()
            .ok_or_else(|| format!("unknown connection: {cid}"))?;
        let target = conn.target.clone();
        (conn, false, target)
    } else {
        if params.host.trim().is_empty() {
            return Err("session.open 需要 connectionId 或 host".into());
        }
        let cid = format!("implicit-{}", params.id);
        let (shared, target) = connect_shared(
            &params.host,
            params.port,
            params.username.as_deref(),
            params.auth.as_ref(),
            params.use_ssh_config,
            params.proxy_jump.as_deref(),
            &cid,
            &out_tx,
            &hostkey_waiters,
            &kbd_waiters,
            &pass_waiters,
        )
        .await?;
        let conn = Arc::new(Connection {
            id: cid.clone(),
            shared,
            target: target.clone(),
        });
        connections.lock().await.insert(cid, conn.clone());
        spawn_keepalive(&conn, params.keepalive_secs, sessions.clone(), out_tx.clone());
        (conn, true, target)
    };

    let opened = open_pty_channel(&conn, &params.term, params.cols, params.rows).await;
    let channel = match opened {
        Ok(ch) => ch,
        Err(err) => {
            if implicit {
                connections.lock().await.remove(&conn.id);
            }
            return Err(err);
        }
    };

    let channel_num = next_channel.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let conn_id = conn.id.clone();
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
                    connection_id: conn_id.clone(),
                },
            );
            true
        }
    };
    if !inserted {
        let _ = channel.close().await;
        if implicit {
            connections.lock().await.remove(&conn_id);
        }
        return Err(format!("session id already exists: {}", params.id));
    }

    tokio::spawn(session_task(
        params.id.clone(),
        channel_num,
        channel,
        conn,
        implicit,
        cmd_rx,
        out_tx,
        connections,
        sessions,
    ));

    Ok(json!({
        "id": params.id,
        "channel": channel_num,
        "connectionId": conn_id,
        "target": target,
    }))
}

async fn open_pty_channel(
    conn: &Arc<Connection>,
    term: &str,
    cols: u32,
    rows: u32,
) -> Result<russh::Channel<russh::client::Msg>, String> {
    let channel = conn
        .shared
        .handle
        .channel_open_session()
        .await
        .map_err(|err| format!("open session channel: {err}"))?;
    channel
        .request_pty(false, term, cols, rows, 0, 0, &[])
        .await
        .map_err(|err| format!("request pty: {err}"))?;
    channel
        .request_shell(true)
        .await
        .map_err(|err| format!("request shell: {err}"))?;
    Ok(channel)
}

#[allow(clippy::too_many_arguments)]
async fn session_task(
    id: String,
    channel_num: u32,
    mut channel: russh::Channel<russh::client::Msg>,
    conn: Arc<Connection>,
    implicit: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
    out_tx: mpsc::UnboundedSender<Message>,
    connections: Connections,
    sessions: Sessions,
) {
    let mut exit_code: Option<u32> = None;
    let mut clean_close = false;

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
        }
    }

    let _ = channel.close().await;
    sessions.lock().await.remove(&id);

    // 隐式旧模型连接：当没有其它 PTY 使用且外部引用只剩连接表时回收表项；
    // 若仍有 SFTP/隧道持有 Arc<Connection>，连接本身继续保持。
    if implicit {
        let still_used = sessions
            .lock()
            .await
            .values()
            .any(|h| h.connection_id == conn.id);
        if !still_used {
            let strong = {
                let map = connections.lock().await;
                map.get(&conn.id).map(Arc::strong_count).unwrap_or(0)
            };
            if strong <= 2 {
                connections.lock().await.remove(&conn.id);
            }
        }
    }

    if !clean_close {
        let _ = out_tx.send(Message::Text(
            protocol::event("session.disconnected", json!({
                "id": id,
                "reason": if exit_code.is_some() { "remote closed" } else { "transport closed" },
            })).into(),
        ));
    }
    let _ = out_tx.send(Message::Text(
        protocol::event("session.exit", json!({"id": id, "code": exit_code})).into(),
    ));
    drop(conn);
}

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

fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("getrandom failed");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}
