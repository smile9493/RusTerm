use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use crate::protocol::{self, Request};

pub async fn handle_connection(stream: TcpStream) -> anyhow::Result<()> {
    let ws = tokio_tungstenite::accept_async(stream)
        .await
        .context("websocket handshake")?;
    let (mut sink, mut incoming) = ws.split();

    while let Some(msg) = incoming.next().await {
        let msg = msg.context("websocket recv")?;
        match msg {
            Message::Text(text) => {
                let reply = handle_text(text.as_str());
                sink.send(Message::Text(reply.into()))
                    .await
                    .context("websocket send")?;
            }
            // Phase 1：二进制帧承载 PTY 数据
            Message::Binary(_) => {}
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

fn handle_text(text: &str) -> String {
    let req: Request = match serde_json::from_str(text) {
        Ok(req) => req,
        Err(err) => {
            return protocol::error_response(
                None,
                protocol::PARSE_ERROR,
                &format!("invalid json: {err}"),
            );
        }
    };

    match req.method.as_str() {
        "engine.ping" => protocol::ok_response(
            req.id,
            serde_json::json!({
                "protocol": protocol::PROTOCOL_VERSION,
                "version": env!("CARGO_PKG_VERSION"),
            }),
        ),
        other => protocol::error_response(
            req.id,
            protocol::METHOD_NOT_FOUND,
            &format!("unknown method: {other}"),
        ),
    }
}
