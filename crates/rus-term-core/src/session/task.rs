use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use tokio::sync::mpsc;

use super::{Connection, SessionCmd, SessionHandle};
use crate::context::CoreContext;
use crate::types::{CoreEvent, PtyInfo, PtyOpenParams};

pub fn spawn_pty(
    ctx: &Arc<CoreContext>,
    session_id: &str,
    params: PtyOpenParams,
    conn: Arc<Connection>,
    implicit: bool,
    conn_id: String,
    target: String,
) -> impl std::future::Future<Output = Result<PtyInfo, String>> {
    let ctx = Arc::clone(ctx);
    let id = session_id.to_string();
    async move {
        let channel = open_pty_channel(&conn, &params.term, params.cols, params.rows).await;
        let channel = match channel {
            Ok(ch) => ch,
            Err(err) => {
                if implicit {
                    ctx.connections.lock().await.remove(&conn_id);
                }
                return Err(err);
            }
        };
        let channel_num = ctx.next_channel.fetch_add(1, Ordering::Relaxed);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let inserted = {
            let mut map = ctx.sessions.lock().await;
            if map.contains_key(&id) {
                false
            } else {
                map.insert(
                    id.clone(),
                    SessionHandle {
                        channel: channel_num,
                        cmd_tx,
                        connection_id: conn_id.clone(),
                    },
                );
                true
            }
        };
        if !inserted {
            let _ = channel.close().await;
            if implicit {
                ctx.connections.lock().await.remove(&conn_id);
            }
            return Err(format!("session id already exists: {id}"));
        }

        let info = PtyInfo {
            id: id.clone(),
            channel: channel_num,
            connection_id: conn_id,
            target,
        };
        tokio::spawn(session_task(
            Arc::clone(&ctx),
            id,
            channel_num,
            channel,
            conn,
            implicit,
            cmd_rx,
        ));
        Ok(info)
    }
}

async fn open_pty_channel(
    conn: &Arc<Connection>,
    term: &str,
    cols: u32,
    rows: u32,
) -> Result<russh::Channel<russh::client::Msg>, String> {
    let channel = conn
        .shared
        .handle
        .channel_open_session()
        .await
        .map_err(|err| format!("open session channel: {err}"))?;
    channel
        .request_pty(false, term, cols, rows, 0, 0, &[])
        .await
        .map_err(|err| format!("request pty: {err}"))?;
    channel
        .request_shell(true)
        .await
        .map_err(|err| format!("request shell: {err}"))?;
    Ok(channel)
}

async fn session_task(
    ctx: Arc<CoreContext>,
    id: String,
    channel_num: u32,
    mut channel: russh::Channel<russh::client::Msg>,
    conn: Arc<Connection>,
    implicit: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
) {
    let conn_id = conn.id.clone();
    let mut exit_code: Option<u32> = None;
    let mut clean_close = false;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(SessionCmd::Data(bytes)) => {
                    if let Err(err) = channel.data_bytes(bytes).await {
                        let _ = ctx.event_tx.send(CoreEvent::PtyError {
                            session_id: id.clone(),
                            message: format!("write failed: {err}"),
                        });
                        break;
                    }
                }
                Some(SessionCmd::Resize { cols, rows }) => {
                    if let Err(err) = channel.window_change(cols, rows, 0, 0).await {
                        tracing::debug!(session = %id, error = %err, "window_change failed");
                    }
                }
                Some(SessionCmd::Close) | None => {
                    clean_close = true;
                    let _ = channel.eof().await;
                    let _ = channel.close().await;
                    break;
                }
            },
            msg = channel.wait() => match msg {
                Some(russh::ChannelMsg::Data { data }) => {
                    let _ = ctx.event_tx.send(CoreEvent::PtyOutput {
                        session_id: id.clone(),
                        channel: channel_num,
                        data: Bytes::from(data.to_vec()),
                        stderr: false,
                    });
                }
                Some(russh::ChannelMsg::ExtendedData { data, ext }) => {
                    let _ = ctx.event_tx.send(CoreEvent::PtyOutput {
                        session_id: id.clone(),
                        channel: channel_num,
                        data: Bytes::from(data.to_vec()),
                        stderr: ext == 1,
                    });
                }
                Some(russh::ChannelMsg::ExitStatus { exit_status }) => {
                    exit_code = Some(exit_status);
                    clean_close = true;
                }
                Some(russh::ChannelMsg::Close) | None => break,
                Some(_) => {}
            },
        }
    }

    let _ = channel.close().await;
    ctx.sessions.lock().await.remove(&id);

    if implicit {
        let still_used = ctx
            .sessions
            .lock()
            .await
            .values()
            .any(|h| h.connection_id == conn.id);
        if !still_used {
            let strong = ctx
                .connections
                .lock()
                .await
                .get(&conn.id)
                .map(Arc::strong_count)
                .unwrap_or(0);
            if strong <= 2 {
                ctx.connections.lock().await.remove(&conn.id);
            }
        }
    }

    // 只有 PTY 传输意外关闭（非主动 Close、非收到 ExitStatus）才上报会话断线；
    // 普通 `exit` 仅触发 `PtyExit`，由视图层区分「shell 退出」与「SSH 断开」。
    let transport_closed = !clean_close && exit_code.is_none();
    if transport_closed {
        let reason = "transport closed".to_string();
        let _ = ctx.event_tx.send(CoreEvent::SessionDisconnected {
            session_id: id.clone(),
            reason: reason.clone(),
        });
        let intentional = ctx
            .intentional_disconnects
            .lock()
            .map(|s| s.contains(&conn_id))
            .unwrap_or(false);
        if !intentional && ctx.mark_disconnected_once(&conn_id) {
            let _ = ctx
                .event_tx
                .send(crate::types::CoreEvent::ConnectionDisconnected {
                    connection_id: conn_id,
                    reason,
                });
        }
    }
    let _ = ctx.event_tx.send(CoreEvent::PtyExit {
        session_id: id,
        code: exit_code,
    });
    drop(conn);
}
