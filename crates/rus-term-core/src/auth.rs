use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKey, PrivateKeyWithHashAlg, agent::client::AgentClient};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::handler::Prompter;

// ---------- 流装箱（兼容 NamedPipe / PageantStream / UnixStream） ----------

trait ReadWrite: AsyncRead + AsyncWrite {}
impl<T: AsyncRead + AsyncWrite + ?Sized> ReadWrite for T {}

struct BoxedStream(Box<dyn ReadWrite + Send + Unpin>);

impl AsyncRead for BoxedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for BoxedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut *self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.0).poll_shutdown(cx)
    }
}

// ---------- 认证参数 ----------

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AuthParams {
    password {
        password: String,
    },
    Key {
        #[serde(default)]
        private_key: Option<String>,
        #[serde(default)]
        private_key_path: Option<String>,
        #[serde(default)]
        passphrase: Option<String>,
    },
    Agent {
        #[serde(default)]
        fingerprint: Option<String>,
    },
    #[serde(rename = "keyboard-interactive")]
    KeyboardInteractive,
    #[serde(rename = "auto")]
    Auto,
}

// ---------- 认证入口 ----------

pub async fn authenticate<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    user: &str,
    auth: Option<&AuthParams>,
    identity_files: &[PathBuf],
    prompter: &Prompter,
) -> Result<(), String> {
    match auth {
        None | Some(AuthParams::Auto) => {
            authenticate_auto(handle, user, identity_files, prompter).await
        }
        Some(AuthParams::password { password }) => {
            let res = handle
                .authenticate_password(user.to_string(), password.clone())
                .await
                .map_err(|e| format!("口令认证失败: {e}"))?;
            if res.success() {
                Ok(())
            } else {
                Err("口令认证被拒绝".into())
            }
        }
        Some(AuthParams::Key {
            private_key,
            private_key_path,
            passphrase,
        }) => {
            let label = private_key_path
                .clone()
                .unwrap_or_else(|| "内联私钥".into());
            let key = load_key_with_prompt(
                private_key.as_deref(),
                private_key_path.as_deref(),
                passphrase.clone(),
                &label,
                prompter,
            )
            .await?;
            auth_key(handle, user, key).await
        }
        Some(AuthParams::Agent { fingerprint }) => {
            run_agent_auth(handle, user, fingerprint.clone()).await
        }
        Some(AuthParams::KeyboardInteractive) => run_kbd_auth(handle, user, prompter).await,
    }
}

async fn authenticate_auto<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    user: &str,
    identity_files: &[PathBuf],
    prompter: &Prompter,
) -> Result<(), String> {
    let mut last_err = String::from("无可用认证方式");

    if let Ok(mut agent) = connect_agent().await
        && let Ok(identities) = agent.request_identities().await
    {
        for id in &identities {
            if let Some(pk) = identity_pubkey(id) {
                match auth_with_agent_once(handle, user, pk.clone(), &mut agent).await {
                    Ok(true) => return Ok(()),
                    Ok(false) => last_err = "agent 认证被拒".into(),
                    Err(e) => last_err = e,
                }
            }
        }
    }

    let mut candidates: Vec<PathBuf> = identity_files.to_vec();
    if candidates.is_empty()
        && let Some(home) = dirs_home()
    {
        for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            candidates.push(home.join(".ssh").join(name));
        }
    }
    for path in candidates {
        if !path.exists() {
            continue;
        }
        let label = path.to_string_lossy().to_string();
        match load_key_with_prompt(None, Some(&label), None, &label, prompter).await {
            Ok(key) => match auth_key(handle, user, key).await {
                Ok(()) => return Ok(()),
                Err(e) => last_err = e,
            },
            Err(e) => last_err = e,
        }
    }

    match run_kbd_auth(handle, user, prompter).await {
        Ok(()) => Ok(()),
        Err(e) => Err(format!("{last_err}；键盘交互也失败: {e}")),
    }
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

async fn auth_key<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    user: &str,
    key: PrivateKey,
) -> Result<(), String> {
    let hash_alg = handle
        .best_supported_rsa_hash()
        .await
        .map_err(|e| format!("查询 RSA hash 失败: {e}"))?
        .flatten();
    let res = handle
        .authenticate_publickey(
            user.to_string(),
            PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
        )
        .await
        .map_err(|e| format!("公钥认证失败: {e}"))?;
    if res.success() {
        Ok(())
    } else {
        Err("公钥认证被拒绝".into())
    }
}

async fn load_key_with_prompt(
    pem: Option<&str>,
    path: Option<&str>,
    initial_pass: Option<String>,
    label: &str,
    prompter: &Prompter,
) -> Result<PrivateKey, String> {
    if let Some(p) = path
        && !PathBuf::from(p).exists()
    {
        return Err(format!("私钥文件不存在: {label}"));
    }
    let mut pass = initial_pass;
    for _ in 0..4 {
        let attempt = match (pem, path) {
            (Some(text), _) => keys::decode_secret_key(text, pass.as_deref()),
            (_, Some(p)) => keys::load_secret_key(p, pass.as_deref()),
            _ => return Err("key 认证需要 privateKey 或 privateKeyPath".into()),
        };
        match attempt {
            Ok(key) => return Ok(key),
            Err(_) => {
                pass = prompter
                    .ask_passphrase(&format!("输入私钥口令（{label}）"))
                    .await;
                if pass.is_none() {
                    return Err(format!("已取消输入私钥口令（{label}）"));
                }
            }
        }
    }
    Err(format!("私钥口令多次错误（{label}）"))
}

pub async fn run_kbd_auth<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    user: &str,
    prompter: &Prompter,
) -> Result<(), String> {
    let mut response = handle
        .authenticate_keyboard_interactive_start(user.to_string(), None::<String>)
        .await
        .map_err(|e| format!("keyboard-interactive 启动失败: {e}"))?;

    for _ in 0..8 {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(()),
            KeyboardInteractiveAuthResponse::Failure { .. } => {
                return Err("keyboard-interactive 认证被拒绝".into());
            }
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let pairs: Vec<(String, bool)> =
                    prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
                let answers = if pairs.is_empty() {
                    Some(Vec::new())
                } else {
                    prompter.ask_kbd(&name, &instructions, &pairs).await
                };
                let Some(answers) = answers else {
                    return Err("用户取消 2FA/键盘交互输入".into());
                };
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(|e| format!("keyboard-interactive 应答失败: {e}"))?;
            }
        }
    }
    Err("keyboard-interactive 轮次超限".into())
}

fn identity_pubkey(id: &russh::keys::agent::AgentIdentity) -> Option<russh::keys::PublicKey> {
    match id {
        russh::keys::agent::AgentIdentity::PublicKey { key, .. } => Some(key.clone()),
        _ => None,
    }
}

async fn connect_agent() -> Result<AgentClient<BoxedStream>, String> {
    #[cfg(unix)]
    {
        if let Ok(var) = std::env::var("SSH_AUTH_SOCK") {
            if let Ok(stream) = tokio::net::UnixStream::connect(var).await {
                return Ok(AgentClient::connect(BoxedStream(Box::new(stream))));
            }
        }
        return Err("未找到 SSH Agent（SSH_AUTH_SOCK 未设置或 socket 不可达）".into());
    }
    #[cfg(windows)]
    {
        // 1) Windows OpenSSH ssh-agent 服务（命名管道）
        if let Ok(stream) = openssh_pipe_connect().await {
            return Ok(AgentClient::connect(BoxedStream(Box::new(stream))));
        }
        // 2) Pageant（PuTTY）
        if let Ok(stream) = pageant::PageantStream::new().await {
            return Ok(AgentClient::connect(BoxedStream(Box::new(stream))));
        }
        Err("未找到 SSH Agent（Windows OpenSSH Agent 服务与 Pageant 均未响应）".into())
    }
}

#[cfg(windows)]
async fn openssh_pipe_connect() -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient>
{
    use tokio::net::windows::named_pipe::ClientOptions;
    const ERROR_PIPE_BUSY: i32 = 231;
    // 默认连接 Windows OpenSSH Agent 标准命名管道；自包含测试可通过环境变量指向临时 Agent 管道
    let pipe_name = std::env::var("RUS_TERM_AGENT_PIPE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".to_string());
    for _ in 0..20 {
        match ClientOptions::new().open(pipe_name.as_str()) {
            Ok(client) => return Ok(client),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        "openssh agent pipe busy",
    ))
}

async fn auth_with_agent_once<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    user: &str,
    pk: russh::keys::PublicKey,
    agent: &mut AgentClient<BoxedStream>,
) -> Result<bool, String> {
    let hash_alg = handle
        .best_supported_rsa_hash()
        .await
        .map_err(|e| format!("查询 RSA hash 失败: {e}"))?
        .flatten();
    let res = handle
        .authenticate_publickey_with(user.to_string(), pk, hash_alg, agent)
        .await
        .map_err(|e| format!("agent 签名失败: {e}"))?;
    Ok(res.success())
}

pub async fn run_agent_auth<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    user: &str,
    filter_fp: Option<String>,
) -> Result<(), String> {
    let mut agent = connect_agent().await?;
    let identities = agent.request_identities().await.map_err(|e| {
        format!("读取 agent 身份失败（请确认 OpenSSH Agent 服务或 Pageant 已启动）: {e}")
    })?;
    let mut tried = 0usize;
    for id in &identities {
        let Some(pk) = identity_pubkey(id) else {
            continue;
        };
        if let Some(want) = &filter_fp
            && key_fingerprint(&pk) != *want
        {
            continue;
        }
        tried += 1;
        if auth_with_agent_once(handle, user, pk, &mut agent).await? {
            return Ok(());
        }
    }
    if tried == 0 {
        return Err(match filter_fp {
            Some(fp) => format!("agent 中没有匹配指纹 {fp} 的密钥"),
            None => "agent 中没有可用公钥".into(),
        });
    }
    Err("agent 中的密钥均未被服务器接受".into())
}

fn key_fingerprint(key: &russh::keys::PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// SSH Agent 可用性探测结果（OpenSSH 命名管道与 Pageant 分别检测，供设置页展示）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    pub openssh_available: bool,
    pub pageant_available: bool,
    pub available: bool,
    pub identity_count: usize,
    pub fingerprints: Vec<String>,
    pub detail: String,
}

/// 探测 Windows OpenSSH ssh-agent 与 Pageant 是否响应，并列出已加载公钥指纹。
pub async fn probe_agent_status() -> AgentStatus {
    let mut fingerprints = Vec::new();
    let mut openssh_ok = false;
    #[cfg(windows)]
    if let Ok(stream) = openssh_pipe_connect().await {
        let mut client = AgentClient::connect(BoxedStream(Box::new(stream)));
        if let Ok(ids) = client.request_identities().await {
            openssh_ok = true;
            for id in &ids {
                if let Some(pk) = identity_pubkey(id) {
                    fingerprints.push(key_fingerprint(&pk));
                }
            }
        }
    }
    let mut pageant_ok = false;
    #[cfg(windows)]
    if let Ok(stream) = pageant::PageantStream::new().await {
        let mut client = AgentClient::connect(BoxedStream(Box::new(stream)));
        if let Ok(ids) = client.request_identities().await {
            pageant_ok = true;
            for id in &ids {
                if let Some(pk) = identity_pubkey(id)
                    && !fingerprints.contains(&key_fingerprint(&pk))
                {
                    fingerprints.push(key_fingerprint(&pk));
                }
            }
        }
    }
    #[cfg(unix)]
    if let Some(var) = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|v| !v.trim().is_empty())
        && let Ok(stream) = tokio::net::UnixStream::connect(var).await
    {
        let mut client = AgentClient::connect(BoxedStream(Box::new(stream)));
        if let Ok(ids) = client.request_identities().await {
            openssh_ok = true;
            for id in &ids {
                if let Some(pk) = identity_pubkey(id) {
                    fingerprints.push(key_fingerprint(&pk));
                }
            }
        }
    }
    let detail = if openssh_ok || pageant_ok {
        format!("Agent 可用（已加载 {} 个公钥）", fingerprints.len())
    } else {
        "未检测到可用的 OpenSSH Agent 服务或 Pageant".into()
    };
    AgentStatus {
        openssh_available: openssh_ok,
        pageant_available: pageant_ok,
        available: openssh_ok || pageant_ok,
        identity_count: fingerprints.len(),
        fingerprints,
        detail,
    }
}
