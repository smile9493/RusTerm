use std::sync::Arc;

use crate::context::CoreContext;
use crate::types::{CoreCommand, CoreEvent};

pub async fn dispatch(ctx: &Arc<CoreContext>, cmd: CoreCommand) {
    match cmd {
        CoreCommand::ConnectionOpen { params, reply } => {
            let r = crate::session::open_connection(ctx, params)
                .await
                .inspect(|info| {
                    let _ = ctx.event_tx.send(CoreEvent::ConnectionOpened {
                        connection_id: info.connection_id.clone(),
                        target: info.target.clone(),
                    });
                });
            let _ = reply.send(r);
        }
        CoreCommand::ConnectionClose { connection_id } => {
            let _ = crate::session::close_connection(ctx, &connection_id).await;
        }
        CoreCommand::PtyOpen {
            session_id,
            params,
            reply,
        } => {
            let r = crate::session::open_pty(ctx, &session_id, params)
                .await
                .inspect(|info| {
                    let _ = ctx
                        .event_tx
                        .send(CoreEvent::PtyOpened { info: info.clone() });
                });
            let _ = reply.send(r);
        }
        CoreCommand::PtyWrite { session_id, data } => {
            let _ = crate::session::write_pty(ctx, &session_id, data).await;
        }
        CoreCommand::PtyResize {
            session_id,
            cols,
            rows,
        } => {
            let _ = crate::session::resize_pty(ctx, &session_id, cols, rows).await;
        }
        CoreCommand::PtyClose { session_id } => {
            let _ = crate::session::close_pty(ctx, &session_id).await;
        }
        CoreCommand::Exec {
            id,
            command,
            timeout_secs,
            reply,
        } => {
            let r = if let Ok(res) =
                crate::session::exec_for_session(ctx, &id, &command, timeout_secs).await
            {
                Ok(res)
            } else {
                crate::session::exec_for_connection(ctx, &id, &command, timeout_secs).await
            };
            let _ = reply.send(r);
        }
        CoreCommand::RespondHostKey {
            prompt_id,
            accept,
            remember,
            reply,
        } => {
            let _ = reply.send(
                crate::handler::respond_hostkey(&ctx.hostkey_waiters, &prompt_id, accept, remember)
                    .await,
            );
        }
        CoreCommand::RespondAuth {
            prompt_id,
            reply_to_auth,
            reply,
        } => {
            let _ = reply.send(
                crate::handler::respond_auth(
                    &ctx.kbd_waiters,
                    &ctx.pass_waiters,
                    &prompt_id,
                    reply_to_auth,
                )
                .await,
            );
        }
        CoreCommand::SftpConnect { params, reply } => {
            let _ = reply.send(crate::sftp::connect(ctx, params).await);
        }
        CoreCommand::SftpDisconnect { id, reply } => {
            let _ = reply.send(crate::sftp::disconnect(ctx, &id).await);
        }
        CoreCommand::SftpList { id, path, reply } => {
            let _ = reply.send(crate::sftp::list(ctx, &id, &path).await);
        }
        CoreCommand::SftpOp { op, reply } => {
            let _ = reply.send(crate::sftp::simple_op(ctx, op).await);
        }
        CoreCommand::SftpUpload { params, reply } => {
            let _ = reply.send(crate::sftp::upload(ctx, params).await);
        }
        CoreCommand::SftpDownload { params, reply } => {
            let _ = reply.send(crate::sftp::download(ctx, params).await);
        }
        CoreCommand::SftpTransfer { params, reply } => {
            let _ = reply.send(crate::sftp::transfer(ctx, params).await);
        }
        CoreCommand::SftpCancel { id, reply } => {
            let _ = reply.send(crate::sftp::cancel_transfer(ctx, &id).await);
        }
        CoreCommand::TunnelStart { params, reply } => {
            let _ = reply.send(crate::tunnels::start(ctx, params).await);
        }
        CoreCommand::TunnelStop { id, reply } => {
            let _ = reply.send(crate::tunnels::stop(ctx, &id).await);
        }
        CoreCommand::TunnelList { reply } => {
            let list = ctx
                .tunnels
                .lock()
                .await
                .values()
                .map(|h| h.info.clone())
                .collect();
            let _ = reply.send(Ok(list));
        }
        CoreCommand::StatsStart {
            id,
            interval_secs,
            reply,
        } => {
            let _ = reply.send(crate::stats::start_monitor(ctx, &id, interval_secs).await);
        }
        CoreCommand::StatsNow { id, reply } => {
            let _ = reply.send(crate::stats::sample_once(ctx, &id).await);
        }
        CoreCommand::StatsStop { id, reply } => {
            let _ = reply.send(crate::stats::stop_monitor(ctx, &id).await);
        }
        CoreCommand::Shutdown => {}
    }
}
