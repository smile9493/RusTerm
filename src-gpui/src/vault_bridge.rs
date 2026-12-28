//! 原生会话凭据解析桥：把 `StoredConnection` 的引用/路径/保管库条目解析为 `AuthParams` 与缓存秘密。

use std::path::{Path, PathBuf};

use rus_term_core::auth::AuthParams;
use rus_term_vault::{
    SecretSlot, decrypt_profile_secret, read_key_pem,
};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile};
use rus_term_view_logic::storage::StoredConnection;
use serde_json::Value;
use zeroize::Zeroizing;

/// 从保管库解析出的凭据材料（内存持有，不入日志）。
#[derive(Default)]
pub struct ResolvedSecrets {
    pub password: Option<Zeroizing<String>>,
    pub passphrase: Option<Zeroizing<String>>,
    pub key_pem: Option<String>,
}

pub fn stored_connection_for<'a>(
    connections: &'a [StoredConnection],
    profile: &ConnectionProfile,
) -> Option<&'a StoredConnection> {
    let pid = profile.id.as_deref()?;
    connections
        .iter()
        .find(|c| c.profile.id.as_deref() == Some(pid))
}

/// 统一解析连接所需的密码、私钥 PEM 与私钥口令。
/// 优先级：调用方传入密码 > 内存缓存密码 > 保管库 secretId > 内存 PEM（私钥时）> 私钥路径。
pub fn resolve_secrets(
    data_dir: &Path,
    connections: &[StoredConnection],
    profile: &ConnectionProfile,
    runtime_passphrase: Option<&str>,
    unlocked: bool,
) -> ResolvedSecrets {
    let raw = stored_connection_for(connections, profile).map(|s| s.raw_object());
    let mut out = ResolvedSecrets::default();
    if unlocked && let Some(raw) = raw {
        out.password = decrypt_profile_secret(data_dir, raw, SecretSlot::Password);
        out.passphrase = decrypt_profile_secret(data_dir, raw, SecretSlot::Passphrase);
    }
    if out.passphrase.is_none() {
        out.passphrase = runtime_passphrase.map(|s| Zeroizing::new(s.to_string()));
    }
    if unlocked {
        if let Some(raw) = raw
            && let Some(kid) = raw
                .get("privateKeyId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            out.key_pem =
                read_key_pem(data_dir, kid, out.passphrase.as_deref().map(|s| s.as_str())).ok();
        }
        if out.key_pem.is_none() {
            out.key_pem = pem_from_key_path(profile.private_key_path.as_deref());
        }
    }
    out
}

pub fn pem_from_key_path(path: Option<&str>) -> Option<String> {
    let p = expand_home(path?)?;
    let text = std::fs::read_to_string(p).ok()?;
    Some(text)
}

pub fn expand_home(path: &str) -> Option<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        return std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(rest));
    }
    Some(PathBuf::from(path))
}

/// 构造传给 rus-term-core 的 AuthParams；`password_override` 来自运行时内存缓存。
pub fn auth_params_with_vault(
    profile: &ConnectionProfile,
    password_override: Option<&str>,
    resolved: &ResolvedSecrets,
) -> AuthParams {
    let pass = password_override
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| resolved.password.as_ref().map(|s| s.to_string()));
    let pem = resolved.key_pem.clone();
    let path = resolved
        .key_pem
        .is_none()
        .then(|| profile.private_key_path.clone())
        .flatten()
        .filter(|p| expand_home(p).is_some_and(|pb| pb.exists()))
        .and_then(|p| expand_home(&p).map(|pb| pb.to_string_lossy().into_owned()));
    let pass_opt = resolved.passphrase.as_ref().map(|s| s.to_string());
    match profile.auth_kind {
        AuthKind::Password => match pass {
            Some(p) => AuthParams::password { password: p },
            None => AuthParams::Auto,
        },
        AuthKind::Key => {
            if pem.is_some() || path.is_some() {
                AuthParams::Key {
                    private_key: pem,
                    private_key_path: path,
                    passphrase: pass_opt,
                }
            } else if let Some(p) = pass {
                AuthParams::password { password: p }
            } else {
                AuthParams::Agent { fingerprint: None }
            }
        }
        AuthKind::Agent => AuthParams::Agent { fingerprint: None },
        AuthKind::KeyboardInteractive => AuthParams::KeyboardInteractive,
        AuthKind::Auto => {
            if pem.is_some() || path.is_some() {
                AuthParams::Key {
                    private_key: pem,
                    private_key_path: path,
                    passphrase: pass_opt,
                }
            } else if let Some(p) = pass {
                AuthParams::password { password: p }
            } else {
                AuthParams::Auto
            }
        }
    }
}

/// 连接是否已具备可用秘密或凭据（避免弹窗反复索要密码）。
pub fn profile_has_resolved_auth(
    data_dir: &Path,
    connections: &[StoredConnection],
    profile: &ConnectionProfile,
    runtime_pass: Option<&str>,
    unlocked: bool,
) -> bool {
    if profile.auth_kind == AuthKind::Agent || profile.auth_kind == AuthKind::KeyboardInteractive {
        return true;
    }
    if profile.auth_kind == AuthKind::Key || profile.auth_kind == AuthKind::Auto {
        if profile
            .private_key_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            return true;
        }
        if unlocked
            && let Some(sc) = stored_connection_for(connections, profile)
            && sc.raw_field("privateKeyId").is_some()
        {
            return true;
        }
    }
    runtime_pass.is_some_and(|s| !s.is_empty())
        || (unlocked
            && stored_connection_for(connections, profile)
                .and_then(|sc| {
                    decrypt_profile_secret(data_dir, sc.raw_object(), SecretSlot::Password)
                })
                .is_some_and(|s| !s.is_empty()))
}
