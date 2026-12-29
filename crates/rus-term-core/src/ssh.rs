use std::path::PathBuf;
use std::sync::Arc;

use russh::client;

use crate::auth::{self, AuthParams};
use crate::handler::{Prompter, SessionHandler};
use crate::proxy_cmd::proxy_command_stream;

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
    if use_ssh_config && let Ok(cfg) = russh_config::parse_home(host_input) {
        return TargetSpec {
            host: cfg.host().to_string(),
            port: port.unwrap_or(cfg.port()),
            username: username
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| cfg.user()),
            identity_files: cfg.host_config.identity_file.clone().unwrap_or_default(),
            strict_host_key: cfg.host_config.strict_host_key_checking.unwrap_or(true),
            known_hosts_path: cfg.host_config.user_known_hosts_file.clone(),
            proxy_jump: cfg.host_config.proxy_jump.clone(),
            proxy_command: cfg.host_config.proxy_command.clone(),
        };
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

fn parse_hop_item(item: &str) -> (Option<String>, String, Option<u16>) {
    let (u, host_part) = match item.rsplit_once('@') {
        Some((user, rest)) => (Some(user.to_string()), rest),
        None => (None, item),
    };
    let (host_only, port) = if host_part.starts_with('[') {
        match host_part.split_once("]:") {
            Some((h, p)) => (h.trim_start_matches('[').to_string(), p.parse::<u16>().ok()),
            None => (host_part.to_string(), None),
        }
    } else {
        match host_part.rsplit_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), p.parse::<u16>().ok()),
            _ => (host_part.to_string(), None),
        }
    };
    (u, host_only, port)
}

fn expand_hops(spec: &TargetSpec, depth: u8) -> Result<Vec<TargetSpec>, String> {
    if depth > 6 {
        return Err("ProxyJump 层级过深（可能循环配置）".into());
    }
    let Some(jumps) = &spec.proxy_jump else {
        return Ok(vec![spec.clone()]);
    };
    let mut out = Vec::new();
    for item in jumps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (u, host_only, port) = parse_hop_item(item);
        let hop_spec = resolve_target(&host_only, port, u.as_deref(), true);
        out.extend(expand_hops(&hop_spec, depth + 1)?);
    }
    out.push(TargetSpec {
        proxy_jump: None,
        ..spec.clone()
    });
    Ok(out)
}

pub struct Established {
    pub handle: client::Handle<SessionHandler>,
    pub upstream: Vec<client::Handle<SessionHandler>>,
    pub remote_forwards: crate::tunnels::ForwardTable,
}

pub type DisconnectNotify = Arc<dyn Fn(&str) + Send + Sync>;

pub struct HopContext<'a> {
    pub session_id: &'a str,
    pub prompter: &'a Prompter,
    pub remote_forwards: crate::tunnels::ForwardTable,
    pub disconnect_notify: Option<DisconnectNotify>,
}

fn make_handler(
    spec: &TargetSpec,
    prompter: &Prompter,
    remote_forwards: crate::tunnels::ForwardTable,
    disconnect_notify: Option<DisconnectNotify>,
) -> SessionHandler {
    SessionHandler {
        prompter: prompter.clone(),
        host: spec.host.clone(),
        port: spec.port,
        strict_host_key: spec.strict_host_key,
        known_hosts_path: spec.known_hosts_path.clone(),
        remote_forwards,
        disconnect_notify,
    }
}

fn base_config() -> Arc<client::Config> {
    let mut config = client::Config::default();
    config.inactivity_timeout = None;
    Arc::new(config)
}

async fn connect_hop_transport(
    hop: &TargetSpec,
    upstream: &[client::Handle<SessionHandler>],
    handler: SessionHandler,
) -> Result<client::Handle<SessionHandler>, String> {
    if let Some(cmd) = &hop.proxy_command {
        let stream = proxy_command_stream(cmd, &hop.username, &hop.host, hop.port).await?;
        client::connect_stream(base_config(), stream, handler)
            .await
            .map_err(|e| format!("ProxyCommand 连接失败 {}: {e}", hop.host))
    } else if let Some(prev) = upstream.last() {
        let ch = prev
            .channel_open_direct_tcpip(hop.host.as_str(), hop.port as u32, "127.0.0.1", 0)
            .await
            .map_err(|e| format!("经跳板 direct-tcpip 失败 {}:{}: {e}", hop.host, hop.port))?;
        client::connect_stream(base_config(), ch.into_stream(), handler)
            .await
            .map_err(|e| format!("经跳板 SSH 握手失败 {}: {e}", hop.host))
    } else {
        client::connect(base_config(), (hop.host.as_str(), hop.port), handler)
            .await
            .map_err(|e| format!("connect {}:{} failed: {e}", hop.host, hop.port))
    }
}

async fn login_hop<H: russh::client::Handler>(
    handle: &mut client::Handle<H>,
    spec: &TargetSpec,
    auth: Option<&AuthParams>,
    prompter: &Prompter,
) -> Result<(), String> {
    if spec.username.is_empty() {
        return Err(format!("{} 缺少用户名", spec.host));
    }
    auth::authenticate(handle, &spec.username, auth, &spec.identity_files, prompter).await
}

/// 建立到目标机的会话连接，按配置自动串接 ProxyJump 跳板链或 ProxyCommand。
pub async fn establish(
    spec: &TargetSpec,
    auth: Option<&AuthParams>,
    ctx: &HopContext<'_>,
) -> Result<Established, String> {
    let hops = expand_hops(spec, 0)?;
    let total = hops.len();
    if total == 0 {
        return Err("无目标主机".into());
    }
    let mut upstream: Vec<client::Handle<SessionHandler>> = Vec::new();
    for (idx, hop) in hops[..total - 1].iter().enumerate() {
        let handler = make_handler(hop, ctx.prompter, ctx.remote_forwards.clone(), None);
        let mut handle = connect_hop_transport(hop, &upstream, handler).await?;
        let hop_prompter = Prompter {
            session_id: format!("{}:hop{idx}", ctx.session_id),
            ..ctx.prompter.clone()
        };
        login_hop(&mut handle, hop, None, &hop_prompter).await?;
        upstream.push(handle);
    }

    let last = &hops[total - 1];
    let handler = make_handler(
        last,
        ctx.prompter,
        ctx.remote_forwards.clone(),
        ctx.disconnect_notify.clone(),
    );
    let mut handle = connect_hop_transport(last, &upstream, handler).await?;
    login_hop(&mut handle, last, auth, ctx.prompter).await?;

    Ok(Established {
        handle,
        upstream,
        remote_forwards: ctx.remote_forwards.clone(),
    })
}
