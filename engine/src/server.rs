use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

use crate::handler::{HostKeyDecision, HostKeyWaiters, KbdWaiters, PassWaiters};
use crate::protocol::{self, Request as RpcRequest};
use crate::session::{self, ConnectionOpenParams, Connections, OpenParams, SessionCmd, SessionHandle, Sessions};
use crate::sftp::{self, SftpConnectParams, Sftps, TransferParams};
use crate::stats::{self, StatMonitors};
use crate::tunnels::{self, TunnelStartParams, Tunnels};

struct ConnectionState {
    connections: Connections,
    sessions: Sessions,
    sftps: Sftps,
    tunnels: Tunnels,
    stats_monitors: StatMonitors,
    hostkey_waiters: HostKeyWaiters,
    kbd_waiters: KbdWaiters,
    pass_waiters: PassWaiters,
    next_channel: AtomicU32,
    out_tx: mpsc::UnboundedSender<Message>,
}

impl ConnectionState {
    fn send(&self, text: String) {
        let _ = self.out_tx.send(Message::Text(text.into()));
    }
}

/// 只接受带正确令牌的握手；浏览器 WebSocket 无法自定义请求头，故走 query 参数
fn query_token(request: &Request) -> Option<&str> {
    let query = request.uri().path_and_query()?.query()?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        if key == "token" {
            return Some(value);
        }
    }
    None
}

fn token_matches(provided: &str, expected: &str) -> bool {
    let (a, b) = (provided.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    // 避免逐字节短路，降低本机时序探测面
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn reject() -> ErrorResponse {
    tokio_tungstenite::tungstenite::http::Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .body(Some("invalid engine token".to_owned()))
        .unwrap_or_else(|_| tokio_tungstenite::tungstenite::http::Response::new(Some("unauthorized".to_owned())))
}

pub async fn handle_connection(stream: TcpStream, token: Arc<String>) -> anyhow::Result<()> {
    let expected = token.clone();
    let callback = move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        match query_token(request) {
            Some(provided) if token_matches(provided, &expected) => Ok(response),
            _ => Err(reject()),
        }
    };

    let ws = tokio_tungstenite::accept_hdr_async(stream, callback)
        .await
        .context("websocket handshake")?;
    let (mut sink, mut incoming) = ws.split();

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if sink.send(msg).await.is_err() {
                break;
            }
        }
    });

    let state = Arc::new(ConnectionState {
        connections: Arc::new(Mutex::new(HashMap::new())),
        sessions: Arc::new(Mutex::new(HashMap::new())),
        sftps: Arc::new(Mutex::new(HashMap::new())),
        tunnels: Arc::new(Mutex::new(HashMap::new())),
        stats_monitors: Arc::new(Mutex::new(HashMap::new())),
        hostkey_waiters: Arc::new(Mutex::new(HashMap::new())),
        kbd_waiters: Arc::new(Mutex::new(HashMap::new())),
        pass_waiters: Arc::new(Mutex::new(HashMap::new())),
        next_channel: AtomicU32::new(1),
        out_tx: out_tx.clone(),
    });

    while let Some(msg) = incoming.next().await {
        let msg = msg.context("websocket recv")?;
        match msg {
            Message::Text(text) => dispatch(&state, text.as_str()).await,
            Message::Binary(bytes) => {
                // 前端 PTY 输入帧：[0x01][channel BE][数据]
                if bytes.len() < 5 {
                    tracing::warn!("binary frame shorter than 5-byte header, dropped");
                    continue;
                }
                if bytes[0] != session::FRAME_STDIN {
                    continue;
                }
                let header: [u8; 4] = match bytes[1..5].try_into() {
                    Ok(header) => header,
                    Err(_) => continue,
                };
                let payload = &bytes[5..];
                if payload.is_empty() {
                    continue;
                }
                let channel = u32::from_be_bytes(header);
                let data = payload.to_vec();
                let sessions = state.sessions.lock().await;
                if let Some(handle) = sessions.values().find(|h| h.channel == channel) {
                    let _ = handle.cmd_tx.send(SessionCmd::Data(data));
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    let handles: Vec<SessionHandle> = state.sessions.lock().await.drain().map(|(_, h)| h).collect();
    for handle in handles {
        let _ = handle.cmd_tx.send(SessionCmd::Close);
    }
    tunnels::close_all(&state.tunnels).await;
    sftp::close_all(&state.sftps).await;
    stats::stop_all(&state.stats_monitors).await;
    // B1：WS 关闭时回收该连接下所有逻辑 Connection 表项（外部引用释放后底层 SSH 断开）
    state.connections.lock().await.clear();
    drop(out_tx);
    writer.abort();
    Ok(())
}

async fn dispatch(state: &Arc<ConnectionState>, text: &str) {
    let req: RpcRequest = match serde_json::from_str(text) {
        Ok(req) => req,
        Err(err) => {
            state.send(protocol::error_response(
                None,
                protocol::PARSE_ERROR,
                &format!("invalid json: {err}"),
            ));
            return;
        }
    };

    match req.method.as_str() {
        "engine.ping" => state.send(protocol::ok_response(
            req.id,
            json!({
                "protocol": protocol::PROTOCOL_VERSION,
                "version": env!("CARGO_PKG_VERSION"),
            }),
        )),

        "connection.open" => {
            let params: ConnectionOpenParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(err) => {
                    state.send(protocol::error_response(
                        req.id,
                        protocol::INVALID_PARAMS,
                        &format!("invalid connection.open params: {err}"),
                    ));
                    return;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                match session::open_connection(
                    params,
                    st.out_tx.clone(),
                    st.connections.clone(),
                    st.sessions.clone(),
                    st.hostkey_waiters.clone(),
                    st.kbd_waiters.clone(),
                    st.pass_waiters.clone(),
                ).await {
                    Ok(result) => st.send(protocol::ok_response(req.id, result)),
                    Err(message) => st.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &message)),
                }
            });
        }

        "connection.close" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match session::close_connection(&state.connections, &p.id).await {
                    Ok(()) => state.send(protocol::ok_response(req.id, json!({}))),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "session.open" => {
            let params: OpenParams = match serde_json::from_value(req.params) {
                Ok(params) => params,
                Err(err) => {
                    state.send(protocol::error_response(
                        req.id,
                        protocol::INVALID_PARAMS,
                        &format!("invalid session.open params: {err}"),
                    ));
                    return;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                match session::open(
                    params,
                    st.out_tx.clone(),
                    st.connections.clone(),
                    st.sessions.clone(),
                    st.hostkey_waiters.clone(),
                    st.kbd_waiters.clone(),
                    st.pass_waiters.clone(),
                    &st.next_channel,
                )
                .await
                {
                    Ok(result) => st.send(protocol::ok_response(req.id, result)),
                    Err(message) => st.send(protocol::error_response(
                        req.id,
                        protocol::SESSION_ERROR,
                        &message,
                    )),
                }
            });
        }

        "session.write" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                data: String,
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let sessions = state.sessions.lock().await;
                    match sessions.get(&p.id) {
                        Some(handle) => {
                            let _ = handle.cmd_tx.send(SessionCmd::Data(p.data.into_bytes()));
                            drop(sessions);
                            state.send(protocol::ok_response(req.id, json!({})));
                        }
                        None => {
                            drop(sessions);
                            state.send(protocol::error_response(
                                req.id,
                                protocol::INVALID_PARAMS,
                                &format!("unknown session: {}", p.id),
                            ));
                        }
                    }
                }
                Err(err) => state.send(protocol::error_response(
                    req.id,
                    protocol::INVALID_PARAMS,
                    &format!("invalid session.write params: {err}"),
                )),
            }
        }

        "session.resize" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                cols: u32,
                rows: u32,
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let sessions = state.sessions.lock().await;
                    match sessions.get(&p.id) {
                        Some(handle) => {
                            let _ = handle
                                .cmd_tx
                                .send(SessionCmd::Resize { cols: p.cols, rows: p.rows });
                            drop(sessions);
                            state.send(protocol::ok_response(req.id, json!({})));
                        }
                        None => {
                            drop(sessions);
                            state.send(protocol::error_response(
                                req.id,
                                protocol::INVALID_PARAMS,
                                &format!("unknown session: {}", p.id),
                            ));
                        }
                    }
                }
                Err(err) => state.send(protocol::error_response(
                    req.id,
                    protocol::INVALID_PARAMS,
                    &format!("invalid session.resize params: {err}"),
                )),
            }
        }

        "session.close" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let sessions = state.sessions.lock().await;
                    match sessions.get(&p.id) {
                        Some(handle) => {
                            let _ = handle.cmd_tx.send(SessionCmd::Close);
                            drop(sessions);
                            state.send(protocol::ok_response(req.id, json!({})));
                        }
                        None => {
                            drop(sessions);
                            state.send(protocol::error_response(
                                req.id,
                                protocol::INVALID_PARAMS,
                                &format!("unknown session: {}", p.id),
                            ));
                        }
                    }
                }
                Err(err) => state.send(protocol::error_response(
                    req.id,
                    protocol::INVALID_PARAMS,
                    &format!("invalid session.close params: {err}"),
                )),
            }
        }

        "hostkey.respond" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                accept: bool,
                #[serde(default = "default_true")]
                remember: bool,
            }
            fn default_true() -> bool {
                true
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let waiter = state.hostkey_waiters.lock().await.remove(&p.id);
                    match waiter {
                        Some(tx) => {
                            let decision = HostKeyDecision {
                                accept: p.accept,
                                remember: p.remember,
                            };
                            if tx.send(decision).is_ok() {
                                state.send(protocol::ok_response(req.id, json!({})));
                            } else {
                                state.send(protocol::error_response(
                                    req.id,
                                    protocol::SESSION_ERROR,
                                    &format!("host key prompt already closed: {}", p.id),
                                ));
                            }
                        }
                        None => state.send(protocol::error_response(
                            req.id,
                            protocol::SESSION_ERROR,
                            &format!("no pending host key request for session: {}", p.id),
                        )),
                    }
                }
                Err(err) => state.send(protocol::error_response(
                    req.id,
                    protocol::INVALID_PARAMS,
                    &format!("invalid hostkey.respond params: {err}"),
                )),
            }
        }

        "auth.kbdinteractive.respond" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                responses: Option<Vec<String>>,
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let waiter = state.kbd_waiters.lock().await.remove(&p.id);
                    match waiter {
                        Some(tx) => {
                            let _ = tx.send(p.responses);
                            state.send(protocol::ok_response(req.id, json!({})));
                        }
                        None => state.send(protocol::error_response(
                            req.id,
                            protocol::SESSION_ERROR,
                            &format!("no pending keyboard-interactive prompt: {}", p.id),
                        )),
                    }
                }
                Err(err) => state.send(protocol::error_response(
                    req.id,
                    protocol::INVALID_PARAMS,
                    &format!("invalid auth.kbdinteractive.respond params: {err}"),
                )),
            }
        }

        "auth.passphrase.respond" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                passphrase: Option<String>,
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let waiter = state.pass_waiters.lock().await.remove(&p.id);
                    match waiter {
                        Some(tx) => {
                            let _ = tx.send(p.passphrase);
                            state.send(protocol::ok_response(req.id, json!({})));
                        }
                        None => state.send(protocol::error_response(
                            req.id,
                            protocol::SESSION_ERROR,
                            &format!("no pending passphrase prompt: {}", p.id),
                        )),
                    }
                }
                Err(err) => state.send(protocol::error_response(
                    req.id,
                    protocol::INVALID_PARAMS,
                    &format!("invalid auth.passphrase.respond params: {err}"),
                )),
            }
        }

        "session.exec" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P {
                id: String,
                command: String,
                #[serde(default = "default_exec_timeout")]
                timeout_secs: u64,
            }
            fn default_exec_timeout() -> u64 {
                15
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let st = state.clone();
                    tokio::spawn(async move {
                        match session::exec_for_session(&st.sessions, &st.connections, &p.id, &p.command, p.timeout_secs).await {
                            Ok(result) => st.send(protocol::ok_response(req.id, result)),
                            Err(message) => st.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &message)),
                        }
                    });
                }
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid session.exec params: {err}"))),
            }
        }

        "sftp.connect" => {
            let params: SftpConnectParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(err) => {
                    state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid sftp.connect params: {err}")));
                    return;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                match sftp::connect(
                    params,
                    st.out_tx.clone(),
                    &st.connections,
                    &st.sessions,
                    st.sftps.clone(),
                    st.hostkey_waiters.clone(),
                    st.kbd_waiters.clone(),
                    st.pass_waiters.clone(),
                ).await {
                    Ok(result) => st.send(protocol::ok_response(req.id, result)),
                    Err(message) => st.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &message)),
                }
            });
        }

        "sftp.disconnect" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::disconnect(&state.sftps, &p.id).await {
                    Ok(()) => state.send(protocol::ok_response(req.id, json!({}))),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "sftp.list" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String, path: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::list(&state.sftps, &p.id, &p.path).await {
                    Ok(result) => state.send(protocol::ok_response(req.id, result)),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "sftp.mkdir" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String, path: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::mkdir(&state.sftps, &p.id, &p.path).await {
                    Ok(result) => state.send(protocol::ok_response(req.id, result)),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "sftp.rename" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String, old_path: String, new_path: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::rename(&state.sftps, &p.id, &p.old_path, &p.new_path).await {
                    Ok(result) => state.send(protocol::ok_response(req.id, result)),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "sftp.remove" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String, path: String, #[serde(default)] is_dir: bool }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::remove(&state.sftps, &p.id, &p.path, p.is_dir).await {
                    Ok(result) => state.send(protocol::ok_response(req.id, result)),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "sftp.chmod" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String, path: String, mode: u32 }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::chmod(&state.sftps, &p.id, &p.path, p.mode).await {
                    Ok(result) => state.send(protocol::ok_response(req.id, result)),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "sftp.upload" | "sftp.download" => {
            let is_upload = req.method == "sftp.upload";
            let params: TransferParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(err) => {
                    state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid transfer params: {err}")));
                    return;
                }
            };
            let result = if is_upload {
                sftp::upload(params, state.sftps.clone(), state.out_tx.clone()).await
            } else {
                sftp::download(params, state.sftps.clone(), state.out_tx.clone()).await
            };
            match result {
                Ok(r) => state.send(protocol::ok_response(req.id, r)),
                Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
            }
        }

        "sftp.transfer" => {
            let params: sftp::SftpTransferParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(err) => {
                    state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid sftp.transfer params: {err}")));
                    return;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                match sftp::transfer(params, st.sftps.clone(), &st.connections, st.out_tx.clone()).await {
                    Ok(r) => st.send(protocol::ok_response(req.id, r)),
                    Err(e) => st.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                }
            });
        }

        "sftp.cancel" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P { id: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match sftp::cancel_transfer(&state.sftps, &p.id).await {
                    Ok(()) => state.send(protocol::ok_response(req.id, json!({}))),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "tunnel.start" => {
            let params: TunnelStartParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(err) => {
                    state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid tunnel.start params: {err}")));
                    return;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                match tunnels::start(
                    params,
                    st.out_tx.clone(),
                    st.connections.clone(),
                    st.sessions.clone(),
                    st.tunnels.clone(),
                    st.hostkey_waiters.clone(),
                    st.kbd_waiters.clone(),
                    st.pass_waiters.clone(),
                ).await {
                    Ok(result) => st.send(protocol::ok_response(req.id, result)),
                    Err(message) => st.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &message)),
                }
            });
        }

        "tunnel.stop" => {
            #[derive(Deserialize)]
            struct P { id: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => match tunnels::stop(&state.tunnels, &p.id).await {
                    Ok(()) => state.send(protocol::ok_response(req.id, json!({}))),
                    Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                },
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "tunnel.list" => {
            let list: Vec<crate::tunnels::TunnelInfo> = state
                .tunnels
                .lock()
                .await
                .values()
                .map(|h| h.info.clone())
                .collect();
            state.send(protocol::ok_response(req.id, json!({ "tunnels": list })));
        }

        "stats.start" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct P {
                id: String,
                #[serde(default = "default_stats_interval")]
                interval_secs: u64,
            }
            fn default_stats_interval() -> u64 { 5 }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    match stats::start_monitor(&p.id, p.interval_secs, &state.connections, &state.sessions, state.stats_monitors.clone(), state.out_tx.clone()).await {
                        Ok(()) => state.send(protocol::ok_response(req.id, json!({}))),
                        Err(e) => state.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                    }
                }
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid stats.start params: {err}"))),
            }
        }

        "stats.now" => {
            #[derive(Deserialize)]
            struct P { id: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let st = state.clone();
                    tokio::spawn(async move {
                        match stats::sample_once(&st.connections, &st.sessions, &p.id).await {
                            Ok(result) => st.send(protocol::ok_response(req.id, result)),
                            Err(e) => st.send(protocol::error_response(req.id, protocol::SESSION_ERROR, &e)),
                        }
                    });
                }
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        "stats.stop" => {
            #[derive(Deserialize)]
            struct P { id: String }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let _ = stats::stop_monitor(&state.stats_monitors, &p.id).await;
                    state.send(protocol::ok_response(req.id, json!({})));
                }
                Err(err) => state.send(protocol::error_response(req.id, protocol::INVALID_PARAMS, &format!("invalid params: {err}"))),
            }
        }

        other => state.send(protocol::error_response(
            req.id,
            protocol::METHOD_NOT_FOUND,
            &format!("unknown method: {other}"),
        )),
    }
}
