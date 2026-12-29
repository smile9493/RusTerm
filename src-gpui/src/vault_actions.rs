//! 密钥管理、公钥部署、加密备份恢复、共享凭据与 SSH 配置的操作桥接（供设置浮层与 M4 面板复用）。

use std::path::{Path, PathBuf};

use rus_term_core::CoreHandle;
use rus_term_core::auth::AuthParams;
use rus_term_core::types::ConnectionParams;
use rus_term_vault::{
    BackupPayload, CredentialKind, GeneratedKeyKind, KeyMeta, VaultError, build_backup_payload,
    build_deploy_command, decrypt_backup_payload, encrypt_backup_payload, export_public_key,
    import_key_file, list_keys, rename_key, restore_backup_payload,
};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile, EnvLevel, TmuxMode, new_uuid_v4};

use crate::session_controller::build_conn_open_params;
use crate::vault_bridge::{auth_params_with_vault, resolve_secrets};

/// 生成密钥对（纯内存计算 + DPAPI 保存，供后台任务调用）。
pub fn generate_key_blocking(
    root: &Path,
    kind: GeneratedKeyKind,
    name: &str,
    passphrase: Option<&str>,
) -> Result<(KeyMeta, String), VaultError> {
    rus_term_vault::generate_key_pair(root, kind, name, passphrase)
}

/// 加密并写出备份包。KDF 在调用线程（后台）执行。
pub fn export_backup_to_file(root: &Path, dest: &Path, pass: &str) -> Result<(), VaultError> {
    let payload: BackupPayload = build_backup_payload(root)?;
    let text = encrypt_backup_payload(&payload, pass)?;
    std::fs::write(dest, text).map_err(|e| VaultError::Io(dest.display().to_string(), e))
}

/// 读取备份并先完整解密/校验，再合并恢复；失败自动回滚。
pub fn restore_backup_from_file(
    root: &Path,
    src: &Path,
    pass: &str,
) -> Result<rus_term_vault::RestoreReport, VaultError> {
    let text =
        std::fs::read_to_string(src).map_err(|e| VaultError::Io(src.display().to_string(), e))?;
    let payload = decrypt_backup_payload(&text, pass)?;
    restore_backup_payload(root, &payload)
}

pub fn key_public_line(
    root: &Path,
    key_id: &str,
    passphrase: Option<&str>,
) -> Result<String, VaultError> {
    export_public_key(root, key_id, passphrase)
}

pub fn delete_key_checked(root: &Path, key_id: &str) -> Result<(), VaultError> {
    rus_term_vault::delete_key(root, key_id)
}

pub fn delete_credential_checked(root: &Path, cred_id: &str) -> Result<(), VaultError> {
    rus_term_vault::delete_credential(root, cred_id)
}

pub fn rename_key_checked(root: &Path, key_id: &str, name: &str) -> Result<KeyMeta, VaultError> {
    rename_key(root, key_id, name)
}

pub fn import_key_checked(
    root: &Path,
    path: &Path,
    passphrase: Option<&str>,
) -> Result<(KeyMeta, bool), VaultError> {
    import_key_file(root, path, passphrase)
}

/// 复用标签页已建立的 SSH 连接部署公钥。
pub async fn deploy_key_on_connection(
    core: CoreHandle,
    connection_id: &str,
    public_key: &str,
) -> Result<String, String> {
    let script = build_deploy_command(public_key).map_err(|e| e.to_string())?;
    let res = core.exec(connection_id, &script, 25).await?;
    let ok = res.code == Some(0) || res.stdout.contains(rus_term_vault::DEPLOY_OK_MARKER);
    if ok {
        Ok("公钥已写入目标 ~/.ssh/authorized_keys".into())
    } else {
        let detail = if !res.stderr.trim().is_empty() {
            &res.stderr
        } else {
            &res.stdout
        };
        Err(format!(
            "部署失败（退出码 {:?}）：{}",
            res.code,
            detail.chars().take(300).collect::<String>()
        ))
    }
}

/// 用指定目标连接配置建立临时连接（独立 connection_id，用完即关）部署公钥。
pub async fn deploy_key_with_temp_conn(
    core: CoreHandle,
    root: &Path,
    stored: &[rus_term_view_logic::storage::StoredConnection],
    profile: &ConnectionProfile,
    passphrase: Option<&str>,
    public_key: &str,
) -> Result<String, String> {
    let resolved = resolve_secrets(root, stored, profile, passphrase, true);
    // passphrase 参数优先作为私钥口令（如操作员在口令框输入的密钥口令）；
    // 密码认证场景若连接无 secretId，则回退使用该参数作为登录密码。
    let mut resolved_for_auth = resolved;
    if profile.auth_kind == AuthKind::Password
        && resolved_for_auth.password.is_none()
        && let Some(p) = passphrase.filter(|s| !s.is_empty())
    {
        resolved_for_auth.password = Some(zeroize::Zeroizing::new(p.to_string()));
    }
    let pass_override = resolved_for_auth
        .passphrase
        .as_deref()
        .map(|s| s.to_string());
    let auth = auth_params_with_vault(profile, None, &resolved_for_auth);
    deploy_with_auth(
        core,
        profile,
        auth,
        passphrase.or(pass_override.as_deref()),
        public_key,
    )
    .await
}

async fn deploy_with_auth(
    core: CoreHandle,
    profile: &ConnectionProfile,
    auth: AuthParams,
    passphrase: Option<&str>,
    public_key: &str,
) -> Result<String, String> {
    let cid = format!("deploy-{}", new_uuid_v4());
    let mut params: ConnectionParams = build_conn_open_params(&cid, profile, auth);
    if profile.auth_kind == AuthKind::Key
        && let Some(rus_term_core::auth::AuthParams::Key {
            private_key,
            private_key_path,
            ..
        }) = params.auth.take()
    {
        params.auth = Some(AuthParams::Key {
            private_key,
            private_key_path,
            passphrase: passphrase.map(str::to_string),
        });
    }
    core.connection_open(params)
        .await
        .map_err(|e| format!("临时连接失败：{e}"))?;
    let out = deploy_key_on_connection(core.clone(), &cid, public_key).await;
    let _ = core.connection_close(&cid);
    out
}

pub fn list_keys_with_usage(root: &Path) -> Vec<(KeyMeta, Vec<String>)> {
    list_keys(root)
        .unwrap_or_default()
        .into_iter()
        .map(|k| {
            let used = rus_term_vault::key_usage(root, &k.id).unwrap_or_default();
            (k, used)
        })
        .collect()
}

pub fn credential_kind_label(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::Password => "password",
        CredentialKind::Passphrase => "passphrase",
    }
}

pub fn existing_file(path: PathBuf) -> Option<PathBuf> {
    if path.exists() { Some(path) } else { None }
}

/// 从 SSH config 条目构造新的 `ConnectionProfile`。
pub fn profile_from_alias(alias: &rus_term_vault::SshConfigAlias) -> ConnectionProfile {
    let auth_kind = if alias.identity_files.is_empty() {
        AuthKind::Auto
    } else {
        AuthKind::Key
    };
    let mut base = ConnectionProfile {
        id: None,
        name: alias.alias.clone(),
        host: alias.host_name.clone(),
        port: Some(alias.port),
        username: if alias.user.is_empty() {
            None
        } else {
            Some(alias.user.clone())
        },
        auth_kind,
        private_key_path: alias.identity_files.first().cloned(),
        proxy_jump: if alias.proxy_jump.is_empty() {
            None
        } else {
            Some(alias.proxy_jump.clone())
        },
        tunnels: Vec::new(),
        group: Some("SSH Config".into()),
        startup_command: None,
        tmux_mode: TmuxMode::Off,
        tmux_session: None,
        tmux_mouse: true,
        country_code: None,
        tags: Vec::new(),
        env_level: Some(EnvLevel::Dev),
    };
    if let Some(p) = base.clone().sanitized() {
        base = p;
    }
    base
}
