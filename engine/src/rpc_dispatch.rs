use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use rus_term_core::CoreHandle;
use rus_term_core::sftp::{SftpConnectParams, SftpSimpleOp, SftpTransferParams, TransferParams};
use rus_term_core::tunnels::{TunnelInfo, TunnelStartParams};
use rus_term_core::types::{AuthReply, ConnectionParams, CoreCommand, PtyOpenParams};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::jsonrpc;

#[derive(Deserialize)]
struct IdParam {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyOpenParams {
    id: String,
    #[serde(flatten)]
    rest: PtyOpenParams,
}

#[derive(Deserialize)]
struct WriteParam {
    id: String,
    data: String,
}

#[derive(Deserialize)]
struct ResizeParam {
    id: String,
    cols: u32,
    rows: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostKeyRespond {
    id: String,
    accept: bool,
    #[serde(default = "default_true")]
    remember: bool,
}

#[derive(Deserialize)]
struct KbdRespond {
    id: String,
    #[serde(default)]
    responses: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PassRespond {
    id: String,
    #[serde(default)]
    passphrase: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecParam {
    id: String,
    command: String,
    #[serde(default = "default_exec_timeout")]
    timeout_secs: u64,
}

#[derive(Deserialize)]
struct PathParam {
    id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameParam {
    id: String,
    old_path: String,
    new_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveParam {
    id: String,
    path: String,
    #[serde(default)]
    is_dir: bool,
}

#[derive(Deserialize)]
struct ChmodParam {
    id: String,
    path: String,
    mode: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsStartParam {
    id: String,
    #[serde(default = "default_stats_interval")]
    interval_secs: u64,
}

fn default_true() -> bool {
    true
}
fn default_exec_timeout() -> u64 {
    15
}
fn default_stats_interval() -> u64 {
    5
}

pub async fn dispatch(
    core: &CoreHandle,
    out_tx: &mpsc::UnboundedSender<Message>,
    sessions_by_id: &Arc<StdMutex<HashMap<String, u32>>>,
    text: &str,
) {
    let req: jsonrpc::Request = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(err) => {
            send_text(
                out_tx,
                jsonrpc::error_response(
                    None,
                    jsonrpc::PARSE_ERROR,
                    &format!("invalid json: {err}"),
                ),
            );
            return;
        }
    };
    let id = req.id.clone();
    let m = req.method.as_str();

    match m {
        "engine.ping" => send_text(
            out_tx,
            jsonrpc::ok_response(
                id,
                json!({"protocol": jsonrpc::PROTOCOL_VERSION, "version": env!("CARGO_PKG_VERSION")}),
            ),
        ),
        "connection.open" => {
            if let Some(p) = parse::<ConnectionParams>(&req.params, &id, out_tx) {
                let core2 = core.clone();
                spawn_task(out_tx, id, async move {
                    core2.connection_open(p).await.map(to_val)
                });
            }
        }
        "connection.close" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                core.connection_close(p.id).ok();
                ok_empty(out_tx, id);
            }
        }
        "session.open" => {
            if let Some(p) = parse::<LegacyOpenParams>(&req.params, &id, out_tx) {
                let core2 = core.clone();
                let sessions = sessions_by_id.clone();
                spawn_task(out_tx, id, async move {
                    let info = core2.pty_open(p.id, p.rest).await?;
                    sessions
                        .lock()
                        .unwrap()
                        .insert(info.id.clone(), info.channel);
                    Ok(to_val(info))
                });
            }
        }
        "session.write" => {
            if let Some(p) = parse::<WriteParam>(&req.params, &id, out_tx) {
                if !sessions_by_id.lock().unwrap().contains_key(&p.id) {
                    send_text(
                        out_tx,
                        jsonrpc::error_response(
                            id,
                            jsonrpc::INVALID_PARAMS,
                            &format!("unknown session: {}", p.id),
                        ),
                    );
                    return;
                }
                match core.pty_write(&p.id, p.data.into_bytes()) {
                    Ok(()) => ok_empty(out_tx, id),
                    Err(e) => send_text(
                        out_tx,
                        jsonrpc::error_response(id, jsonrpc::INVALID_PARAMS, &e),
                    ),
                }
            }
        }
        "session.resize" => {
            if let Some(p) = parse::<ResizeParam>(&req.params, &id, out_tx) {
                if !sessions_by_id.lock().unwrap().contains_key(&p.id) {
                    send_text(
                        out_tx,
                        jsonrpc::error_response(
                            id,
                            jsonrpc::INVALID_PARAMS,
                            &format!("unknown session: {}", p.id),
                        ),
                    );
                    return;
                }
                core.pty_resize(&p.id, p.cols, p.rows).ok();
                ok_empty(out_tx, id);
            }
        }
        "session.close" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                sessions_by_id.lock().unwrap().remove(&p.id);
                core.pty_close(&p.id).ok();
                ok_empty(out_tx, id);
            }
        }
        "hostkey.respond" => {
            if let Some(p) = parse::<HostKeyRespond>(&req.params, &id, out_tx) {
                let core2 = core.clone();
                spawn_task(out_tx, id, async move {
                    core2
                        .respond_hostkey(&p.id, p.accept, p.remember)
                        .await
                        .map(|_| json!({}))
                });
            }
        }
        "auth.kbdinteractive.respond" => {
            if let Some(p) = parse::<KbdRespond>(&req.params, &id, out_tx) {
                let core2 = core.clone();
                spawn_task(out_tx, id, async move {
                    core2
                        .respond_auth(&p.id, AuthReply::Kbd(p.responses))
                        .await
                        .map(|_| json!({}))
                });
            }
        }
        "auth.passphrase.respond" => {
            if let Some(p) = parse::<PassRespond>(&req.params, &id, out_tx) {
                let core2 = core.clone();
                spawn_task(out_tx, id, async move {
                    core2
                        .respond_auth(&p.id, AuthReply::Passphrase(p.passphrase))
                        .await
                        .map(|_| json!({}))
                });
            }
        }
        "session.exec" => {
            if let Some(p) = parse::<ExecParam>(&req.params, &id, out_tx) {
                let core2 = core.clone();
                spawn_task(out_tx, id, async move {
                    core2
                        .exec(&p.id, &p.command, p.timeout_secs)
                        .await
                        .map(to_val)
                });
            }
        }
        "sftp.connect" => {
            if let Some(p) = parse::<SftpConnectParams>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpConnect { params: p, reply },
                    to_val,
                );
            }
        }
        "sftp.disconnect" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpDisconnect { id: p.id, reply },
                    unit_val,
                );
            }
        }
        "sftp.list" => {
            if let Some(p) = parse::<PathParam>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpList {
                        id: p.id,
                        path: p.path,
                        reply,
                    },
                    to_val,
                );
            }
        }
        "sftp.mkdir" => {
            if let Some(p) = parse::<PathParam>(&req.params, &id, out_tx) {
                let op = SftpSimpleOp::Mkdir {
                    id: p.id,
                    path: p.path,
                };
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpOp { op, reply },
                    unit_val,
                );
            }
        }
        "sftp.rename" => {
            if let Some(p) = parse::<RenameParam>(&req.params, &id, out_tx) {
                let op = SftpSimpleOp::Rename {
                    id: p.id,
                    old_path: p.old_path,
                    new_path: p.new_path,
                };
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpOp { op, reply },
                    unit_val,
                );
            }
        }
        "sftp.remove" => {
            if let Some(p) = parse::<RemoveParam>(&req.params, &id, out_tx) {
                let op = SftpSimpleOp::Remove {
                    id: p.id,
                    path: p.path,
                    is_dir: p.is_dir,
                };
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpOp { op, reply },
                    unit_val,
                );
            }
        }
        "sftp.chmod" => {
            if let Some(p) = parse::<ChmodParam>(&req.params, &id, out_tx) {
                let op = SftpSimpleOp::Chmod {
                    id: p.id,
                    path: p.path,
                    mode: p.mode,
                };
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpOp { op, reply },
                    unit_val,
                );
            }
        }
        "sftp.upload" => {
            if let Some(p) = parse::<TransferParams>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpUpload { params: p, reply },
                    to_val,
                );
            }
        }
        "sftp.download" => {
            if let Some(p) = parse::<TransferParams>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpDownload { params: p, reply },
                    to_val,
                );
            }
        }
        "sftp.transfer" => {
            if let Some(p) = parse::<SftpTransferParams>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpTransfer { params: p, reply },
                    to_val,
                );
            }
        }
        "sftp.cancel" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::SftpCancel { id: p.id, reply },
                    unit_val,
                );
            }
        }
        "tunnel.start" => {
            if let Some(p) = parse::<TunnelStartParams>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::TunnelStart { params: p, reply },
                    to_val,
                );
            }
        }
        "tunnel.stop" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::TunnelStop { id: p.id, reply },
                    unit_val,
                );
            }
        }
        "tunnel.list" => {
            send_typed(
                core,
                out_tx,
                id,
                move |reply| CoreCommand::TunnelList { reply },
                |v: Vec<TunnelInfo>| json!({"tunnels": v}),
            );
        }
        "stats.start" => {
            if let Some(p) = parse::<StatsStartParam>(&req.params, &id, out_tx) {
                let iv = p.interval_secs;
                let sid = p.id;
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::StatsStart {
                        id: sid,
                        interval_secs: iv,
                        reply,
                    },
                    unit_val,
                );
            }
        }
        "stats.now" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::StatsNow { id: p.id, reply },
                    to_val,
                );
            }
        }
        "stats.stop" => {
            if let Some(p) = parse::<IdParam>(&req.params, &id, out_tx) {
                let sid = p.id;
                send_typed(
                    core,
                    out_tx,
                    id,
                    move |reply| CoreCommand::StatsStop { id: sid, reply },
                    unit_val,
                );
            }
        }
        other => send_text(
            out_tx,
            jsonrpc::error_response(
                id,
                jsonrpc::METHOD_NOT_FOUND,
                &format!("unknown method: {other}"),
            ),
        ),
    }
}

fn parse<T: DeserializeOwned>(
    v: &Value,
    id: &Option<Value>,
    out_tx: &mpsc::UnboundedSender<Message>,
) -> Option<T> {
    match serde_json::from_value(v.clone()) {
        Ok(p) => Some(p),
        Err(e) => {
            send_text(
                out_tx,
                jsonrpc::error_response(
                    id.clone(),
                    jsonrpc::INVALID_PARAMS,
                    &format!("invalid params: {e}"),
                ),
            );
            None
        }
    }
}

fn send_typed<T, F>(
    core: &CoreHandle,
    out_tx: &mpsc::UnboundedSender<Message>,
    id: Option<Value>,
    make: F,
    wrap: fn(T) -> Value,
) where
    T: Send + 'static,
    F: FnOnce(oneshot::Sender<Result<T, String>>) -> CoreCommand + Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    if core.try_send(make(tx)).is_err() {
        send_text(
            out_tx,
            jsonrpc::error_response(id, jsonrpc::SESSION_ERROR, "核心已关闭"),
        );
        return;
    }
    let out = out_tx.clone();
    tokio::spawn(async move {
        match rx.await {
            Ok(Ok(v)) => send_text(&out, jsonrpc::ok_response(id, wrap(v))),
            Ok(Err(e)) => send_text(
                &out,
                jsonrpc::error_response(id, jsonrpc::SESSION_ERROR, &e),
            ),
            Err(_) => send_text(
                &out,
                jsonrpc::error_response(id, jsonrpc::SESSION_ERROR, "核心响应中断"),
            ),
        }
    });
}

fn spawn_task<F>(out_tx: &mpsc::UnboundedSender<Message>, id: Option<Value>, fut: F)
where
    F: std::future::Future<Output = Result<Value, String>> + Send + 'static,
{
    let out = out_tx.clone();
    tokio::spawn(async move {
        match fut.await {
            Ok(v) => send_text(&out, jsonrpc::ok_response(id, v)),
            Err(e) => send_text(
                &out,
                jsonrpc::error_response(id, jsonrpc::SESSION_ERROR, &e),
            ),
        }
    });
}

fn to_val<T: Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

fn unit_val(_: ()) -> Value {
    json!({})
}

fn ok_empty(out_tx: &mpsc::UnboundedSender<Message>, id: Option<Value>) {
    send_text(out_tx, jsonrpc::ok_response(id, json!({})));
}

fn send_text(out_tx: &mpsc::UnboundedSender<Message>, text: String) {
    let _ = out_tx.send(Message::Text(text.into()));
}
