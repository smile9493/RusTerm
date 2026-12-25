use russh as _;

mod protocol;
mod server;

use std::io::Write;

use anyhow::Context;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("bind websocket listener")?;
    let port = listener.local_addr()?.port();

    // 协议 v0：端口经 stdout 单行 JSON 告知主进程
    println!("{}", serde_json::json!({"event": "listening", "port": port}));
    std::io::stdout().flush()?;
    tracing::info!(port, "engine listening");

    loop {
        let (stream, peer) = listener.accept().await.context("accept connection")?;
        tracing::debug!(%peer, "tcp connection");
        tokio::spawn(async move {
            if let Err(err) = server::handle_connection(stream).await {
                tracing::warn!(error = %err, "connection closed with error");
            }
        });
    }
}
