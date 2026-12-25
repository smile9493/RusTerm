mod auth;
mod handler;
mod hostkeys;
mod protocol;
mod server;
mod session;
mod sftp;
mod ssh;
mod stats;
mod tunnels;

use std::io::Write;
use std::sync::Arc;

use anyhow::Context;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

/// 握手令牌：优先用主进程注入的，否则自生成（便于命令行单独跑）
fn auth_token() -> String {
    if let Ok(token) = std::env::var("RUS_TERM_AUTH_TOKEN") {
        if !token.is_empty() {
            return token;
        }
    }
    let mut buf = [0u8; 24];
    match getrandom::fill(&mut buf) {
        Ok(_) => buf.iter().map(|b| format!("{b:02x}")).collect(),
        Err(err) => {
            tracing::warn!(error = %err, "getrandom 失败，退化为低熵令牌");
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("{seed:x}{:x}", std::process::id())
        }
    }
}

/// 父进程关闭 stdin（Electron 退出或被杀）即视为该退场了，避免留下孤儿进程
async fn wait_stdin_eof() {
    let mut stdin = tokio::io::stdin();
    let mut buf = [0u8; 64];
    loop {
        match stdin.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => continue,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let token = Arc::new(auth_token());
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("bind websocket listener")?;
    let port = listener.local_addr()?.port();

    // 协议 v0：端口与令牌经 stdout 单行 JSON 告知主进程
    println!(
        "{}",
        serde_json::json!({"event": "listening", "port": port, "token": *token})
    );
    std::io::stdout().flush()?;
    tracing::info!(port, "engine listening");

    let stdin_eof = Box::pin(wait_stdin_eof());
    tokio::pin!(stdin_eof);

    loop {
        tokio::select! {
            _ = &mut stdin_eof => {
                tracing::info!("stdin closed, shutting down");
                break;
            }
            accepted = listener.accept() => {
                let (stream, peer) = accepted.context("accept connection")?;
                tracing::debug!(%peer, "tcp connection");
                let token = token.clone();
                tokio::spawn(async move {
                    if let Err(err) = server::handle_connection(stream, token).await {
                        tracing::debug!(error = %err, "connection closed");
                    }
                });
            }
        }
    }

    Ok(())
}
