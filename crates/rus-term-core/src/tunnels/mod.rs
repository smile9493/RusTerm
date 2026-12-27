mod forward;

pub use forward::handle_forwarded_channel;

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, watch};

use crate::context::CoreContext;
use crate::session::{Connection, connect_shared, resolve_connection_ref};
use crate::types::CoreEvent;

pub type Tunnels = Arc<Mutex<HashMap<String, TunnelHandle>>>;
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStartParams {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub auth: Option<crate::auth::AuthParams>,
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    #[serde(default)]
    pub proxy_jump: Option<String>,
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

fn default_true() -> bool {
    true
}

async fn resolve_conn(
    ctx: &Arc<CoreContext>,
    params: &TunnelStartParams,
) -> Result<Arc<Connection>, String> {
    if let Some(conn) = resolve_connection_ref(
        ctx,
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
    let id = format!("tunnel:{}", params.id);
    let (shared, target) = connect_shared(
        ctx,
        host,
        params.port,
        params.username.as_deref(),
        params.auth.as_ref(),
        params.use_ssh_config,
        params.proxy_jump.as_deref(),
        &id,
    )
    .await?;
    Ok(Arc::new(Connection { id, shared, target }))
}

pub async fn start(
    ctx: &Arc<CoreContext>,
    params: TunnelStartParams,
) -> Result<TunnelInfo, String> {
    if params.id.trim().is_empty() {
        return Err("tunnel id must not be empty".into());
    }
    if ctx.tunnels.lock().await.contains_key(&params.id) {
        return Err(format!("tunnel id already exists: {}", params.id));
    }
    if !matches!(
        params.kind.as_str(),
        "local" | "remote" | "dynamic" | "uds-local" | "uds-remote"
    ) {
        return Err(format!("unknown tunnel kind: {}", params.kind));
    }
    let conn = resolve_conn(ctx, &params).await?;
    let listen_host = params
        .listen_host
        .clone()
        .unwrap_or_else(|| "127.0.0.1".into());
    let listen_port = params.listen_port.unwrap_or(0);
    let target_host = params
        .target_host
        .clone()
        .unwrap_or_else(|| "127.0.0.1".into());
    let target_port = params.target_port.unwrap_or(0);
    let mut info = TunnelInfo {
        id: params.id.clone(),
        kind: params.kind.clone(),
        session_id: params.session_id.clone(),
        connection_id: Some(conn.id.clone()),
        listen_host,
        listen_port,
        target_host,
        target_port,
        remote_socket: params.remote_socket.clone(),
        local_socket: params.local_socket.clone(),
        state: "active".into(),
        error: None,
    };
    let (stop_tx, stop_rx) = watch::channel(false);
    forward::spawn_tunnel(ctx, &params, &conn, &mut info, stop_rx).await?;
    ctx.tunnels.lock().await.insert(
        params.id.clone(),
        TunnelHandle {
            info: info.clone(),
            stop_tx,
        },
    );
    let _ = ctx.event_tx.send(CoreEvent::TunnelOpened(info.clone()));
    Ok(info)
}

pub async fn close_cleanup(ctx: &Arc<CoreContext>, id: &str, error: Option<String>) {
    ctx.tunnels.lock().await.remove(id);
    let state = if error.is_some() { "error" } else { "closed" };
    let _ = ctx.event_tx.send(CoreEvent::TunnelState {
        id: id.to_string(),
        state: state.into(),
        error,
    });
}

pub async fn stop(ctx: &Arc<CoreContext>, id: &str) -> Result<(), String> {
    let tx = ctx.tunnels.lock().await.get(id).map(|h| h.stop_tx.clone());
    match tx {
        Some(tx) => {
            let _ = tx.send(true);
            Ok(())
        }
        None => Err(format!("unknown tunnel: {id}")),
    }
}

pub async fn close_all(tunnels: &Tunnels) {
    let all: Vec<watch::Sender<bool>> = tunnels
        .lock()
        .await
        .values()
        .map(|h| h.stop_tx.clone())
        .collect();
    for tx in all {
        let _ = tx.send(true);
    }
}
