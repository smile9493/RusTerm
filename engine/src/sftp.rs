use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::auth::AuthParams;
use crate::handler::{HostKeyWaiters, KbdWaiters, PassWaiters};
use crate::protocol;
use crate::session::{Connection, Connections, Sessions, connect_shared, resolve_connection_ref};

pub type Sftps = Arc<Mutex<HashMap<String, SftpClient>>>;

pub struct SftpClient {
    pub sftp: Arc<SftpSession>,
    /// 持有 Connection 强引用（保活句柄）：连接表释放后，只要 SFTP 未断开，底层 SSH 仍保持
    #[allow(dead_code)]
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

fn default_true() -> bool {
    true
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
    pub auth: Option<AuthParams>,
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    #[serde(default)]
    pub proxy_jump: Option<String>,
}

pub async fn connect(
    params: SftpConnectParams,
    out_tx: mpsc::UnboundedSender<Message>,
    connections: &Connections,
    sessions: &Sessions,
    sftps: Sftps,
    hostkey_waiters: HostKeyWaiters,
    kbd_waiters: KbdWaiters,
    pass_waiters: PassWaiters,
) -> Result<Value, String> {
    if params.id.trim().is_empty() {
        return Err("sftp id must not be empty".into());
    }
    {
        let map = sftps.lock().await;
        if map.contains_key(&params.id) {
            return Err(format!("sftp id already exists: {}", params.id));
        }
    }

    let reused = resolve_connection_ref(
        connections,
        sessions,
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
                .ok_or_else(|| "sftp.connect 需要 connectionId / sessionId（复用连接）或 host".to_string())?;
            let (shared, target) = connect_shared(
                host,
                params.port,
                params.username.as_deref(),
                params.auth.as_ref(),
                params.use_ssh_config,
                params.proxy_jump.as_deref(),
                &format!("sftp:{}", params.id),
                &out_tx,
                &hostkey_waiters,
                &kbd_waiters,
                &pass_waiters,
            )
            .await?;
            Arc::new(Connection {
                id: format!("sftp:{}", params.id),
                shared,
                target,
            })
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
    let home = sftp.canonicalize(".").await.unwrap_or_else(|_| ".".into()).to_string();

    let connection_id = conn.id.clone();
    let client = SftpClient {
        sftp: Arc::new(sftp),
        conn,
        transfers: Arc::new(Mutex::new(HashMap::new())),
    };
    sftps.lock().await.insert(params.id.clone(), client);

    Ok(json!({ "id": params.id, "cwd": home, "connectionId": connection_id }))
}

pub async fn disconnect(sftps: &Sftps, id: &str) -> Result<(), String> {
    let client = sftps.lock().await.remove(id).ok_or_else(|| format!("unknown sftp: {id}"))?;
    {
        let transfers = client.transfers.lock().await;
        for tx in transfers.values() {
            let _ = tx.send(true);
        }
    }
    let _ = client.sftp.close().await;
    // drop(client) 释放 Arc<Connection>，仅在最后一个引用释放时断开底层 SSH
    drop(client);
    Ok(())
}

pub async fn close_all(sftps: &Sftps) {
    let clients: Vec<SftpClient> = sftps.lock().await.drain().map(|(_, c)| c).collect();
    for client in clients {
        {
            let transfers = client.transfers.lock().await;
            for tx in transfers.values() {
                let _ = tx.send(true);
            }
        }
        let _ = client.sftp.close().await;
        drop(client);
    }
}

async fn get_client(sftps: &Sftps, id: &str) -> Result<SftpClientHandle, String> {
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

pub async fn list(sftps: &Sftps, id: &str, path: &str) -> Result<Value, String> {
    let client = get_client(sftps, id).await?;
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
    Ok(json!({ "cwd": canonical, "entries": entries }))
}

pub async fn mkdir(sftps: &Sftps, id: &str, path: &str) -> Result<Value, String> {
    let client = get_client(sftps, id).await?;
    client.sftp.create_dir(path).await.map_err(|e| format!("mkdir {path}: {e}"))?;
    Ok(json!({}))
}

pub async fn rename(sftps: &Sftps, id: &str, old_path: &str, new_path: &str) -> Result<Value, String> {
    let client = get_client(sftps, id).await?;
    client
        .sftp
        .rename(old_path, new_path)
        .await
        .map_err(|e| format!("rename {old_path} -> {new_path}: {e}"))?;
    Ok(json!({}))
}

pub async fn remove(sftps: &Sftps, id: &str, path: &str, is_dir: bool) -> Result<Value, String> {
    let client = get_client(sftps, id).await?;
    if is_dir {
        client.sftp.remove_dir(path).await.map_err(|e| format!("remove_dir {path}: {e}"))?;
    } else {
        client.sftp.remove_file(path).await.map_err(|e| format!("remove_file {path}: {e}"))?;
    }
    Ok(json!({}))
}

pub async fn chmod(sftps: &Sftps, id: &str, path: &str, mode: u32) -> Result<Value, String> {
    let client = get_client(sftps, id).await?;
    let mut attrs = FileAttributes::empty();
    attrs.permissions = Some(mode & 0o7777);
    client
        .sftp
        .set_metadata(path.to_string(), attrs)
        .await
        .map_err(|e| format!("chmod {path}: {e}"))?;
    Ok(json!({}))
}

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferParams {
    pub id: String,
    pub sftp_id: String,
    pub local_path: String,
    pub remote_path: String,
    /// 目标已存在时是否覆盖（默认 true）
    #[serde(default = "default_true_flag")]
    pub overwrite: bool,
}

/// 上传：本地磁盘 → SFTP，所有字节流在 Rust 侧，不经过 WebSocket
pub async fn upload(
    params: TransferParams,
    sftps: Sftps,
    out_tx: mpsc::UnboundedSender<Message>,
) -> Result<Value, String> {
    let client = get_client(&sftps, &params.sftp_id).await?;
    let total = tokio::fs::metadata(&params.local_path)
        .await
        .map_err(|e| format!("读取本地文件失败 {}: {e}", params.local_path))?
        .len();
    if !params.overwrite && client.sftp.try_exists(&params.remote_path).await.unwrap_or(false) {
        return Err(format!("远端文件已存在: {}", params.remote_path));
    }

    let (tx, rx) = watch::channel(false);
    client.transfers.lock().await.insert(params.id.clone(), tx);

    let pid = params.id.clone();
    let transfers = client.transfers.clone();
    tokio::spawn({
        let params = params.clone();
        async move {
            let result = do_upload(&client, &params, total, rx, &out_tx).await;
            transfers.lock().await.remove(&pid);
            emit_done(&out_tx, &params, &result);
        }
    });

    Ok(json!({ "id": params.id, "total": total }))
}

async fn do_upload(
    client: &SftpClientHandle,
    params: &TransferParams,
    total: u64,
    mut cancel_rx: watch::Receiver<bool>,
    out_tx: &mpsc::UnboundedSender<Message>,
) -> Result<u64, String> {
    let mut local = tokio::fs::File::open(&params.local_path)
        .await
        .map_err(|e| format!("open local {}: {e}", params.local_path))?;
    let mut remote = client
        .sftp
        .create(&params.remote_path)
        .await
        .map_err(|e| format!("sftp create {}: {e}", params.remote_path))?;

    let mut buf = vec![0u8; 128 * 1024];
    let mut transferred = 0u64;
    let mut last_emit = Instant::now();

    loop {
        if *cancel_rx.borrow() {
            let _ = remote.close().await;
            return Err("cancelled".into());
        }
        let n = tokio::select! {
            _ = cancel_rx.changed() => {
                let _ = remote.close().await;
                return Err("cancelled".into());
            }
            r = local.read(&mut buf) => r.map_err(|e| format!("local read: {e}"))?,
        };
        if n == 0 {
            break;
        }
        remote.write_all(&buf[..n]).await.map_err(|e| format!("remote write: {e}"))?;
        transferred += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            emit_progress(out_tx, &params.id, "upload", transferred, total);
            last_emit = Instant::now();
        }
    }
    remote.close().await.map_err(|e| format!("remote close: {e}"))?;
    emit_progress(out_tx, &params.id, "upload", transferred, total);
    Ok(transferred)
}

/// 下载：SFTP → 本地磁盘，大文件流式写入，不占用内存与前端 IPC
pub async fn download(
    params: TransferParams,
    sftps: Sftps,
    out_tx: mpsc::UnboundedSender<Message>,
) -> Result<Value, String> {
    let client = get_client(&sftps, &params.sftp_id).await?;
    if !params.overwrite && Path::new(&params.local_path).exists() {
        return Err(format!("本地文件已存在: {}", params.local_path));
    }
    let total = client
        .sftp
        .metadata(&params.remote_path)
        .await
        .map_err(|e| format!("remote stat {}: {e}", params.remote_path))?
        .size
        .unwrap_or(0);

    let (tx, rx) = watch::channel(false);
    client.transfers.lock().await.insert(params.id.clone(), tx);

    let pid = params.id.clone();
    let transfers = client.transfers.clone();
    tokio::spawn({
        let params = params.clone();
        async move {
            let result = do_download(&client, &params, total, rx, &out_tx).await;
            transfers.lock().await.remove(&pid);
            emit_done(&out_tx, &params, &result);
        }
    });

    Ok(json!({ "id": params.id, "total": total }))
}

async fn do_download(
    client: &SftpClientHandle,
    params: &TransferParams,
    total: u64,
    mut cancel_rx: watch::Receiver<bool>,
    out_tx: &mpsc::UnboundedSender<Message>,
) -> Result<u64, String> {
    let mut remote = client
        .sftp
        .open(&params.remote_path)
        .await
        .map_err(|e| format!("sftp open {}: {e}", params.remote_path))?;
    let mut local = tokio::fs::File::create(&params.local_path)
        .await
        .map_err(|e| format!("local create {}: {e}", params.local_path))?;

    let mut buf = vec![0u8; 128 * 1024];
    let mut transferred = 0u64;
    let mut last_emit = Instant::now();

    loop {
        if *cancel_rx.borrow() {
            drop(local);
            let _ = tokio::fs::remove_file(&params.local_path).await;
            return Err("cancelled".into());
        }
        let n = tokio::select! {
            _ = cancel_rx.changed() => {
                drop(local);
                let _ = tokio::fs::remove_file(&params.local_path).await;
                return Err("cancelled".into());
            }
            r = remote.read(&mut buf) => r.map_err(|e| format!("remote read: {e}"))?,
        };
        if n == 0 {
            break;
        }
        local.write_all(&buf[..n]).await.map_err(|e| format!("local write: {e}"))?;
        transferred += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            emit_progress(out_tx, &params.id, "download", transferred, total);
            last_emit = Instant::now();
        }
    }
    remote.close().await.map_err(|e| format!("remote close: {e}"))?;
    local.flush().await.map_err(|e| format!("local flush: {e}"))?;
    emit_progress(out_tx, &params.id, "download", transferred, total);
    Ok(transferred)
}

pub async fn cancel_transfer(sftps: &Sftps, transfer_id: &str) -> Result<(), String> {
    let all: Vec<Arc<Mutex<HashMap<String, watch::Sender<bool>>>>> = sftps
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

fn emit_progress(
    out_tx: &mpsc::UnboundedSender<Message>,
    id: &str,
    direction: &str,
    transferred: u64,
    total: u64,
) {
    let _ = out_tx.send(Message::Text(
        protocol::event(
            "sftp.progress",
            json!({
                "id": id,
                "direction": direction,
                "transferred": transferred,
                "total": total,
            }),
        )
        .into(),
    ));
}

use sha2::{Digest, Sha256};

/** 服务器到服务器直传：两台 Connection 之间经 SFTP 流式管道对拷，不落本地磁盘 */
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpTransferParams {
    pub id: String,
    pub sftp_id: String,
    pub remote_path: String,
    pub dst_connection_id: String,
    pub dst_remote_path: String,
    #[serde(default)]
    pub overwrite: bool,
}

pub async fn transfer(
    params: SftpTransferParams,
    sftps: Sftps,
    connections: &Connections,
    out_tx: mpsc::UnboundedSender<Message>,
) -> Result<Value, String> {
    let src_client = get_client(&sftps, &params.sftp_id).await?;
    let dst_conn = connections
        .lock()
        .await
        .get(&params.dst_connection_id)
        .cloned()
        .ok_or_else(|| format!("unknown dst connection: {}", params.dst_connection_id))?;

    // 目标 SFTP 会话：优先复用同一目标连接上已有的 sftp 句柄
    let existing_dst = {
        let map = sftps.lock().await;
        map.values().find(|c| c.conn.id == dst_conn.id).map(|c| (c.sftp.clone(), c.transfers.clone()))
    };
    let (dst_sftp, dst_transfers, owns_session) = if let Some((s, t)) = existing_dst {
        (s, t, false)
    } else {
        let ch = dst_conn
            .shared
            .handle
            .channel_open_session()
            .await
            .map_err(|e| format!("dst sftp channel: {e}"))?;
        ch.request_subsystem(true, "sftp")
            .await
            .map_err(|e| format!("dst sftp subsystem: {e}"))?;
        let s = SftpSession::new(ch.into_stream())
            .await
            .map_err(|e| format!("dst sftp init: {e}"))?;
        (Arc::new(s), Arc::new(Mutex::new(HashMap::new())), true)
    };

    if !params.overwrite && dst_sftp.try_exists(&params.dst_remote_path).await.unwrap_or(false) {
        if owns_session { let _ = dst_sftp.close().await; }
        return Err(format!("远端文件已存在: {}", params.dst_remote_path));
    }

    let total = src_client
        .sftp
        .metadata(&params.remote_path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);

    let (tx, mut rx) = watch::channel(false);
    src_client.transfers.lock().await.insert(params.id.clone(), tx.clone());
    dst_transfers.lock().await.insert(params.id.clone(), tx);

    let out_tx2 = out_tx.clone();
    let src_transfers = src_client.transfers.clone();
    let p = params.clone();
    tokio::spawn(async move {
        let src = src_client.sftp.clone();
        let dst = dst_sftp.clone();
            let result: Result<(u64, String), String> = async {
            let mut rf = src.open(&p.remote_path).await.map_err(|e| format!("src open {}: {e}", p.remote_path))?;
            let mut wf = dst.create(&p.dst_remote_path).await.map_err(|e| format!("dst create {}: {e}", p.dst_remote_path))?;
            let mut buf = vec![0u8; 128 * 1024];
            let mut hasher = Sha256::new();
            let mut sent = 0u64;
            let mut last_emit = Instant::now();
            loop {
                if *rx.borrow() { return Err("cancelled".into()); }
                let n = tokio::select! {
                    _ = rx.changed() => return Err("cancelled".into()),
                    r = rf.read(&mut buf) => r.map_err(|e| format!("src read: {e}"))?,
                };
                if n == 0 { break; }
                hasher.update(&buf[..n]);
                wf.write_all(&buf[..n]).await.map_err(|e| format!("dst write: {e}"))?;
                sent += n as u64;
                if last_emit.elapsed() >= Duration::from_millis(150) {
                    emit_progress(&out_tx2, &p.id, "transfer", sent, total);
                    last_emit = Instant::now();
                }
            }
            wf.close().await.map_err(|e| format!("dst close: {e}"))?;
            emit_progress(&out_tx2, &p.id, "transfer", sent, total);
            let digest = data_encoding::HEXLOWER.encode(&hasher.finalize());
            Ok((sent, digest))
        }.await;
        if owns_session { let _ = dst.close().await; }
        src_transfers.lock().await.remove(&p.id);
        let data = match &result {
            Ok((bytes, sha)) => json!({
                "id": p.id, "ok": true, "bytes": bytes, "sha256": sha,
                "remotePath": p.dst_remote_path, "direction": "transfer",
            }),
            Err(err) => json!({ "id": p.id, "ok": false, "error": err, "direction": "transfer" }),
        };
        let _ = out_tx2.send(Message::Text(protocol::event("sftp.done", data).into()));
        drop((src, dst));
    });

    Ok(json!({ "id": params.id, "total": total }))
}

fn emit_done(out_tx: &mpsc::UnboundedSender<Message>, params: &TransferParams, result: &Result<u64, String>) {
    let data = match result {
        Ok(bytes) => json!({
            "id": params.id,
            "ok": true,
            "bytes": bytes,
            "localPath": params.local_path,
            "remotePath": params.remote_path,
        }),
        Err(err) => json!({
            "id": params.id,
            "ok": false,
            "error": err,
        }),
    };
    let _ = out_tx.send(Message::Text(protocol::event("sftp.done", data).into()));
}

