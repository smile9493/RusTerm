use std::sync::Arc;

use russh::Channel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use super::{RemoteTarget, TunnelStartParams, close_cleanup};
use crate::context::CoreContext;
use crate::session::Connection;

pub async fn spawn_tunnel(
    ctx: &Arc<CoreContext>,
    params: &TunnelStartParams,
    conn: &Arc<Connection>,
    info: &mut super::TunnelInfo,
    mut stop_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let target_host = info.target_host.clone();
    let target_port = info.target_port;
    let id = params.id.clone();
    match params.kind.as_str() {
        "local" | "dynamic" => {
            let dynamic = params.kind == "dynamic";
            let listener =
                tokio::net::TcpListener::bind((info.listen_host.as_str(), info.listen_port))
                    .await
                    .map_err(|e| {
                        format!(
                            "本地监听 {}:{} 失败: {e}",
                            info.listen_host, info.listen_port
                        )
                    })?;
            info.listen_port = listener
                .local_addr()
                .map(|a| a.port())
                .unwrap_or(info.listen_port);
            let ctx2 = Arc::clone(ctx);
            let conn = Arc::clone(conn);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        accepted = listener.accept() => {
                            let Ok((stream, peer)) = accepted else { break };
                            let conn = Arc::clone(&conn);
                            let th = target_host.clone();
                            tokio::spawn(async move {
                                let r = if dynamic {
                                    serve_socks5(conn, stream).await
                                } else {
                                    bridge_direct_tcpip(conn, stream, &th, target_port, peer.ip().to_string(), peer.port() as u32).await
                                };
                                if let Err(err) = r {
                                    tracing::debug!(error = %err, "tunnel bridge closed");
                                }
                            });
                        }
                    }
                }
                close_cleanup(&ctx2, &id, None).await;
            });
        }
        "uds-local" => {
            #[cfg(unix)]
            {
                let socket_path = params
                    .local_socket
                    .clone()
                    .filter(|s| !s.is_empty())
                    .ok_or("uds-local 需要 localSocket")?;
                let _ = std::fs::remove_file(&socket_path);
                let listener = tokio::net::UnixListener::bind(&socket_path)
                    .map_err(|e| format!("本地 Unix socket 监听失败 {socket_path}: {e}"))?;
                info.local_socket = Some(socket_path.clone());
                let rs = params.remote_socket.clone();
                let ctx2 = Arc::clone(ctx);
                let conn = Arc::clone(conn);
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            accepted = listener.accept() => {
                                let Ok((stream, _)) = accepted else { break };
                                let conn = Arc::clone(&conn);
                                let th = target_host.clone();
                                let rs = rs.clone();
                                tokio::spawn(async move {
                                    let r = match rs {
                                        Some(sock) => bridge_direct_uds(conn, stream, &sock).await,
                                        None => bridge_direct_tcpip(conn, stream, &th, target_port, "127.0.0.1".into(), 0).await,
                                    };
                                    if let Err(err) = r {
                                        tracing::debug!(error = %err, "uds-local bridge closed");
                                    }
                                });
                            }
                        }
                    }
                    let _ = std::fs::remove_file(&socket_path);
                    close_cleanup(&ctx2, &id, None).await;
                });
            }
            #[cfg(not(unix))]
            return Err("当前平台不支持监听本地 Unix socket".into());
        }
        "remote" => {
            let bound = conn
                .shared
                .handle
                .tcpip_forward(info.listen_host.as_str(), info.listen_port as u32)
                .await
                .map_err(|e| {
                    format!(
                        "远端 tcpip_forward {}:{} 失败: {e}",
                        info.listen_host, info.listen_port
                    )
                })?;
            let bound_port = if bound == 0 {
                info.listen_port
            } else {
                bound as u16
            };
            info.listen_port = bound_port;
            let key = format!("tcp:{bound_port}");
            conn.shared
                .remote_forwards
                .lock()
                .expect("remote_forwards mutex")
                .insert(
                    key.clone(),
                    RemoteTarget::Tcp {
                        host: target_host,
                        port: target_port,
                    },
                );
            let table = conn.shared.remote_forwards.clone();
            let host = info.listen_host.clone();
            let ctx2 = Arc::clone(ctx);
            let conn = Arc::clone(conn);
            tokio::spawn(async move {
                let _ = stop_rx.changed().await;
                let _ = conn
                    .shared
                    .handle
                    .cancel_tcpip_forward(host.as_str(), bound_port as u32)
                    .await;
                table.lock().expect("remote_forwards mutex").remove(&key);
                close_cleanup(&ctx2, &id, None).await;
            });
        }
        "uds-remote" => {
            let remote_socket = params
                .remote_socket
                .clone()
                .filter(|s| !s.is_empty())
                .ok_or("uds-remote 需要 remoteSocket")?;
            conn.shared
                .handle
                .streamlocal_forward(remote_socket.as_str())
                .await
                .map_err(|e| format!("远端 streamlocal_forward {remote_socket} 失败: {e}"))?;
            let key = format!("unix:{remote_socket}");
            let target = match params.local_socket.clone().filter(|s| !s.is_empty()) {
                Some(sock) => RemoteTarget::Unix { socket_path: sock },
                None if target_port != 0 => RemoteTarget::Tcp {
                    host: target_host,
                    port: target_port,
                },
                None => {
                    let _ = conn
                        .shared
                        .handle
                        .cancel_streamlocal_forward(remote_socket.as_str())
                        .await;
                    return Err("uds-remote 需要 targetPort（或 localSocket）".into());
                }
            };
            conn.shared
                .remote_forwards
                .lock()
                .expect("remote_forwards mutex")
                .insert(key.clone(), target);
            let table = conn.shared.remote_forwards.clone();
            let ctx2 = Arc::clone(ctx);
            let conn = Arc::clone(conn);
            tokio::spawn(async move {
                let _ = stop_rx.changed().await;
                let _ = conn
                    .shared
                    .handle
                    .cancel_streamlocal_forward(remote_socket.as_str())
                    .await;
                table.lock().expect("remote_forwards mutex").remove(&key);
                close_cleanup(&ctx2, &id, None).await;
            });
        }
        _ => return Err("unsupported tunnel kind".into()),
    }
    Ok(())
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

pub fn handle_forwarded_channel(channel: Channel<russh::client::Msg>, target: RemoteTarget) {
    tokio::spawn(async move {
        match target {
            RemoteTarget::Tcp { host, port } => {
                if let Ok(mut tcp) = TcpStream::connect((host.as_str(), port)).await {
                    let _ = pipe_channel(channel, &mut tcp).await;
                }
            }
            RemoteTarget::Unix { socket_path } => {
                #[cfg(unix)]
                if let Ok(mut uds) = tokio::net::UnixStream::connect(&socket_path).await {
                    let _ = pipe_channel(channel, &mut uds).await;
                }
                #[cfg(not(unix))]
                let _ = socket_path;
            }
        }
    });
}

async fn serve_socks5(conn: Arc<Connection>, mut client: TcpStream) -> Result<(), String> {
    let mut ver = [0u8; 2];
    client
        .read_exact(&mut ver)
        .await
        .map_err(|e| e.to_string())?;
    if ver[0] != 5 {
        return Err("not a SOCKS5 client".into());
    }
    let mut methods = vec![0u8; ver[1] as usize];
    client
        .read_exact(&mut methods)
        .await
        .map_err(|e| e.to_string())?;
    client.write_all(&[5, 0]).await.map_err(|e| e.to_string())?;
    let mut head = [0u8; 4];
    client
        .read_exact(&mut head)
        .await
        .map_err(|e| e.to_string())?;
    if head[0] != 5 || head[1] != 1 {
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
            client
                .read_exact(&mut len)
                .await
                .map_err(|e| e.to_string())?;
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
    client
        .read_exact(&mut port_b)
        .await
        .map_err(|e| e.to_string())?;
    let port = u16::from_be_bytes(port_b);
    let channel = conn
        .shared
        .handle
        .channel_open_direct_tcpip(host.as_str(), port as u32, "127.0.0.1", 0)
        .await
        .map_err(|e| format!("socks5 direct-tcpip 失败: {e}"))?;
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.ok();
    pipe_channel(channel, &mut client).await
}
