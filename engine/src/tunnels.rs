use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use russh::Channel;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::auth::AuthParams;
use crate::handler::{HostKeyWaiters, KbdWaiters, PassWaiters};
use crate::protocol;
use crate::session::{Connection, Connections, Sessions, connect_shared, resolve_connection_ref};

pub type Tunnels = Arc<Mutex<HashMap<String, TunnelHandle>>>;

/// 键格式：`tcp:<port>` 或 `unix:<socket_path>`
pub type ForwardTable = Arc<StdMutex<HashMap<String, RemoteTarget>>>;

#[derive(Clone, Debug)]
pub enum RemoteTarget {
    Tcp { host: String, port: u16 },
    Unix { socket_path: String },
}

pub struct TunnelHandle {
    pub info: TunnelInfo,
    pub stop_tx: watch::Sender<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelInfo {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    pub listen_host: String,
    pub listen_port: u16,
    #[serde(default)]
    pub target_host: String,
    #[serde(default)]
    pub target_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_socket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_socket: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn default_use_ssh_config() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStartParams {
    pub id: String,
    /// local | remote | dynamic | uds-local | uds-remote
    pub kind: String,
    /// 复用已建立的 Connection
    #[serde(default)]
    pub connection_id: Option<String>,
    /// 兼容：若复用已打开的终端会话则传 sessionId；否则直接给 host 等参数新建专用连接
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub auth: Option<AuthParams>,
    #[serde(default = "default_use_ssh_config")]
    pub use_ssh_config: bool,
    #[serde(default)]
    pub proxy_jump: Option<String>,
    /// 本地监听地址（local/dynamic/uds-local 的本端监听或 remote 的远端监听地址）
    #[serde(default)]
    pub listen_host: Option<String>,
    #[serde(default)]
    pub listen_port: Option<u16>,
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub target_port: Option<u16>,
    #[serde(default)]
    pub remote_socket: Option<String>,
    #[serde(default)]
    pub local_socket: Option<String>,
}

/// 解析隧道依赖的 Connection：优先 connectionId，其次兼容 sessionId，否则独立建连（仅本隧道持有）
async fn resolve_conn(
    params: &TunnelStartParams,
    connections: &Connections,
    sessions: &Sessions,
    out_tx: &mpsc::UnboundedSender<Message>,
    hostkey_waiters: &HostKeyWaiters,
    kbd_waiters: &KbdWaiters,
    pass_waiters: &PassWaiters,
) -> Result<Arc<Connection>, String> {
    if let Some(conn) = resolve_connection_ref(
        connections,
        sessions,
        params.connection_id.as_deref(),
        params.session_id.as_deref(),
    )
    .await?
    {
        return Ok(conn);
    }

    let host = params
        .host
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "隧道需要 connectionId / sessionId 或 host".to_string())?;
    let tunnel_cid = format!("tunnel:{}", params.id);
    let (shared, target) = connect_shared(
        host,
        params.port,
        params.username.as_deref(),
        params.auth.as_ref(),
        params.use_ssh_config,
        params.proxy_jump.as_deref(),
        &tunnel_cid,
        out_tx,
        hostkey_waiters,
        kbd_waiters,
        pass_waiters,
    )
    .await?;
    Ok(Arc::new(Connection {
        id: tunnel_cid,
        shared,
        target,
    }))
}

pub async fn start(
    params: TunnelStartParams,
    out_tx: mpsc::UnboundedSender<Message>,
    connections: Connections,
    sessions: Sessions,
    tunnels: Tunnels,
    hostkey_waiters: HostKeyWaiters,
    kbd_waiters: KbdWaiters,
    pass_waiters: PassWaiters,
) -> Result<Value, String> {
    if params.id.trim().is_empty() {
        return Err("tunnel id must not be empty".into());
    }
    if tunnels.lock().await.contains_key(&params.id) {
        return Err(format!("tunnel id already exists: {}", params.id));
    }

    let kind = params.kind.as_str();
    if !matches!(kind, "local" | "remote" | "dynamic" | "uds-local" | "uds-remote") {
        return Err(format!("unknown tunnel kind: {}", params.kind));
    }

    let conn = resolve_conn(
        &params,
        &connections,
        &sessions,
        &out_tx,
        &hostkey_waiters,
        &kbd_waiters,
        &pass_waiters,
    )
    .await?;

    let listen_host = params.listen_host.clone().unwrap_or_else(|| "127.0.0.1".into());
    let listen_port = params.listen_port.unwrap_or(0);
    let target_host = params.target_host.clone().unwrap_or_else(|| "127.0.0.1".into());
    let target_port = params.target_port.unwrap_or(0);

    let mut info = TunnelInfo {
        id: params.id.clone(),
        kind: params.kind.clone(),
        session_id: params.session_id.clone(),
        connection_id: Some(conn.id.clone()),
        listen_host: listen_host.clone(),
        listen_port,
        target_host: target_host.clone(),
        target_port,
        remote_socket: params.remote_socket.clone(),
        local_socket: params.local_socket.clone(),
        state: "active".into(),
        error: None,
    };

    let (stop_tx, stop_rx) = watch::channel(false);
    let tunnels_map = tunnels.clone();
    let id = params.id.clone();
    let close_tx_uds = out_tx.clone();
    let close_tx_remote = out_tx.clone();
    let out_tx_opened = out_tx.clone();

    match kind {
        "local" => {
            let listener = tokio::net::TcpListener::bind((listen_host.as_str(), listen_port))
                .await
                .map_err(|e| format!("本地监听 {listen_host}:{listen_port} 失败: {e}"))?;
            info.listen_port = listener.local_addr().map(|a| a.port()).unwrap_or(listen_port);
            tokio::spawn({
                let conn = conn.clone();
                let close_tx = out_tx.clone();
                async move {
                    let mut stop_rx = stop_rx;
                    loop {
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            accepted = listener.accept() => {
                                let Ok((stream, peer)) = accepted else { break };
                                let conn = conn.clone();
                                let th = target_host.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = bridge_direct_tcpip(conn, stream, &th, target_port, peer.ip().to_string(), peer.port() as u32).await {
                                        tracing::debug!(error = %err, "local forward bridge closed");
                                    }
                                });
                            }
                        }
                    }
                    drop(conn);
                    close_tunnel_cleanup(&id, &tunnels_map, &close_tx, None).await;
                }
            });
        }
        "dynamic" => {
            let listener = tokio::net::TcpListener::bind((listen_host.as_str(), listen_port))
                .await
                .map_err(|e| format!("SOCKS5 监听 {listen_host}:{listen_port} 失败: {e}"))?;
            info.listen_port = listener.local_addr().map(|a| a.port()).unwrap_or(listen_port);
            tokio::spawn({
                let conn = conn.clone();
                let close_tx = out_tx.clone();
                async move {
                    let mut stop_rx = stop_rx;
                    loop {
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            accepted = listener.accept() => {
                                let Ok((stream, _)) = accepted else { break };
                                let conn = conn.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = serve_socks5(conn, stream).await {
                                        tracing::debug!(error = %err, "socks5 client closed");
                                    }
                                });
                            }
                        }
                    }
                    drop(conn);
                    close_tunnel_cleanup(&id, &tunnels_map, &close_tx, None).await;
                }
            });
        }
        "uds-local" => {
            #[cfg(unix)]
            {
                let socket_path = params
                    .local_socket
                    .clone()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "uds-local 需要 localSocket".to_string())?;
                let _ = std::fs::remove_file(&socket_path);
                let listener = tokio::net::UnixListener::bind(&socket_path)
                    .map_err(|e| format!("本地 Unix socket 监听失败 {socket_path}: {e}"))?;
                info.local_socket = Some(socket_path.clone());
                let remote_socket = params.remote_socket.clone();
                tokio::spawn({
                    let conn = conn.clone();
                    let close_tx = out_tx.clone();
                    async move {
                        let mut stop_rx = stop_rx;
                        loop {
                            tokio::select! {
                                _ = stop_rx.changed() => break,
                                accepted = listener.accept() => {
                                    let Ok((stream, _)) = accepted else { break };
                                    let conn = conn.clone();
                                    let th = target_host.clone();
                                    let rs = remote_socket.clone();
                                    tokio::spawn(async move {
                                        let res = match rs {
                                            Some(sock) => bridge_direct_uds(conn, stream, &sock).await,
                                            None => bridge_direct_tcpip(conn, stream, &th, target_port, "127.0.0.1".into(), 0).await,
                                        };
                                        if let Err(err) = res {
                                            tracing::debug!(error = %err, "uds-local bridge closed");
                                        }
                                    });
                                }
                            }
                        }
                        let _ = std::fs::remove_file(&socket_path);
                        drop(conn);
                        close_tunnel_cleanup(&id, &tunnels_map, &close_tx, None).await;
                    }
                });
            }
            #[cfg(not(unix))]
            {
                let _ = stop_rx;
                return Err("当前平台不支持监听本地 Unix socket（可改用 remote/uds-remote 或 TCP 转发）".into());
            }
        }
        "remote" => {
            let bound = conn
                .shared
                .handle
                .tcpip_forward(listen_host.as_str(), listen_port as u32)
                .await
                .map_err(|e| format!("远端 tcpip_forward {listen_host}:{listen_port} 失败（服务器可能禁用 AllowTcpForwarding）: {e}"))?;
            let bound_port = if bound == 0 { listen_port } else { bound as u16 };
            info.listen_port = bound_port;
            let key = format!("tcp:{bound_port}");
            conn.shared.remote_forwards
                .lock()
                .expect("remote_forwards mutex")
                .insert(key.clone(), RemoteTarget::Tcp { host: target_host.clone(), port: target_port });
            let forward_table = conn.shared.remote_forwards.clone();
            let listen_addr = listen_host.clone();
            tokio::spawn(async move {
                let mut stop_rx = stop_rx;
                let _ = stop_rx.changed().await;
                let _ = conn.shared.handle.cancel_tcpip_forward(listen_addr.as_str(), bound_port as u32).await;
                forward_table.lock().expect("remote_forwards mutex").remove(&key);
                drop(conn);
                close_tunnel_cleanup(&id, &tunnels_map, &close_tx_remote, None).await;
            });
        }
        "uds-remote" => {
            let remote_socket = params
                .remote_socket
                .clone()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "uds-remote 需要 remoteSocket".to_string())?;
            conn.shared
                .handle
                .streamlocal_forward(remote_socket.as_str())
                .await
                .map_err(|e| format!("远端 streamlocal_forward {remote_socket} 失败: {e}"))?;
            let key = format!("unix:{remote_socket}");
            let target = match params.local_socket.clone().filter(|s| !s.is_empty()) {
                Some(sock) => RemoteTarget::Unix { socket_path: sock },
                None => {
                    if target_port == 0 {
                        let _ = conn.shared.handle.cancel_streamlocal_forward(remote_socket.as_str()).await;
                        return Err("uds-remote 需要 targetPort（或 localSocket）作为本地目标".into());
                    }
                    RemoteTarget::Tcp { host: target_host.clone(), port: target_port }
                }
            };
            conn.shared.remote_forwards
                .lock()
                .expect("remote_forwards mutex")
                .insert(key.clone(), target);
            let forward_table = conn.shared.remote_forwards.clone();
            tokio::spawn(async move {
                let mut stop_rx = stop_rx;
                let _ = stop_rx.changed().await;
                let _ = conn.shared.handle.cancel_streamlocal_forward(remote_socket.as_str()).await;
                forward_table.lock().expect("remote_forwards mutex").remove(&key);
                drop(conn);
                close_tunnel_cleanup(&id, &tunnels_map, &close_tx_uds, None).await;
            });
        }
        _ => unreachable!(),
    }

    tunnels.lock().await.insert(
        params.id.clone(),
        TunnelHandle {
            info: info.clone(),
            stop_tx,
        },
    );
    let _ = out_tx_opened.send(Message::Text(
        protocol::event("tunnel.opened", serde_json::to_value(&info).unwrap_or(json!({}))).into(),
    ));
    Ok(serde_json::to_value(&info).unwrap_or(json!({})))
}

async fn close_tunnel_cleanup(
    id: &str,
    tunnels: &Tunnels,
    out_tx: &mpsc::UnboundedSender<Message>,
    error: Option<String>,
) {
    tunnels.lock().await.remove(id);
    let state = if error.is_some() { "error" } else { "closed" };
    let _ = out_tx.send(Message::Text(
        protocol::event("tunnel.state", json!({ "id": id, "state": state, "error": error })).into(),
    ));
}

pub async fn stop(tunnels: &Tunnels, id: &str) -> Result<(), String> {
    let handle = tunnels.lock().await.get(id).map(|h| h.stop_tx.clone());
    match handle {
        Some(tx) => {
            let _ = tx.send(true);
            Ok(())
        }
        None => Err(format!("unknown tunnel: {id}")),
    }
}

pub async fn close_all(tunnels: &Tunnels) {
    let all: Vec<watch::Sender<bool>> = tunnels.lock().await.values().map(|h| h.stop_tx.clone()).collect();
    for tx in all {
        let _ = tx.send(true);
    }
}

async fn bridge_direct_tcpip<S>(
    conn: Arc<Connection>,
    mut local: S,
    target_host: &str,
    target_port: u16,
    origin_ip: String,
    origin_port: u32,
) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
            let channel = conn
        .shared
        .handle
        .channel_open_direct_tcpip(target_host, target_port as u32, origin_ip, origin_port)
        .await
        .map_err(|e| format!("direct-tcpip {target_host}:{target_port} 失败: {e}"))?;
    pipe_channel(channel, &mut local).await
}

#[cfg(unix)]
async fn bridge_direct_uds<S>(
    conn: Arc<Connection>,
    mut local: S,
    socket_path: &str,
) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let channel = conn
        .shared
        .handle
        .channel_open_direct_streamlocal(socket_path)
        .await
        .map_err(|e| format!("direct-streamlocal {socket_path} 失败: {e}"))?;
    pipe_channel(channel, &mut local).await
}

async fn pipe_channel<S>(channel: Channel<russh::client::Msg>, stream: &mut S) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut ch_stream = channel.into_stream();
    tokio::io::copy_bidirectional(stream, &mut ch_stream)
        .await
        .map_err(|e| format!("tunnel io: {e}"))?;
    Ok(())
}

/// 供 SessionHandler 在收到远端 forwarded-tcpip / forwarded-streamlocal 通道时调用
pub fn handle_forwarded_channel(channel: Channel<russh::client::Msg>, target: RemoteTarget) {
    tokio::spawn(async move {
        let result: Result<(), String> = async {
            match target {
                RemoteTarget::Tcp { host, port } => {
                    let mut tcp = TcpStream::connect((host.as_str(), port))
                        .await
                        .map_err(|e| format!("connect local target {host}:{port}: {e}"))?;
                    pipe_channel(channel, &mut tcp).await
                }
                RemoteTarget::Unix { socket_path } => {
                    #[cfg(unix)]
                    {
                        let mut uds = tokio::net::UnixStream::connect(&socket_path)
                            .await
                            .map_err(|e| format!("connect local socket {socket_path}: {e}"))?;
                        pipe_channel(channel, &mut uds).await
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = socket_path;
                        Err("本机不支持 Unix socket 目标".into())
                    }
                }
            }
        }
        .await;
        if let Err(err) = result {
            tracing::debug!(error = %err, "forwarded channel bridge ended");
        }
    });
}

/// 动态 SOCKS5：仅支持 CONNECT（RFC 1928），认证方式 no-auth
async fn serve_socks5(conn: Arc<Connection>, mut client: TcpStream) -> Result<(), String> {
    let mut ver = [0u8; 2];
    client.read_exact(&mut ver).await.map_err(|e| e.to_string())?;
    if ver[0] != 5 {
        return Err("not a SOCKS5 client".into());
    }
    let mut methods = vec![0u8; ver[1] as usize];
    client.read_exact(&mut methods).await.map_err(|e| e.to_string())?;
    client.write_all(&[5, 0]).await.map_err(|e| e.to_string())?;

    let mut head = [0u8; 4];
    client.read_exact(&mut head).await.map_err(|e| e.to_string())?;
    if head[0] != 5 {
        return Err("invalid socks5 request version".into());
    }
    if head[1] != 1 {
        // command not supported
        client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await.ok();
        return Err("only SOCKS5 CONNECT supported".into());
    }
    let host = match head[3] {
        1 => {
            let mut b = [0u8; 4];
            client.read_exact(&mut b).await.map_err(|e| e.to_string())?;
            std::net::Ipv4Addr::from(b).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await.map_err(|e| e.to_string())?;
            let mut b = vec![0u8; len[0] as usize];
            client.read_exact(&mut b).await.map_err(|e| e.to_string())?;
            String::from_utf8(b).map_err(|_| "domain utf8 error")?
        }
        4 => {
            let mut b = [0u8; 16];
            client.read_exact(&mut b).await.map_err(|e| e.to_string())?;
            std::net::Ipv6Addr::from(b).to_string()
        }
        _ => return Err("unsupported atyp".into()),
    };
    let mut port_b = [0u8; 2];
    client.read_exact(&mut port_b).await.map_err(|e| e.to_string())?;
    let port = u16::from_be_bytes(port_b);

    let channel = match conn
        .shared
        .handle
        .channel_open_direct_tcpip(host.as_str(), port as u32, "127.0.0.1", 0)
        .await
    {
        Ok(ch) => ch,
        Err(err) => {
            client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await.ok();
            return Err(format!("SOCKS5 upstream {host}:{port} failed: {err}"));
        }
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.map_err(|e| e.to_string())?;
    pipe_channel(channel, &mut client).await
}

