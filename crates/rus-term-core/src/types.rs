use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::auth::AuthParams;

pub type Reply<T> = oneshot::Sender<Result<T, String>>;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionParams {
    #[serde(default)]
    pub id: Option<String>,
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub auth: Option<AuthParams>,
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
    #[serde(default)]
    pub proxy_jump: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_keepalive() -> u64 {
    30
}
fn default_cols() -> u32 {
    80
}
fn default_rows() -> u32 {
    24
}
fn default_term() -> String {
    "xterm-256color".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyOpenParams {
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub auth: Option<AuthParams>,
    #[serde(default = "default_true")]
    pub use_ssh_config: bool,
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
    #[serde(default)]
    pub proxy_jump: Option<String>,
    #[serde(default = "default_cols")]
    pub cols: u32,
    #[serde(default = "default_rows")]
    pub rows: u32,
    #[serde(default = "default_term")]
    pub term: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    pub connection_id: String,
    pub id: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyInfo {
    pub id: String,
    pub channel: u32,
    pub connection_id: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<u32>,
}

#[derive(Debug, Clone)]
pub enum AuthReply {
    Kbd(Option<Vec<String>>),
    Passphrase(Option<String>),
}

#[derive(Debug)]
pub enum CoreCommand {
    ConnectionOpen {
        params: ConnectionParams,
        reply: Reply<ConnectionInfo>,
    },
    ConnectionClose {
        connection_id: String,
    },
    PtyOpen {
        session_id: String,
        params: PtyOpenParams,
        reply: Reply<PtyInfo>,
    },
    PtyWrite {
        session_id: String,
        data: Vec<u8>,
    },
    PtyResize {
        session_id: String,
        cols: u32,
        rows: u32,
    },
    PtyClose {
        session_id: String,
    },
    Exec {
        id: String,
        command: String,
        timeout_secs: u64,
        reply: Reply<ExecResult>,
    },
    RespondHostKey {
        prompt_id: String,
        accept: bool,
        remember: bool,
        reply: Reply<()>,
    },
    RespondAuth {
        prompt_id: String,
        reply_to_auth: AuthReply,
        reply: Reply<()>,
    },
    SftpConnect {
        params: crate::sftp::SftpConnectParams,
        reply: Reply<crate::sftp::SftpConnectResult>,
    },
    SftpDisconnect {
        id: String,
        reply: Reply<()>,
    },
    SftpList {
        id: String,
        path: String,
        reply: Reply<crate::sftp::SftpListResult>,
    },
    SftpOp {
        op: crate::sftp::SftpSimpleOp,
        reply: Reply<()>,
    },
    SftpUpload {
        params: crate::sftp::TransferParams,
        reply: Reply<crate::sftp::TransferStart>,
    },
    SftpDownload {
        params: crate::sftp::TransferParams,
        reply: Reply<crate::sftp::TransferStart>,
    },
    SftpTransfer {
        params: crate::sftp::SftpTransferParams,
        reply: Reply<crate::sftp::TransferStart>,
    },
    SftpCancel {
        id: String,
        reply: Reply<()>,
    },
    TunnelStart {
        params: crate::tunnels::TunnelStartParams,
        reply: Reply<crate::tunnels::TunnelInfo>,
    },
    TunnelStop {
        id: String,
        reply: Reply<()>,
    },
    TunnelList {
        reply: Reply<Vec<crate::tunnels::TunnelInfo>>,
    },
    StatsStart {
        id: String,
        interval_secs: u64,
        reply: Reply<()>,
    },
    StatsNow {
        id: String,
        reply: Reply<crate::stats::StatsSnapshot>,
    },
    StatsStop {
        id: String,
        reply: Reply<()>,
    },
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum CoreEvent {
    ConnectionOpened {
        connection_id: String,
        target: String,
    },
    ConnectionLatency {
        connection_id: String,
        rtt_ms: u64,
    },
    ConnectionDisconnected {
        connection_id: String,
        reason: String,
    },
    PtyOpened {
        info: PtyInfo,
    },
    PtyOutput {
        session_id: String,
        channel: u32,
        data: Bytes,
        stderr: bool,
    },
    PtyError {
        session_id: String,
        message: String,
    },
    PtyLatency {
        session_id: String,
        rtt_ms: u64,
    },
    SessionDisconnected {
        session_id: String,
        reason: String,
    },
    PtyExit {
        session_id: String,
        code: Option<u32>,
    },
    HostKeyPrompt {
        id: String,
        session_id: String,
        host: String,
        port: u16,
        fingerprint: String,
        algorithm: String,
        known: bool,
        changed: bool,
    },
    KbdPrompt {
        id: String,
        session_id: String,
        name: String,
        instructions: String,
        prompts: Vec<(String, bool)>,
    },
    PassphrasePrompt {
        id: String,
        session_id: String,
        prompt: String,
    },
    SftpProgress {
        id: String,
        direction: String,
        transferred: u64,
        total: u64,
    },
    SftpDone {
        id: String,
        ok: bool,
        bytes: Option<u64>,
        local_path: Option<String>,
        remote_path: Option<String>,
        sha256: Option<String>,
        direction: Option<String>,
        error: Option<String>,
    },
    TunnelOpened(crate::tunnels::TunnelInfo),
    TunnelState {
        id: String,
        state: String,
        error: Option<String>,
    },
    ServerStats(crate::stats::StatsSnapshot),
}
