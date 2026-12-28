//! 与旧版 `shared.ts` 兼容的连接配置与设置数据模型（不含口令字段）。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthKind {
    #[default]
    #[serde(rename = "password")]
    Password,
    #[serde(rename = "key")]
    Key,
    #[serde(rename = "agent")]
    Agent,
    #[serde(rename = "keyboard-interactive")]
    KeyboardInteractive,
    #[serde(rename = "auto")]
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TunnelKind {
    #[serde(rename = "local")]
    Local,
    #[serde(rename = "remote")]
    Remote,
    #[serde(rename = "dynamic")]
    Dynamic,
    #[serde(rename = "uds-local")]
    UdsLocal,
    #[serde(rename = "uds-remote")]
    UdsRemote,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelSpec {
    pub kind: TunnelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_socket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_socket: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TmuxMode {
    #[default]
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "create")]
    Create,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvLevel {
    #[serde(rename = "prod")]
    Prod,
    #[serde(rename = "staging")]
    Staging,
    #[serde(rename = "dev")]
    Dev,
}

/// 与 `connections.json` / `workspace.json` 兼容的非密连接描述。
/// 未知字段（如旧版凭据引用、密文字段）由存储层原始 JSON 合并保留，不进入内存模型。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default)]
    pub auth_kind: AuthKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_jump: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tunnels: Vec<TunnelSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_command: Option<String>,
    #[serde(default)]
    pub tmux_mode: TmuxMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_session: Option<String>,
    #[serde(default = "default_true")]
    pub tmux_mouse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_level: Option<EnvLevel>,
}

fn default_true() -> bool {
    true
}

pub const DEFAULT_TMUX_SESSION: &str = "rusterm";

pub fn sanitize_tmux_session_name(raw: Option<&str>) -> String {
    let trimmed = raw.unwrap_or("").trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if valid {
        trimmed.to_string()
    } else {
        DEFAULT_TMUX_SESSION.to_string()
    }
}

impl ConnectionProfile {
    /// 对齐 TS `sanitizeProfile`：去空白、校验端口/国家码/标签数并规范化 tmux 字段。
    pub fn sanitized(&self) -> Option<Self> {
        let name = self.name.trim().to_string();
        let host = self.host.trim().to_string();
        if name.is_empty() || host.is_empty() {
            return None;
        }
        let mut out = self.clone();
        out.name = name;
        out.host = host;
        out.id = non_empty(&self.id);
        out.port = self.port.filter(|p| *p > 0);
        out.username = non_empty(&self.username);
        out.private_key_path = non_empty(&self.private_key_path);
        out.proxy_jump = non_empty(&self.proxy_jump);
        out.group = non_empty(&self.group);
        out.startup_command = non_empty(&self.startup_command);
        out.tmux_session = non_empty(&self.tmux_session)
            .map(|s| sanitize_tmux_session_name(Some(&s)))
            .or_else(|| {
                (self.tmux_mode != TmuxMode::Off).then(|| sanitize_tmux_session_name(None))
            });
        out.country_code = self
            .country_code
            .as_deref()
            .map(str::trim)
            .filter(|s| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
            .map(|s| s.to_ascii_uppercase());
        let mut seen = BTreeSet::new();
        out.tags = self
            .tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && seen.insert(t.clone()))
            .take(8)
            .collect();
        Some(out)
    }

    /// 确定性非密标识：有 UUID 用 UUID，临时快速连接回退到 `host:port:user` 组合，供内存口令缓存命中。
    pub fn stable_id(&self) -> String {
        if let Some(id) = self.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return id.to_string();
        }
        format!(
            "anon:{}:{}:{}",
            self.host.trim(),
            self.port.unwrap_or(22),
            self.username.as_deref().unwrap_or("").trim()
        )
    }

    pub fn target_label(&self) -> String {
        let user = self
            .username
            .as_deref()
            .map(|u| format!("{u}@"))
            .unwrap_or_default();
        format!("{user}{}:{}", self.host, self.port.unwrap_or(22))
    }
}

fn non_empty(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn conn_key_for_profile(profile: &ConnectionProfile) -> String {
    if let Some(id) = &profile.id {
        return format!("id:{id}");
    }
    format!(
        "{}:{}:{}",
        profile.host,
        profile.port.unwrap_or(22),
        profile.username.as_deref().unwrap_or("")
    )
}

pub fn flag_emoji(country_code: Option<&str>) -> String {
    let Some(cc) = country_code else {
        return String::new();
    };
    let cc = cc.trim().to_ascii_uppercase();
    let bytes = cc.as_bytes();
    if bytes.len() != 2 || !bytes.iter().all(u8::is_ascii_uppercase) {
        return String::new();
    }
    let base = 0x1F1E6_u32;
    let first = char::from_u32(base + u32::from(bytes[0] - b'A')).unwrap_or(' ');
    let second = char::from_u32(base + u32::from(bytes[1] - b'A')).unwrap_or(' ');
    format!("{first}{second}")
}

pub fn profile_matches_filter(profile: &ConnectionProfile, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let mut hay = format!(
        "{} {} {} {}",
        profile.name,
        profile.host,
        profile.username.as_deref().unwrap_or(""),
        profile.country_code.as_deref().unwrap_or("")
    );
    if let Some(group) = &profile.group {
        hay.push(' ');
        hay.push_str(group);
    }
    for tag in &profile.tags {
        hay.push(' ');
        hay.push_str(tag);
    }
    hay.to_lowercase().contains(&q)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabTitleMode {
    #[default]
    #[serde(rename = "osc")]
    Osc,
    #[serde(rename = "profile")]
    Profile,
}

/// 标签默认标题优先级：手动名称 > 活动窗格 OSC 标题 > 连接名称；`tab_title_mode=profile` 时改为手动 > 连接名 > OSC。
pub fn resolve_tab_title(
    custom_title: Option<&str>,
    osc_title: Option<&str>,
    profile_name: &str,
    mode: TabTitleMode,
) -> String {
    resolve_tab_title_with_preference(
        custom_title,
        osc_title,
        profile_name,
        mode == TabTitleMode::Profile,
    )
}

/// 按设置决定默认标题：连接名优先或 OSC 优先（手动 customTitle 始终最高优先级）。
pub fn resolve_tab_title_with_preference(
    custom_title: Option<&str>,
    osc_title: Option<&str>,
    profile_name: &str,
    prefer_profile_name: bool,
) -> String {
    if let Some(c) = custom_title.map(str::trim).filter(|s| !s.is_empty()) {
        return c.to_string();
    }
    let osc = osc_title.map(str::trim).filter(|s| !s.is_empty());
    if prefer_profile_name {
        if profile_name.trim().is_empty() {
            return osc.unwrap_or("未命名").to_string();
        }
        return profile_name.trim().to_string();
    }
    osc.map(str::to_string)
        .unwrap_or_else(|| profile_name.trim().to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_true")]
    pub auto_reconnect: bool,
    #[serde(default)]
    pub tab_title_mode: TabTitleMode,
    #[serde(default = "default_true")]
    pub tab_group_tags: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_mode: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auto_reconnect: true,
            tab_title_mode: TabTitleMode::Osc,
            tab_group_tags: true,
            theme_mode: None,
        }
    }
}

pub fn new_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}
