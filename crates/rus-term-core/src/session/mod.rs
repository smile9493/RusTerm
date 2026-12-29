mod task;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, mpsc};

use crate::context::CoreContext;
use crate::ssh::{self, TargetSpec};
use crate::types::{ConnectionInfo, ConnectionParams, ExecResult, PtyInfo, PtyOpenParams};

pub type Sessions = Arc<Mutex<HashMap<String, SessionHandle>>>;
pub type Connections = Arc<Mutex<HashMap<String, Arc<Connection>>>>;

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
        let _ = self
            .handle
            .disconnect(russh::Disconnect::ByApplication, "", "")
            .await;
        for up in &self.upstream {
            let _ = up
                .disconnect(russh::Disconnect::ByApplication, "", "")
                .await;
        }
    }
}

/// 独立 Connection 实体：PTY / SFTP / 隧道 / 监控共享强引用，最后一个释放时关闭底层 SSH。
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

#[allow(clippy::too_many_arguments)]
pub async fn connect_shared(
    ctx: &Arc<CoreContext>,
    host: &str,
    port: Option<u16>,
    username: Option<&str>,
    auth: Option<&crate::auth::AuthParams>,
    use_ssh_config: bool,
    proxy_jump: Option<&str>,
    conn_id: &str,
) -> Result<(Arc<SharedConn>, String), String> {
    let mut spec: TargetSpec = ssh::resolve_target(host, port, username, use_ssh_config);
    if let Some(jump) = proxy_jump {
        spec.proxy_jump = if jump.trim().is_empty() {
            None
        } else {
            Some(jump.trim().to_string())
        };
    }
    let prompter = ctx.prompter(conn_id);
    let remote_forwards = ctx.new_forward_table();
    let weak_ctx = Arc::downgrade(ctx);
    let notify_cid = conn_id.to_string();
    let disconnect_notify: ssh::DisconnectNotify = Arc::new(move |reason: &str| {
        if let Some(strong) = weak_ctx.upgrade() {
            let intentional = strong
                .intentional_disconnects
                .lock()
                .map(|s| s.contains(&notify_cid))
                .unwrap_or(false);
            if !intentional && strong.mark_disconnected_once(&notify_cid) {
                let _ = strong
                    .event_tx
                    .send(crate::types::CoreEvent::ConnectionDisconnected {
                        connection_id: notify_cid.clone(),
                        reason: reason.to_string(),
                    });
            }
        }
    });
    let hop_ctx = ssh::HopContext {
        session_id: conn_id,
        prompter: &prompter,
        remote_forwards,
        disconnect_notify: Some(disconnect_notify),
    };
    let established = ssh::establish(&spec, auth, &hop_ctx).await?;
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

fn spawn_keepalive(ctx: &Arc<CoreContext>, conn: &Arc<Connection>, keepalive_secs: u64) {
    if keepalive_secs == 0 {
        return;
    }
    let weak = Arc::downgrade(conn);
    let conn_id = conn.id.clone();
    let ctx = Arc::clone(ctx);
    tokio::spawn(async move {
        let interval_secs = keepalive_secs.max(1);
        let mut interval = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(interval_secs),
            Duration::from_secs(interval_secs),
        );
        loop {
            interval.tick().await;
            let Some(conn) = weak.upgrade() else { break };
            let t0 = Instant::now();
            match conn.shared.handle.send_ping().await {
                Ok(()) => {
                    let rtt_ms = t0.elapsed().as_millis() as u64;
                    let _ = ctx
                        .event_tx
                        .send(crate::types::CoreEvent::ConnectionLatency {
                            connection_id: conn_id.clone(),
                            rtt_ms,
                        });
                    let ids: Vec<String> = ctx
                        .sessions
                        .lock()
                        .await
                        .iter()
                        .filter(|(_, h)| h.connection_id == conn_id)
                        .map(|(sid, _)| sid.clone())
                        .collect();
                    for session_id in ids {
                        let _ = ctx
                            .event_tx
                            .send(crate::types::CoreEvent::PtyLatency { session_id, rtt_ms });
                    }
                }
                Err(err) => {
                    let intentional = ctx
                        .intentional_disconnects
                        .lock()
                        .map(|s| s.contains(&conn_id))
                        .unwrap_or(false);
                    if !intentional && ctx.mark_disconnected_once(&conn_id) {
                        let _ =
                            ctx.event_tx
                                .send(crate::types::CoreEvent::ConnectionDisconnected {
                                    connection_id: conn_id.clone(),
                                    reason: format!("keepalive failed: {err}"),
                                });
                    }
                    break;
                }
            }
        }
    });
}

pub async fn open_connection(
    ctx: &Arc<CoreContext>,
    params: ConnectionParams,
) -> Result<ConnectionInfo, String> {
    let id = params.id.unwrap_or_else(uuid_v4);
    if ctx.connections.lock().await.contains_key(&id) {
        return Err(format!("connection id already exists: {id}"));
    }
    let (shared, target) = connect_shared(
        ctx,
        &params.host,
        params.port,
        params.username.as_deref(),
        params.auth.as_ref(),
        params.use_ssh_config,
        params.proxy_jump.as_deref(),
        &id,
    )
    .await?;
    let conn = Arc::new(Connection {
        id: id.clone(),
        shared,
        target: target.clone(),
    });
    ctx.connections
        .lock()
        .await
        .insert(id.clone(), conn.clone());
    if let Ok(mut set) = ctx.disconnected_once.lock() {
        set.remove(&id);
    }
    if let Ok(mut set) = ctx.intentional_disconnects.lock() {
        set.remove(&id);
    }
    spawn_keepalive(ctx, &conn, params.keepalive_secs);
    Ok(ConnectionInfo {
        connection_id: id.clone(),
        id,
        target,
    })
}

pub async fn close_connection(ctx: &Arc<CoreContext>, id: &str) -> Result<(), String> {
    if let Ok(mut set) = ctx.intentional_disconnects.lock() {
        set.insert(id.to_string());
    }
    if let Ok(mut set) = ctx.disconnected_once.lock() {
        set.insert(id.to_string());
    }
    let Some(conn) = ctx.connections.lock().await.remove(id) else {
        return Ok(());
    };
    conn.shared.disconnect_all().await;
    Ok(())
}

pub async fn run_exec(
    conn: &SharedConn,
    command: &str,
    timeout_secs: u64,
) -> Result<ExecResult, String> {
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
                russh::ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                russh::ChannelMsg::ExtendedData { data, ext: 1 } => stderr.extend_from_slice(&data),
                russh::ChannelMsg::ExitStatus { exit_status } => exit_code = Some(exit_status),
                russh::ChannelMsg::Close => break,
                _ => {}
            }
        }
        let _ = ch.close().await;
        Ok(ExecResult {
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            code: exit_code,
        })
    };
    tokio::time::timeout(Duration::from_secs(timeout_secs.clamp(1, 60)), fut)
        .await
        .map_err(|_| "exec timeout".to_string())?
}

pub async fn exec_for_connection(
    ctx: &Arc<CoreContext>,
    connection_id: &str,
    command: &str,
    timeout_secs: u64,
) -> Result<ExecResult, String> {
    let conn = ctx
        .connections
        .lock()
        .await
        .get(connection_id)
        .cloned()
        .ok_or_else(|| format!("unknown connection: {connection_id}"))?;
    run_exec(&conn.shared, command, timeout_secs).await
}

pub async fn exec_for_session(
    ctx: &Arc<CoreContext>,
    id: &str,
    command: &str,
    timeout_secs: u64,
) -> Result<ExecResult, String> {
    let cid = {
        let map = ctx.sessions.lock().await;
        map.get(id).map(|h| h.connection_id.clone())
    }
    .unwrap_or_else(|| id.to_string());
    exec_for_connection(ctx, &cid, command, timeout_secs).await
}

pub async fn resolve_connection_ref(
    ctx: &Arc<CoreContext>,
    connection_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<Option<Arc<Connection>>, String> {
    if let Some(cid) = connection_id.map(str::trim).filter(|s| !s.is_empty()) {
        let conn = ctx
            .connections
            .lock()
            .await
            .get(cid)
            .cloned()
            .ok_or_else(|| format!("unknown connection: {cid}"))?;
        return Ok(Some(conn));
    }
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        let cid = ctx
            .sessions
            .lock()
            .await
            .get(sid)
            .map(|h| h.connection_id.clone());
        if let Some(cid) = cid
            && let Some(conn) = ctx.connections.lock().await.get(&cid).cloned()
        {
            return Ok(Some(conn));
        }
    }
    Ok(None)
}

pub async fn open_pty(
    ctx: &Arc<CoreContext>,
    session_id: &str,
    params: PtyOpenParams,
) -> Result<PtyInfo, String> {
    if session_id.is_empty() {
        return Err("session id must not be empty".into());
    }
    if ctx.sessions.lock().await.contains_key(session_id) {
        return Err(format!("session id already exists: {session_id}"));
    }
    let (conn, implicit) = match params.connection_id.as_deref().filter(|s| !s.is_empty()) {
        Some(cid) => {
            let conn = ctx
                .connections
                .lock()
                .await
                .get(cid)
                .cloned()
                .ok_or_else(|| format!("unknown connection: {cid}"))?;
            (conn, false)
        }
        None => {
            if params.host.trim().is_empty() {
                return Err("pty open 需要 connectionId 或 host".into());
            }
            let cid = format!("implicit-{session_id}");
            let (shared, target) = connect_shared(
                ctx,
                &params.host,
                params.port,
                params.username.as_deref(),
                params.auth.as_ref(),
                params.use_ssh_config,
                params.proxy_jump.as_deref(),
                &cid,
            )
            .await?;
            let conn = Arc::new(Connection {
                id: cid,
                shared,
                target,
            });
            ctx.connections
                .lock()
                .await
                .insert(conn.id.clone(), conn.clone());
            spawn_keepalive(ctx, &conn, params.keepalive_secs);
            (conn, true)
        }
    };
    let conn_id = conn.id.clone();
    let target = conn.target.clone();
    task::spawn_pty(
        ctx,
        session_id,
        params,
        conn,
        implicit,
        conn_id.clone(),
        target,
    )
    .await
}

pub async fn write_pty(
    ctx: &Arc<CoreContext>,
    session_id: &str,
    data: Vec<u8>,
) -> Result<(), String> {
    let tx = ctx
        .sessions
        .lock()
        .await
        .get(session_id)
        .map(|h| h.cmd_tx.clone())
        .ok_or_else(|| format!("unknown session: {session_id}"))?;
    let _ = tx.send(SessionCmd::Data(data));
    Ok(())
}

pub async fn resize_pty(
    ctx: &Arc<CoreContext>,
    session_id: &str,
    cols: u32,
    rows: u32,
) -> Result<(), String> {
    let tx = ctx
        .sessions
        .lock()
        .await
        .get(session_id)
        .map(|h| h.cmd_tx.clone())
        .ok_or_else(|| format!("unknown session: {session_id}"))?;
    let _ = tx.send(SessionCmd::Resize { cols, rows });
    Ok(())
}

pub async fn close_pty(ctx: &Arc<CoreContext>, session_id: &str) -> Result<(), String> {
    let tx = ctx
        .sessions
        .lock()
        .await
        .get(session_id)
        .map(|h| h.cmd_tx.clone())
        .ok_or_else(|| format!("unknown session: {session_id}"))?;
    let _ = tx.send(SessionCmd::Close);
    Ok(())
}

pub fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("getrandom failed");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}
