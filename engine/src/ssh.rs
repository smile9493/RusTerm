use std::path::PathBuf;
use std::sync::Arc;

use russh::client;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::auth::{self, AuthParams};
use crate::handler::{HostKeyWaiters, KbdWaiters, PassWaiters, Prompter, SessionHandler};

#[derive(Debug, Clone)]
pub struct TargetSpec {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub identity_files: Vec<PathBuf>,
    pub strict_host_key: bool,
    pub known_hosts_path: Option<PathBuf>,
    pub proxy_jump: Option<String>,
    pub proxy_command: Option<String>,
}

/// 用 russh-config 读取本机 ~/.ssh/config 解析别名，再用显式传入的参数覆盖。
pub fn resolve_target(
    host_input: &str,
    port: Option<u16>,
    username: Option<&str>,
    use_ssh_config: bool,
) -> TargetSpec {
    if use_ssh_config {
        if let Ok(cfg) = russh_config::parse_home(host_input) {
            let host = cfg.host().to_string();
            let port = port.unwrap_or(cfg.port());
            let username = username
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| cfg.user());
            return TargetSpec {
                host,
                port,
                username,
                identity_files: cfg.host_config.identity_file.clone().unwrap_or_default(),
                strict_host_key: cfg.host_config.strict_host_key_checking.unwrap_or(true),
                known_hosts_path: cfg.host_config.user_known_hosts_file.clone(),
                proxy_jump: cfg.host_config.proxy_jump.clone(),
                proxy_command: cfg.host_config.proxy_command.clone(),
            };
        }
    }

    TargetSpec {
        host: host_input.to_string(),
        port: port.unwrap_or(22),
        username: username.unwrap_or("").to_string(),
        identity_files: Vec::new(),
        strict_host_key: true,
        known_hosts_path: None,
        proxy_jump: None,
        proxy_command: None,
    }
}

/// 把逗号分隔的 ProxyJump 链按顺序展平成多跳列表（兼容跳板自身再写 ProxyJump）。
fn expand_hops(spec: &TargetSpec, depth: u8) -> Result<Vec<TargetSpec>, String> {
    if depth > 6 {
        return Err("ProxyJump 层级过深（可能循环配置）".into());
    }
    let Some(jumps) = &spec.proxy_jump else {
        return Ok(vec![spec.clone()]);
    };
    let mut out = Vec::new();
    for item in jumps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (u, host_part) = match item.rsplit_once('@') {
            Some((user, rest)) => (Some(user), rest),
            None => (None, item),
        };
        let (host_only, port) = if host_part.starts_with('[') {
            match host_part.split_once("]:") {
                Some((h, p)) => (h.trim_start_matches('[').to_string(), p.parse::<u16>().ok()),
                None => (host_part.to_string(), None),
            }
        } else {
            match host_part.rsplit_once(':') {
                Some((h, p)) if p.parse::<u16>().is_ok() => {
                    (h.to_string(), p.parse::<u16>().ok())
                }
                Some((h, _)) => (h.to_string(), None),
                None => (host_part.to_string(), None),
            }
        };
        let hop_spec = resolve_target(&host_only, port, u, true);
        out.extend(expand_hops(&hop_spec, depth + 1)?);
    }
    out.push(TargetSpec { proxy_jump: None, ..spec.clone() });
    Ok(out)
}

fn make_handler(
    spec: &TargetSpec,
    session_id: &str,
    out_tx: &mpsc::UnboundedSender<Message>,
    hostkey_waiters: &HostKeyWaiters,
    kbd_waiters: &KbdWaiters,
    pass_waiters: &PassWaiters,
    remote_forwards: crate::tunnels::ForwardTable,
) -> SessionHandler {
    SessionHandler {
        prompter: Prompter {
            session_id: session_id.to_string(),
            out_tx: out_tx.clone(),
            hostkey_waiters: hostkey_waiters.clone(),
            kbd_waiters: kbd_waiters.clone(),
            pass_waiters: pass_waiters.clone(),
        },
        host: spec.host.clone(),
        port: spec.port,
        strict_host_key: spec.strict_host_key,
        known_hosts_path: spec.known_hosts_path.clone(),
        remote_forwards,
    }
}

fn base_config() -> Arc<client::Config> {
    let mut config = client::Config::default();
    config.inactivity_timeout = None;
    Arc::new(config)
}

fn prompter_for(
    session_id: &str,
    out_tx: &mpsc::UnboundedSender<Message>,
    hostkey_waiters: &HostKeyWaiters,
    kbd_waiters: &KbdWaiters,
    pass_waiters: &PassWaiters,
) -> Prompter {
    Prompter {
        session_id: session_id.to_string(),
        out_tx: out_tx.clone(),
        hostkey_waiters: hostkey_waiters.clone(),
        kbd_waiters: kbd_waiters.clone(),
        pass_waiters: pass_waiters.clone(),
    }
}

/// 登录单跳：认证方式 None = 自动（agent → IdentityFile → 键盘交互）
async fn login_hop<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    spec: &TargetSpec,
    auth: Option<&AuthParams>,
    prompter: &Prompter,
) -> Result<(), String> {
    if spec.username.is_empty() {
        return Err(format!("{} 缺少用户名", spec.host));
    }
    let identity_files = if spec.identity_files.is_empty() {
        Vec::new()
    } else {
        spec.identity_files.clone()
    };
    auth::authenticate(handle, &spec.username, auth, &identity_files, prompter).await
}

pub struct Established {
    pub handle: client::Handle<SessionHandler>,
    /// 上游跳板会话句柄，必须在会话存活期间保留，drop 会断开隧道
    pub upstream: Vec<client::Handle<SessionHandler>>,
    /// 远端 tcpip_forward / streamlocal_forward 的回调目标映射
    pub remote_forwards: crate::tunnels::ForwardTable,
}

/// 建立到目标机的会话连接，按配置自动串接 ProxyJump 跳板链或 ProxyCommand。
pub async fn establish(
    spec: &TargetSpec,
    auth: Option<&AuthParams>,
    session_id: &str,
    out_tx: &mpsc::UnboundedSender<Message>,
    hostkey_waiters: &HostKeyWaiters,
    kbd_waiters: &KbdWaiters,
    pass_waiters: &PassWaiters,
) -> Result<Established, String> {
    let hops = expand_hops(spec, 0)?;
    let total = hops.len();
    if total == 0 {
        return Err("无目标主机".into());
    }

    let mut upstream: Vec<client::Handle<SessionHandler>> = Vec::new();
    let remote_forwards: crate::tunnels::ForwardTable =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));

    // 依次连接跳板（前 total-1 个元素）
    for (idx, hop) in hops[..total - 1].iter().enumerate() {
        let handler = make_handler(
            hop,
            session_id,
            out_tx,
            hostkey_waiters,
            kbd_waiters,
            pass_waiters,
            remote_forwards.clone(),
        );
        let mut handle = if let Some(cmd) = &hop.proxy_command {
            let stream = proxy_command_stream(cmd, &hop.username, &hop.host, hop.port).await?;
            client::connect_stream(base_config(), stream, handler)
                .await
                .map_err(|e| format!("ProxyCommand 跳板连接失败 {}: {e}", hop.host))?
        } else if upstream.is_empty() {
            client::connect(base_config(), (hop.host.as_str(), hop.port), handler)
                .await
                .map_err(|e| format!("ProxyJump 跳板连接失败 {}: {e}", hop.host))?
        } else {
            let prev = upstream.last().expect("upstream non-empty");
            let ch = prev
                .channel_open_direct_tcpip(hop.host.as_str(), hop.port as u32, "127.0.0.1", 0)
                .await
                .map_err(|e| format!("跳板 direct-tcpip 失败 {}:{}: {e}", hop.host, hop.port))?;
            client::connect_stream(base_config(), ch.into_stream(), handler)
                .await
                .map_err(|e| format!("经跳板 SSH 握手失败 {}: {e}", hop.host))?
        };

        let hop_prompter = prompter_for(
            &format!("{session_id}:hop{idx}"),
            out_tx,
            hostkey_waiters,
            kbd_waiters,
            pass_waiters,
        );
        login_hop(&mut handle, hop, None, &hop_prompter).await?;
        upstream.push(handle);
    }

    // 目标机
    let last = &hops[total - 1];
    let handler = make_handler(
        last,
        session_id,
        out_tx,
        hostkey_waiters,
        kbd_waiters,
        pass_waiters,
        remote_forwards.clone(),
    );
    let mut handle = if let Some(cmd) = &last.proxy_command {
        let stream = proxy_command_stream(cmd, &last.username, &last.host, last.port).await?;
        client::connect_stream(base_config(), stream, handler)
            .await
            .map_err(|e| format!("ProxyCommand 连接失败: {e}"))?
    } else if let Some(prev) = upstream.last() {
        let ch = prev
            .channel_open_direct_tcpip(last.host.as_str(), last.port as u32, "127.0.0.1", 0)
            .await
            .map_err(|e| format!("目标 direct-tcpip 通道失败 {}:{}: {e}", last.host, last.port))?;
        client::connect_stream(base_config(), ch.into_stream(), handler)
            .await
            .map_err(|e| format!("经跳板连接目标握手失败: {e}"))?
    } else {
        client::connect(base_config(), (last.host.as_str(), last.port), handler)
            .await
            .map_err(|e| format!("connect {}:{} failed: {e}", last.host, last.port))?
    };

    login_hop(&mut handle, last, auth, &prompter_for(session_id, out_tx, hostkey_waiters, kbd_waiters, pass_waiters)).await?;

    Ok(Established {
        handle,
        upstream,
        remote_forwards,
    })
}

/// ProxyCommand：`%h` `%p` `%u` 按参数展开后按空格分词（与 russh-config 一致，避免参数注入）
async fn proxy_command_stream(
    command: &str,
    username: &str,
    host: &str,
    port: u16,
) -> Result<russh_config::Stream, String> {
    if command.contains(['\n', '\r']) {
        return Err("ProxyCommand 含换行符，已拒绝".into());
    }
    let expanded: Vec<String> = command
        .split_whitespace()
        .map(|arg| {
            arg.replace("%h", host)
                .replace("%p", &port.to_string())
                .replace("%u", username)
                .replace("%%", "%")
        })
        .collect();
    let first = expanded.first().map(String::as_str).unwrap_or("");
    let rest: Vec<&str> = expanded.iter().skip(1).map(String::as_str).collect();
    if first.is_empty() {
        return Err("ProxyCommand 为空".into());
    }
    russh_config::Stream::proxy_command(first, &rest)
        .await
        .map_err(|e| format!("启动 ProxyCommand 失败: {e}"))
}
