use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use rus_term_core::session::{FRAME_STDERR, FRAME_STDIN, FRAME_STDOUT};
use rus_term_core::{CoreCommand, CoreEvent, CoreHandle};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};
use tokio_tungstenite::tungstenite::http::StatusCode;

use crate::jsonrpc;
use crate::rpc_dispatch;

pub async fn handle_connection(
    stream: TcpStream,
    expected_token: Arc<String>,
) -> anyhow::Result<()> {
    let peer: SocketAddr = stream.peer_addr()?;
    let callback = TokenCheck {
        expected: expected_token.as_str(),
    };
    let ws = tokio_tungstenite::accept_hdr_async(stream, callback)
        .await
        .map_err(|e| anyhow::anyhow!("websocket handshake failed: {e}"))?;
    let _ = peer;
    run_ws_session(ws).await
}

struct TokenCheck<'a> {
    expected: &'a str,
}

impl Callback for TokenCheck<'_> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        let query = request.uri().query().unwrap_or("");
        let ok = query
            .split('&')
            .any(|pair| pair == format!("token={}", self.expected));
        if ok {
            Ok(response)
        } else {
            let mut resp = ErrorResponse::new(Some("Unauthorized".into()));
            *resp.status_mut() = StatusCode::UNAUTHORIZED;
            Err(resp)
        }
    }
}

pub async fn run_ws_session<S>(ws: WebSocketStream<S>) -> anyhow::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut incoming) = ws.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if sink.send(msg).await.is_err() {
                break;
            }
        }
    });

    // 每个 WS 连接独立持有一份 CoreHandle（共享后台 runtime 线程由 engine 进程托管也可，这里独立隔离更安全）
    let (core, mut core_events) = CoreHandle::spawn()?;
    let sessions_by_channel: Arc<Mutex<HashMap<u32, String>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let sessions_by_id: Arc<std::sync::Mutex<HashMap<String, u32>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));

    let pump_tx = out_tx.clone();
    let by_channel = sessions_by_channel.clone();
    let pump = tokio::spawn(async move {
        while let Some(ev) = core_events.recv().await {
            if !forward_event(&pump_tx, &by_channel, ev).await {
                break;
            }
        }
    });

    while let Some(msg) = incoming.next().await {
        let msg = msg.context("websocket recv")?;
        match msg {
            Message::Text(text) => {
                rpc_dispatch::dispatch(&core, &out_tx, &sessions_by_id, text.as_str()).await;
            }
            Message::Binary(bytes) => {
                if bytes.len() < 5 || bytes[0] != FRAME_STDIN {
                    continue;
                }
                let channel = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
                if bytes.len() == 5 {
                    continue;
                }
                if let Some(sid) = sessions_by_channel.lock().await.get(&channel).cloned() {
                    let _ = core.try_send(CoreCommand::PtyWrite {
                        session_id: sid,
                        data: bytes[5..].to_vec(),
                    });
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    let ids: Vec<String> = sessions_by_id.lock().unwrap().keys().cloned().collect();
    for id in ids {
        let _ = core.pty_close(&id);
    }
    let _ = core.try_send(CoreCommand::Shutdown);
    drop(core);
    pump.abort();
    drop(out_tx);
    writer.abort();
    Ok(())
}

async fn forward_event(
    tx: &mpsc::UnboundedSender<Message>,
    by_channel: &Arc<Mutex<HashMap<u32, String>>>,
    ev: CoreEvent,
) -> bool {
    match ev {
        CoreEvent::PtyOutput { session_id: _, channel, data, stderr } => {
            if data.is_empty() {
                return true;
            }
            let kind = if stderr { FRAME_STDERR } else { FRAME_STDOUT };
            let mut frame = Vec::with_capacity(5 + data.len());
            frame.push(kind);
            frame.extend_from_slice(&channel.to_be_bytes());
            frame.extend_from_slice(&data);
            tx.send(Message::Binary(frame.into())).is_ok()
        }
        CoreEvent::PtyOpened { info } => {
            by_channel.lock().await.insert(info.channel, info.id.clone());
            true
        }
        CoreEvent::ConnectionLatency { connection_id, rtt_ms } => tx
            .send(Message::Text(jsonrpc::event("connection.latency", serde_json::json!({"id": connection_id, "rttMs": rtt_ms})).into()))
            .is_ok(),
        CoreEvent::PtyLatency { session_id, rtt_ms } => tx
            .send(Message::Text(jsonrpc::event("session.latency", serde_json::json!({"id": session_id, "rttMs": rtt_ms})).into()))
            .is_ok(),
        CoreEvent::ConnectionDisconnected { connection_id, reason } => tx
            .send(Message::Text(jsonrpc::event("connection.disconnected", serde_json::json!({"id": connection_id, "reason": reason})).into()))
            .is_ok(),
        CoreEvent::PtyError { session_id, message } => tx
            .send(Message::Text(jsonrpc::event("session.error", serde_json::json!({"id": session_id, "message": message})).into()))
            .is_ok(),
        CoreEvent::SessionDisconnected { session_id, reason } => tx
            .send(Message::Text(jsonrpc::event("session.disconnected", serde_json::json!({"id": session_id, "reason": reason})).into()))
            .is_ok(),
        CoreEvent::PtyExit { session_id, code } => tx
            .send(Message::Text(jsonrpc::event("session.exit", serde_json::json!({"id": session_id, "code": code})).into()))
            .is_ok(),
        CoreEvent::HostKeyPrompt { id, session_id, host, port, fingerprint, algorithm, known, changed } => tx
            .send(Message::Text(jsonrpc::event("hostkey.verify", serde_json::json!({
                "id": id, "sessionId": session_id, "host": host, "port": port,
                "fingerprint": fingerprint, "algorithm": algorithm, "known": known, "changed": changed,
            })).into()))
            .is_ok(),
        CoreEvent::KbdPrompt { id, session_id, name, instructions, prompts } => {
            let items: Vec<_> = prompts.iter().map(|(p, echo)| serde_json::json!({"prompt": p, "echo": echo})).collect();
            tx.send(Message::Text(jsonrpc::event("auth.kbdinteractive", serde_json::json!({
                "id": id, "sessionId": session_id, "name": name, "instructions": instructions, "prompts": items,
            })).into())).is_ok()
        }
        CoreEvent::PassphrasePrompt { id, session_id, prompt } => tx
            .send(Message::Text(jsonrpc::event("auth.passphrase", serde_json::json!({
                "id": id, "sessionId": session_id, "prompt": prompt,
            })).into()))
            .is_ok(),
        CoreEvent::SftpProgress { id, direction, transferred, total } => tx
            .send(Message::Text(jsonrpc::event("sftp.progress", serde_json::json!({
                "id": id, "direction": direction, "transferred": transferred, "total": total,
            })).into()))
            .is_ok(),
        CoreEvent::SftpDone { id, ok, bytes, local_path, remote_path, sha256, direction, error } => tx
            .send(Message::Text(jsonrpc::event("sftp.done", serde_json::json!({
                "id": id, "ok": ok, "bytes": bytes, "localPath": local_path, "remotePath": remote_path,
                "sha256": sha256, "direction": direction, "error": error,
            })).into()))
            .is_ok(),
        CoreEvent::TunnelOpened(info) => {
            let v = serde_json::to_value(info).unwrap_or_default();
            tx.send(Message::Text(jsonrpc::event("tunnel.opened", v).into())).is_ok()
        }
        CoreEvent::TunnelState { id, state, error } => tx
            .send(Message::Text(jsonrpc::event("tunnel.state", serde_json::json!({"id": id, "state": state, "error": error})).into()))
            .is_ok(),
        CoreEvent::ServerStats(snap) => {
            let v = serde_json::to_value(snap).unwrap_or_default();
            tx.send(Message::Text(jsonrpc::event("server.stats", v).into())).is_ok()
        }
        _ => true,
    }
}
