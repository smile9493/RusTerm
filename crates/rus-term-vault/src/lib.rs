//! 原生凭据保管库：DPAPI `RT01` 加密、Electron `v10` 导入、密钥库与加密备份。
//!
//! 所有函数只读写显式传入的 `root` 数据目录；导入旧目录时绝不写入源目录。

mod backup;
mod deploy;
mod dpapi;
mod import;
mod key_store;
mod ssh_config;
mod store;

pub use backup::{
    BACKUP_FORMAT, BACKUP_VERSION, BackupCredential, BackupEnvelope, BackupKey, BackupPayload,
    BackupProfile, RestoreReport, build_backup_payload, decrypt_backup_payload,
    encrypt_backup_payload, restore_backup_payload,
};
pub use deploy::{DEPLOY_OK_MARKER, build_deploy_command};
pub use dpapi::{decrypt_rt01, encrypt_rt01, protect_user_blob, unprotect_user_blob};
pub use import::{
    ImportReport, LegacyDecryptor, LegacyPreview, encrypt_v10_for_test_with_key, import_legacy_dir,
    preview_legacy_dir, referenced_credential_ids, write_local_state_for_test,
};
pub use key_store::{
    GeneratedKeyKind, KeyMeta, delete_key, export_public_key, fingerprint_from_public_line,
    generate_key_pair, import_key_bytes, import_key_file, key_usage, list_keys, read_key_pem,
    rename_key,
};
pub use ssh_config::{SshConfigAlias, parse_ssh_config_file, read_home_ssh_config};
pub use store::{
    CredentialKind, CredentialSummary, NativeVault, SecretSlot, StoredCredential, VaultEntry,
    VaultEntryKind, credential_usage, decrypt_credential_secret, decrypt_profile_secret,
    delete_credential, find_credential_for_profile, generate_strong_secret,
    list_credential_summaries, load_credentials, load_native_vault, native_vault_file,
    put_credential_with_id, save_native_vault, upsert_credential,
};

use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

pub const NATIVE_VAULT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("当前系统不支持 DPAPI 加密")]
    UnsupportedPlatform,
    #[error("系统加密/解密失败: {0}")]
    Crypto(String),
    #[error("文件读写失败 {0}: {1}")]
    Io(String, std::io::Error),
    #[error("数据格式错误: {0}")]
    Format(String),
    #[error("未找到指定项目: {0}")]
    NotFound(String),
    #[error("该项目仍被引用，无法删除: {0}")]
    InUse(String),
    #[error("保管库当前处于锁定状态，拒绝写入")]
    Locked,
}

pub(crate) fn io_err(path: &Path, err: std::io::Error) -> VaultError {
    VaultError::Io(path.display().to_string(), err)
}

/// 原子写入 JSON：先写同目录临时文件再替换，避免中途断电留下半截文件。
pub fn atomic_write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), VaultError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| VaultError::Format(e.to_string()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| io_err(&tmp, e))?;
    replace_atomic(&tmp, path).map_err(|e| io_err(path, e))
}

#[cfg(windows)]
fn replace_atomic(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    let from: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: 两个切片均以 NUL 结尾且指针在调用期间有效。
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_atomic(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(tmp, dst)
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, VaultError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(path, e)),
    }
}

pub(crate) fn new_id() -> String {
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

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn keys_dir(root: &Path) -> PathBuf {
    root.join("keys")
}
