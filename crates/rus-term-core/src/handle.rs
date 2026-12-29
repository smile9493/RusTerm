use std::sync::Arc;
use std::thread::JoinHandle as ThreadHandle;

use tokio::runtime::{Builder, Handle as RuntimeHandle};
use tokio::sync::{mpsc, oneshot};

use crate::context::CoreContext;
use crate::types::{
    AuthReply, ConnectionInfo, ConnectionParams, CoreCommand, CoreEvent, ExecResult, PtyInfo,
    PtyOpenParams,
};

struct OwnedLoop {
    cmd_tx: mpsc::UnboundedSender<CoreCommand>,
    thread: std::sync::Mutex<Option<ThreadHandle<()>>>,
}

impl Drop for OwnedLoop {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(CoreCommand::Shutdown);
        if let Ok(mut guard) = self.thread.lock()
            && let Some(h) = guard.take()
        {
            let _ = h.join();
        }
    }
}

/// 进程内核心句柄：前台通过 channel 下发 `CoreCommand`、接收 `CoreEvent`，永不阻塞 UI 线程。
#[derive(Clone)]
pub struct CoreHandle {
    cmd_tx: mpsc::UnboundedSender<CoreCommand>,
    rt_handle: Option<RuntimeHandle>,
    _owned: Option<Arc<OwnedLoop>>,
}

impl CoreHandle {
    /// 自建后台 Tokio runtime（供 GPUI 主进程直接调用；Drop 最后一个句柄自动回收）。
    pub fn spawn() -> anyhow::Result<(Self, mpsc::UnboundedReceiver<CoreEvent>)> {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let ctx = CoreContext::new(event_tx);
        let (rt_tx, rt_rx) = std::sync::mpsc::channel::<RuntimeHandle>();
        let thread = std::thread::Builder::new()
            .name("rus-term-core".into())
            .spawn(move || {
                let Ok(rt) = Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("rus-term-core-worker")
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let _ = rt_tx.send(rt.handle().clone());
                rt.block_on(run_command_loop(ctx, cmd_rx));
            })?;
        let rt_handle = rt_rx.recv().ok();
        let handle = Self {
            cmd_tx: cmd_tx.clone(),
            rt_handle,
            _owned: Some(Arc::new(OwnedLoop {
                cmd_tx,
                thread: std::sync::Mutex::new(Some(thread)),
            })),
        };
        Ok((handle, event_rx))
    }

    /// 在已有 Tokio runtime 上启动核心命令循环（供测试与并存期 engine WS 薄壳使用）。
    pub fn with_runtime(rt: RuntimeHandle) -> (Self, mpsc::UnboundedReceiver<CoreEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let ctx = CoreContext::new(event_tx);
        rt.spawn(run_command_loop(ctx, cmd_rx));
        (
            Self {
                cmd_tx,
                rt_handle: Some(rt),
                _owned: None,
            },
            event_rx,
        )
    }

    /// 核心后台 Tokio runtime 句柄（供前台把 scrypt 等重 CPU 工作放到 `spawn_blocking` 执行）。
    pub fn runtime_handle(&self) -> Option<RuntimeHandle> {
        self.rt_handle.clone()
    }

    pub fn command_sender(&self) -> mpsc::UnboundedSender<CoreCommand> {
        self.cmd_tx.clone()
    }

    pub fn try_send(&self, cmd: CoreCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|e| format!("core loop closed: {e}"))
    }

    pub async fn connection_open(
        &self,
        params: ConnectionParams,
    ) -> Result<ConnectionInfo, String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::ConnectionOpen { params, reply: tx })?;
        await_reply(rx).await
    }

    pub fn connection_close(&self, connection_id: impl Into<String>) -> Result<(), String> {
        self.send(CoreCommand::ConnectionClose {
            connection_id: connection_id.into(),
        })
    }

    pub async fn pty_open(
        &self,
        session_id: impl Into<String>,
        params: PtyOpenParams,
    ) -> Result<PtyInfo, String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::PtyOpen {
            session_id: session_id.into(),
            params,
            reply: tx,
        })?;
        await_reply(rx).await
    }

    pub fn pty_write(&self, session_id: &str, data: impl Into<Vec<u8>>) -> Result<(), String> {
        self.send(CoreCommand::PtyWrite {
            session_id: session_id.to_string(),
            data: data.into(),
        })
    }

    pub fn pty_resize(&self, session_id: &str, cols: u32, rows: u32) -> Result<(), String> {
        self.send(CoreCommand::PtyResize {
            session_id: session_id.to_string(),
            cols,
            rows,
        })
    }

    pub fn pty_close(&self, session_id: &str) -> Result<(), String> {
        self.send(CoreCommand::PtyClose {
            session_id: session_id.to_string(),
        })
    }

    pub async fn sftp_connect(
        &self,
        params: crate::sftp::SftpConnectParams,
    ) -> Result<crate::sftp::SftpConnectResult, String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::SftpConnect { params, reply: tx })?;
        await_reply(rx).await
    }

    pub async fn sftp_disconnect(&self, id: &str) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::SftpDisconnect {
            id: id.to_string(),
            reply: tx,
        })?;
        await_reply(rx).await
    }

    pub async fn sftp_list(
        &self,
        id: &str,
        path: &str,
    ) -> Result<crate::sftp::SftpListResult, String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::SftpList {
            id: id.to_string(),
            path: path.to_string(),
            reply: tx,
        })?;
        await_reply(rx).await
    }

    pub async fn exec(
        &self,
        id: &str,
        command: &str,
        timeout_secs: u64,
    ) -> Result<ExecResult, String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::Exec {
            id: id.to_string(),
            command: command.to_string(),
            timeout_secs,
            reply: tx,
        })?;
        await_reply(rx).await
    }

    pub async fn respond_hostkey(
        &self,
        prompt_id: &str,
        accept: bool,
        remember: bool,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::RespondHostKey {
            prompt_id: prompt_id.to_string(),
            accept,
            remember,
            reply: tx,
        })?;
        await_reply(rx).await
    }

    pub async fn respond_auth(
        &self,
        prompt_id: &str,
        reply_to_auth: AuthReply,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.send(CoreCommand::RespondAuth {
            prompt_id: prompt_id.to_string(),
            reply_to_auth,
            reply: tx,
        })?;
        await_reply(rx).await
    }

    pub fn shutdown(self) {
        self.cmd_tx.send(CoreCommand::Shutdown).ok();
    }

    fn send(&self, cmd: CoreCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "核心后台任务已退出".to_string())
    }
}

async fn await_reply<T>(rx: oneshot::Receiver<Result<T, String>>) -> Result<T, String> {
    rx.await.map_err(|_| "核心响应通道已关闭".to_string())?
}

async fn run_command_loop(ctx: Arc<CoreContext>, mut cmd_rx: mpsc::UnboundedReceiver<CoreCommand>) {
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            CoreCommand::Shutdown => {
                ctx.shutdown().await;
                break;
            }
            // 写入、缩放与交互认证回复必须在循环内顺序执行，避免 spawn 竞争导致 PTY 字节乱序。
            cmd @ (CoreCommand::PtyWrite { .. }
            | CoreCommand::PtyResize { .. }
            | CoreCommand::RespondHostKey { .. }
            | CoreCommand::RespondAuth { .. }) => {
                crate::commands::dispatch(&ctx, cmd).await;
            }
            other => {
                let ctx2 = Arc::clone(&ctx);
                tokio::spawn(async move {
                    crate::commands::dispatch(&ctx2, other).await;
                });
            }
        }
    }
}
