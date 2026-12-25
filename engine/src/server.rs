use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;

use crate::protocol::{self, Request};
use crate::session::{self, HostKeyWaiters, OpenParams, SessionCmd, Sessions, SessionHandle};

struct ConnectionState {
    sessions: Sessions,
    waiters: HostKeyWaiters,
    next_channel: AtomicU32,
    out_tx: mpsc::UnboundedSender<Message>,
}

impl ConnectionState {
    fn send(&self, text: String) {
        let _ = self.out_tx.send(Message::Text(text.into()));
    }
}

pub async fn handle_connection(stream: TcpStream) -> anyhow::Result<()> {
    let ws = tokio_tungstenite::accept_async(stream)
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
        sessions: Arc::new(Mutex::new(HashMap::new())),
        waiters: Arc::new(Mutex::new(HashMap::new())),
        next_channel: AtomicU32::new(1),
        out_tx: out_tx.clone(),
    });

    while let Some(msg) = incoming.next().await {
        let msg = msg.context("websocket recv")?;
        match msg {
            Message::Text(text) => dispatch(&state, text.as_str()).await,
            // 客户端 → 引擎二进制帧暂未启用（输入走 session.write）
            Message::Binary(_) => {}
            Message::Close(_) => break,
            _ => {}
        }
    }

    let handles: Vec<SessionHandle> = state.sessions.lock().await.drain().map(|(_, h)| h).collect();
    for handle in handles {
        let _ = handle.cmd_tx.send(SessionCmd::Close);
    }
    drop(out_tx);
    writer.abort();
    Ok(())
}

async fn dispatch(state: &Arc<ConnectionState>, text: &str) {
    let req: Request = match serde_json::from_str(text) {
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
                    st.sessions.clone(),
                    st.waiters.clone(),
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
            }
            match serde_json::from_value::<P>(req.params) {
                Ok(p) => {
                    let waiter = state.waiters.lock().await.remove(&p.id);
                    match waiter {
                        Some(tx) => {
                            let _ = tx.send(p.accept);
                            state.send(protocol::ok_response(req.id, json!({})));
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

        other => state.send(protocol::error_response(
            req.id,
            protocol::METHOD_NOT_FOUND,
            &format!("unknown method: {other}"),
        )),
    }
}
