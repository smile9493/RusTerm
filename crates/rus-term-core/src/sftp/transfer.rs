use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, watch};

use super::{SftpClientHandle, TransferStart, get_client};
use crate::context::CoreContext;
use crate::types::CoreEvent;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferParams {
    pub id: String,
    pub sftp_id: String,
    pub local_path: String,
    pub remote_path: String,
    #[serde(default = "default_true")]
    pub overwrite: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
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

fn default_true() -> bool {
    true
}

pub async fn upload(
    ctx: &Arc<CoreContext>,
    params: TransferParams,
) -> Result<TransferStart, String> {
    let client = get_client(&ctx.sftps, &params.sftp_id).await?;
    let total = tokio::fs::metadata(&params.local_path)
        .await
        .map_err(|e| format!("读取本地文件失败 {}: {e}", params.local_path))?
        .len();
    if !params.overwrite
        && client
            .sftp
            .try_exists(&params.remote_path)
            .await
            .unwrap_or(false)
    {
        return Err(format!("远端文件已存在: {}", params.remote_path));
    }
    let (tx, rx) = watch::channel(false);
    client.transfers.lock().await.insert(params.id.clone(), tx);
    let ctx2 = Arc::clone(ctx);
    let transfers = client.transfers.clone();
    tokio::spawn({
        let params = params.clone();
        async move {
            let result = do_upload(&client, &params, total, rx, &ctx2.event_tx).await;
            transfers.lock().await.remove(&params.id);
            emit_done(&ctx2.event_tx, &params, "upload", None, &result);
        }
    });
    Ok(TransferStart {
        id: params.id,
        total,
    })
}

async fn do_upload(
    client: &SftpClientHandle,
    params: &TransferParams,
    total: u64,
    mut cancel_rx: watch::Receiver<bool>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<CoreEvent>,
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
        remote
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("remote write: {e}"))?;
        transferred += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            emit_progress(event_tx, &params.id, "upload", transferred, total);
            last_emit = Instant::now();
        }
    }
    remote
        .close()
        .await
        .map_err(|e| format!("remote close: {e}"))?;
    emit_progress(event_tx, &params.id, "upload", transferred, total);
    Ok(transferred)
}

pub async fn download(
    ctx: &Arc<CoreContext>,
    params: TransferParams,
) -> Result<TransferStart, String> {
    let client = get_client(&ctx.sftps, &params.sftp_id).await?;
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
    let ctx2 = Arc::clone(ctx);
    let transfers = client.transfers.clone();
    tokio::spawn({
        let params = params.clone();
        async move {
            let result = do_download(&client, &params, total, rx, &ctx2.event_tx).await;
            transfers.lock().await.remove(&params.id);
            emit_done(&ctx2.event_tx, &params, "download", None, &result);
        }
    });
    Ok(TransferStart {
        id: params.id,
        total,
    })
}

async fn do_download(
    client: &SftpClientHandle,
    params: &TransferParams,
    total: u64,
    mut cancel_rx: watch::Receiver<bool>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<CoreEvent>,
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
        local
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("local write: {e}"))?;
        transferred += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            emit_progress(event_tx, &params.id, "download", transferred, total);
            last_emit = Instant::now();
        }
    }
    remote
        .close()
        .await
        .map_err(|e| format!("remote close: {e}"))?;
    local
        .flush()
        .await
        .map_err(|e| format!("local flush: {e}"))?;
    emit_progress(event_tx, &params.id, "download", transferred, total);
    Ok(transferred)
}

pub async fn transfer(
    ctx: &Arc<CoreContext>,
    params: SftpTransferParams,
) -> Result<TransferStart, String> {
    let src_client = get_client(&ctx.sftps, &params.sftp_id).await?;
    let dst_conn = ctx
        .connections
        .lock()
        .await
        .get(&params.dst_connection_id)
        .cloned()
        .ok_or_else(|| format!("unknown dst connection: {}", params.dst_connection_id))?;
    let existing_dst = {
        let map = ctx.sftps.lock().await;
        map.values()
            .find(|c| c.conn.id == dst_conn.id)
            .map(|c| (c.sftp.clone(), c.transfers.clone()))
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
        let s = russh_sftp::client::SftpSession::new(ch.into_stream())
            .await
            .map_err(|e| format!("dst sftp init: {e}"))?;
        (
            Arc::new(s),
            Arc::new(Mutex::new(std::collections::HashMap::new())),
            true,
        )
    };
    if !params.overwrite
        && dst_sftp
            .try_exists(&params.dst_remote_path)
            .await
            .unwrap_or(false)
    {
        if owns_session {
            let _ = dst_sftp.close().await;
        }
        return Err(format!("远端文件已存在: {}", params.dst_remote_path));
    }
    let total = src_client
        .sftp
        .metadata(&params.remote_path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let (tx, mut rx) = watch::channel(false);
    src_client
        .transfers
        .lock()
        .await
        .insert(params.id.clone(), tx.clone());
    dst_transfers.lock().await.insert(params.id.clone(), tx);

    let ctx2 = Arc::clone(ctx);
    let src_transfers = src_client.transfers.clone();
    let ret_id = params.id.clone();
    tokio::spawn(async move {
        let src = src_client.sftp.clone();
        let dst = dst_sftp.clone();
        let result: Result<(u64, String), String> = async {
            let mut rf = src
                .open(&params.remote_path)
                .await
                .map_err(|e| format!("src open {}: {e}", params.remote_path))?;
            let mut wf = dst
                .create(&params.dst_remote_path)
                .await
                .map_err(|e| format!("dst create {}: {e}", params.dst_remote_path))?;
            let mut buf = vec![0u8; 128 * 1024];
            let mut hasher = Sha256::new();
            let mut sent = 0u64;
            let mut last_emit = Instant::now();
            loop {
                if *rx.borrow() {
                    return Err("cancelled".into());
                }
                let n = tokio::select! {
                    _ = rx.changed() => return Err("cancelled".into()),
                    r = rf.read(&mut buf) => r.map_err(|e| format!("src read: {e}"))?,
                };
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                wf.write_all(&buf[..n])
                    .await
                    .map_err(|e| format!("dst write: {e}"))?;
                sent += n as u64;
                if last_emit.elapsed() >= Duration::from_millis(150) {
                    emit_progress(&ctx2.event_tx, &params.id, "transfer", sent, total);
                    last_emit = Instant::now();
                }
            }
            wf.close().await.map_err(|e| format!("dst close: {e}"))?;
            emit_progress(&ctx2.event_tx, &params.id, "transfer", sent, total);
            let digest = data_encoding::HEXLOWER.encode(&hasher.finalize());
            Ok((sent, digest))
        }
        .await;
        if owns_session {
            let _ = dst.close().await;
        }
        src_transfers.lock().await.remove(&params.id);
        let (ok, bytes, sha256, error) = match &result {
            Ok((b, sha)) => (true, Some(*b), Some(sha.clone()), None),
            Err(e) => (false, None, None, Some(e.clone())),
        };
        let _ = ctx2.event_tx.send(CoreEvent::SftpDone {
            id: params.id.clone(),
            ok,
            bytes,
            local_path: None,
            remote_path: Some(params.dst_remote_path.clone()),
            sha256,
            direction: Some("transfer".into()),
            error,
        });
    });
    Ok(TransferStart { id: ret_id, total })
}

fn emit_progress(
    event_tx: &tokio::sync::mpsc::UnboundedSender<CoreEvent>,
    id: &str,
    direction: &str,
    transferred: u64,
    total: u64,
) {
    let _ = event_tx.send(CoreEvent::SftpProgress {
        id: id.to_string(),
        direction: direction.to_string(),
        transferred,
        total,
    });
}

fn emit_done(
    event_tx: &tokio::sync::mpsc::UnboundedSender<CoreEvent>,
    params: &TransferParams,
    direction: &str,
    sha256: Option<String>,
    result: &Result<u64, String>,
) {
    let sha = sha256.or_else(|| result.as_ref().err().and(None));
    let (ok, bytes, error) = match result {
        Ok(b) => (true, Some(*b), None),
        Err(e) => (false, None, Some(e.clone())),
    };
    let _ = event_tx.send(CoreEvent::SftpDone {
        id: params.id.clone(),
        ok,
        bytes,
        local_path: if params.local_path.is_empty() {
            None
        } else {
            Some(params.local_path.clone())
        },
        remote_path: Some(params.remote_path.clone()),
        sha256: sha,
        direction: Some(direction.to_string()),
        error,
    });
}
