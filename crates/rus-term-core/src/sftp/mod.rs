mod transfer;

use std::collections::HashMap;
use std::sync::Arc;

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, watch};

use crate::context::CoreContext;
use crate::session::{Connection, connect_shared, resolve_connection_ref};

pub type Sftps = Arc<Mutex<HashMap<String, SftpClient>>>;

pub use transfer::{SftpTransferParams, TransferParams, download, transfer, upload};

pub struct SftpClient {
    pub sftp: Arc<SftpSession>,
    /// 持有 Connection 强引用保活：连接表释放后只要 SFTP 未断开底层 SSH 仍保持
    pub conn: Arc<Connection>,
    pub transfers: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpEntry {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub mtime: Option<u32>,
    pub permissions: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpConnectResult {
    pub id: String,
    pub cwd: String,
    pub connection_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpListResult {
    pub cwd: String,
    pub entries: Vec<SftpEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferStart {
    pub id: String,
    pub total: u64,
}

#[derive(Debug)]
pub enum SftpSimpleOp {
    Mkdir {
        id: String,
        path: String,
    },
    Rename {
        id: String,
        old_path: String,
        new_path: String,
    },
    Remove {
        id: String,
        path: String,
        is_dir: bool,
    },
    Chmod {
        id: String,
        path: String,
        mode: u32,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpConnectParams {
    pub id: String,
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
}

fn default_true() -> bool {
    true
}

fn entry_from(name: String, path: String, ft: FileType, attrs: &FileAttributes) -> SftpEntry {
    let kind = match ft {
        FileType::Dir => "dir",
        FileType::File => "file",
        FileType::Symlink => "symlink",
        FileType::Other => "other",
    };
    SftpEntry {
        name,
        path,
        kind: kind.into(),
        size: attrs.size.unwrap_or(0),
        mtime: attrs.mtime,
        permissions: attrs.permissions,
    }
}

fn posix_join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub async fn connect(
    ctx: &Arc<CoreContext>,
    params: SftpConnectParams,
) -> Result<SftpConnectResult, String> {
    if params.id.trim().is_empty() {
        return Err("sftp id must not be empty".into());
    }
    if ctx.sftps.lock().await.contains_key(&params.id) {
        return Err(format!("sftp id already exists: {}", params.id));
    }
    let reused = resolve_connection_ref(
        ctx,
        params.connection_id.as_deref(),
        params.session_id.as_deref(),
    )
    .await?;
    let conn = match reused {
        Some(c) => c,
        None => {
            let host = params
                .host
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| {
                    "sftp.connect 需要 connectionId / sessionId（复用连接）或 host".to_string()
                })?;
            let id = format!("sftp:{}", params.id);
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
            Arc::new(Connection { id, shared, target })
        }
    };
    let channel = conn
        .shared
        .handle
        .channel_open_session()
        .await
        .map_err(|e| format!("sftp open channel: {e}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("sftp subsystem request failed: {e}"))?;
    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|e| format!("sftp init failed: {e}"))?;
    let home = sftp
        .canonicalize(".")
        .await
        .unwrap_or_else(|_| ".".into())
        .to_string();
    let connection_id = conn.id.clone();
    let client = SftpClient {
        sftp: Arc::new(sftp),
        conn,
        transfers: Arc::new(Mutex::new(HashMap::new())),
    };
    ctx.sftps.lock().await.insert(params.id.clone(), client);
    Ok(SftpConnectResult {
        id: params.id,
        cwd: home,
        connection_id,
    })
}

pub async fn disconnect(ctx: &Arc<CoreContext>, id: &str) -> Result<(), String> {
    let client = ctx
        .sftps
        .lock()
        .await
        .remove(id)
        .ok_or_else(|| format!("unknown sftp: {id}"))?;
    close_client(client).await;
    Ok(())
}

pub async fn close_all(sftps: &Sftps) {
    let clients: Vec<SftpClient> = sftps.lock().await.drain().map(|(_, c)| c).collect();
    for client in clients {
        close_client(client).await;
    }
}

async fn close_client(client: SftpClient) {
    {
        let transfers = client.transfers.lock().await;
        for tx in transfers.values() {
            let _ = tx.send(true);
        }
    }
    let _ = client.sftp.close().await;
}

pub async fn get_client(sftps: &Sftps, id: &str) -> Result<SftpClientHandle, String> {
    let map = sftps.lock().await;
    map.get(id)
        .map(|c| SftpClientHandle {
            sftp: c.sftp.clone(),
            transfers: c.transfers.clone(),
        })
        .ok_or_else(|| format!("unknown sftp: {id}"))
}

#[derive(Clone)]
pub struct SftpClientHandle {
    pub sftp: Arc<SftpSession>,
    pub transfers: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
}

pub async fn list(ctx: &Arc<CoreContext>, id: &str, path: &str) -> Result<SftpListResult, String> {
    let client = get_client(&ctx.sftps, id).await?;
    let canonical = client
        .sftp
        .canonicalize(path)
        .await
        .map_err(|e| format!("canonicalize {path}: {e}"))?
        .to_string();
    let rd = client
        .sftp
        .read_dir(path.to_string())
        .await
        .map_err(|e| format!("read_dir {path}: {e}"))?;
    let mut entries: Vec<SftpEntry> = rd
        .into_iter()
        .map(|entry| {
            let name = entry.file_name().to_string();
            let full = posix_join(&canonical, &name);
            entry_from(name, full, entry.file_type(), &entry.metadata())
        })
        .collect();
    entries.sort_by(|a, b| match (a.kind.as_str(), b.kind.as_str()) {
        ("dir", "dir") => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        ("dir", _) => std::cmp::Ordering::Less,
        (_, "dir") => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(SftpListResult {
        cwd: canonical,
        entries,
    })
}

pub async fn simple_op(ctx: &Arc<CoreContext>, op: SftpSimpleOp) -> Result<(), String> {
    match op {
        SftpSimpleOp::Mkdir { id, path } => {
            let c = get_client(&ctx.sftps, &id).await?;
            c.sftp
                .create_dir(path)
                .await
                .map_err(|e| format!("mkdir: {e}"))
        }
        SftpSimpleOp::Rename {
            id,
            old_path,
            new_path,
        } => {
            let c = get_client(&ctx.sftps, &id).await?;
            c.sftp
                .rename(old_path, new_path)
                .await
                .map_err(|e| format!("rename: {e}"))
        }
        SftpSimpleOp::Remove { id, path, is_dir } => {
            let c = get_client(&ctx.sftps, &id).await?;
            let r = if is_dir {
                c.sftp.remove_dir(path).await
            } else {
                c.sftp.remove_file(path).await
            };
            r.map_err(|e| format!("remove: {e}"))
        }
        SftpSimpleOp::Chmod { id, path, mode } => {
            let c = get_client(&ctx.sftps, &id).await?;
            let mut attrs = FileAttributes::empty();
            attrs.permissions = Some(mode & 0o7777);
            c.sftp
                .set_metadata(path, attrs)
                .await
                .map_err(|e| format!("chmod: {e}"))
        }
    }
}

pub async fn cancel_transfer(ctx: &Arc<CoreContext>, transfer_id: &str) -> Result<(), String> {
    let all: Vec<_> = ctx
        .sftps
        .lock()
        .await
        .values()
        .map(|c| c.transfers.clone())
        .collect();
    for map in all {
        if let Some(tx) = map.lock().await.remove(transfer_id) {
            let _ = tx.send(true);
            return Ok(());
        }
    }
    Err(format!("unknown transfer: {transfer_id}"))
}
