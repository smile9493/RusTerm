//! 原生凭据库 `native-vault.json`：统一存 `RT01:` 密文、元数据与私钥 PEM 密文。
//!
//! - 凭据键即连接中的 `secretId` / `passphraseId`，导入旧库时保留原 UUID，无需重映射引用。
//! - 私钥 PEM 以 `key:<keyId>` 为键存入同一文件，公钥元数据仍写 `keys/index.json`（与旧版一致）。
//! - 原生代码绝不覆写 `credentials.json`（旧 Electron 只读来源）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use crate::dpapi::{decrypt_rt01, encrypt_rt01};
use crate::{VaultError, atomic_write_json, new_id, read_optional};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CredentialKind {
    #[serde(rename = "password")]
    Password,
    #[serde(rename = "passphrase")]
    Passphrase,
}

impl CredentialKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Password => "共享密码",
            Self::Passphrase => "私钥口令",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretSlot {
    Password,
    Passphrase,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredCredential {
    pub id: String,
    pub name: String,
    pub kind: CredentialKind,
    pub secret_enc: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSummary {
    pub id: String,
    pub name: String,
    pub kind: CredentialKind,
    pub used_by: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NativeVault {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub secrets: BTreeMap<String, VaultEntry>,
}

fn default_version() -> u32 {
    crate::NATIVE_VAULT_VERSION
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultEntry {
    pub name: String,
    pub kind: VaultEntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VaultEntryKind {
    #[serde(rename = "password")]
    Password,
    #[serde(rename = "passphrase")]
    Passphrase,
    #[serde(rename = "private-key")]
    PrivateKey,
}

pub fn native_vault_file(root: &Path) -> PathBuf {
    root.join("native-vault.json")
}

pub fn load_native_vault(root: &Path) -> Result<NativeVault, VaultError> {
    let path = native_vault_file(root);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(NativeVault {
            version: crate::NATIVE_VAULT_VERSION,
            secrets: BTreeMap::new(),
        });
    };
    serde_json::from_slice(&bytes)
        .map_err(|e| VaultError::Format(format!("native-vault.json 损坏（禁止覆盖原文件）: {e}")))
}

pub fn save_native_vault(root: &Path, vault: &NativeVault) -> Result<(), VaultError> {
    let mut v = vault.clone();
    v.version = crate::NATIVE_VAULT_VERSION;
    atomic_write_json(&native_vault_file(root), &v)
}

pub(crate) fn key_pem_slot(key_id: &str) -> String {
    format!("key:{key_id}")
}

pub(crate) fn put_raw_secret(
    root: &Path,
    id: &str,
    name: &str,
    kind: VaultEntryKind,
    plaintext: &str,
) -> Result<(), VaultError> {
    let mut vault = load_native_vault(root)?;
    vault.secrets.insert(
        id.to_string(),
        VaultEntry {
            name: name.to_string(),
            kind,
            secret: Some(encrypt_rt01(plaintext)?),
            passphrase: None,
        },
    );
    save_native_vault(root, &vault)
}

pub(crate) fn put_raw_secret_batch(
    root: &Path,
    entries: Vec<(String, String, VaultEntryKind, String)>,
) -> Result<usize, VaultError> {
    if entries.is_empty() {
        return Ok(0);
    }
    let mut vault = load_native_vault(root)?;
    let mut added = 0;
    for (id, name, kind, plain) in entries {
        if vault.secrets.contains_key(&id) {
            continue;
        }
        vault.secrets.insert(
            id,
            VaultEntry {
                name,
                kind,
                secret: Some(encrypt_rt01(&plain)?),
                passphrase: None,
            },
        );
        added += 1;
    }
    if added > 0 {
        save_native_vault(root, &vault)?;
    }
    Ok(added)
}

pub(crate) fn read_raw_secret(root: &Path, id: &str) -> Result<Option<String>, VaultError> {
    let vault = load_native_vault(root)?;
    let Some(entry) = vault.secrets.get(id) else {
        return Ok(None);
    };
    match &entry.secret {
        Some(enc) => decrypt_rt01(enc).map(Some),
        None => Ok(None),
    }
}

pub fn load_credentials(root: &Path) -> Result<Vec<StoredCredential>, VaultError> {
    let vault = load_native_vault(root)?;
    let mut list = Vec::new();
    for (id, entry) in vault.secrets {
        let kind = match entry.kind {
            VaultEntryKind::Password => CredentialKind::Password,
            VaultEntryKind::Passphrase => CredentialKind::Passphrase,
            VaultEntryKind::PrivateKey => continue,
        };
        if let Some(secret_enc) = entry.secret {
            list.push(StoredCredential {
                id,
                name: entry.name,
                kind,
                secret_enc,
            });
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

/// 读取旧 Electron 目录里的 `credentials.json`（仅供导入器使用，返回 v10 密文）。
pub fn read_legacy_credentials_file(root: &Path) -> Result<Vec<StoredCredential>, VaultError> {
    let path = root.join("credentials.json");
    let Some(bytes) = read_optional(&path)? else {
        return Ok(Vec::new());
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| VaultError::Format(format!("credentials.json 损坏: {e}")))?;
    let arr = value
        .as_array()
        .ok_or_else(|| VaultError::Format("credentials.json 顶层不是数组".into()))?;
    let mut out = Vec::new();
    for item in arr {
        let (Some(id), Some(name), Some(kind), Some(enc)) = (
            item.get("id").and_then(Value::as_str),
            item.get("name").and_then(Value::as_str),
            item.get("kind").and_then(Value::as_str),
            item.get("secretEnc").and_then(Value::as_str),
        ) else {
            continue;
        };
        let kind = match kind {
            "password" => CredentialKind::Password,
            "passphrase" => CredentialKind::Passphrase,
            _ => continue,
        };
        out.push(StoredCredential {
            id: id.to_string(),
            name: name.to_string(),
            kind,
            secret_enc: enc.to_string(),
        });
    }
    Ok(out)
}

pub fn save_credentials(root: &Path, list: &[StoredCredential]) -> Result<(), VaultError> {
    let mut vault = load_native_vault(root)?;
    let cred_ids: Vec<String> = vault
        .secrets
        .iter()
        .filter(|(_, e)| e.kind != VaultEntryKind::PrivateKey)
        .map(|(k, _)| k.clone())
        .collect();
    for id in cred_ids {
        vault.secrets.remove(&id);
    }
    for c in list {
        vault.secrets.insert(
            c.id.clone(),
            VaultEntry {
                name: c.name.chars().take(80).collect(),
                kind: match c.kind {
                    CredentialKind::Password => VaultEntryKind::Password,
                    CredentialKind::Passphrase => VaultEntryKind::Passphrase,
                },
                secret: Some(c.secret_enc.clone()),
                passphrase: None,
            },
        );
    }
    save_native_vault(root, &vault)
}

pub fn credential_usage(root: &Path, cred_id: &str) -> Result<Vec<String>, VaultError> {
    let path = root.join("connections.json");
    let Some(bytes) = read_optional(&path)? else {
        return Ok(Vec::new());
    };
    let arr: Vec<Value> = serde_json::from_slice(&bytes)
        .map_err(|e| VaultError::Format(format!("connections.json 解析失败: {e}")))?;
    let mut used = Vec::new();
    for item in arr {
        if (item.get("secretId").and_then(Value::as_str) == Some(cred_id)
            || item.get("passphraseId").and_then(Value::as_str) == Some(cred_id))
            && let Some(name) = item.get("name").and_then(Value::as_str)
        {
            used.push(name.to_string());
        }
    }
    Ok(used)
}

pub fn list_credential_summaries(root: &Path) -> Result<Vec<CredentialSummary>, VaultError> {
    Ok(load_credentials(root)?
        .into_iter()
        .map(|c| CredentialSummary {
            used_by: credential_usage(root, &c.id).unwrap_or_default(),
            id: c.id,
            name: c.name,
            kind: c.kind,
        })
        .collect())
}

pub fn upsert_credential(
    root: &Path,
    id: Option<&str>,
    name: &str,
    kind: CredentialKind,
    secret: &str,
) -> Result<StoredCredential, VaultError> {
    let mut list = load_credentials(root)?;
    if let Some(existing_id) = id.filter(|s| !s.trim().is_empty()) {
        let item = list
            .iter_mut()
            .find(|c| c.id == existing_id)
            .ok_or_else(|| VaultError::NotFound(format!("共享凭据 {existing_id}")))?;
        item.name = clean_cred_name(name, kind);
        if !secret.is_empty() {
            item.secret_enc = encrypt_rt01(secret)?;
        }
        let out = item.clone();
        save_credentials(root, &list)?;
        return Ok(out);
    }
    if secret.is_empty() {
        return Err(VaultError::Format("新建凭据需要非空秘密值".to_string()));
    }
    if let Some(existing) = find_credential_by_plaintext(&list, kind, secret) {
        return Ok(existing);
    }
    let item = StoredCredential {
        id: new_id(),
        name: clean_cred_name(name, kind),
        kind,
        secret_enc: encrypt_rt01(secret)?,
    };
    list.push(item.clone());
    save_credentials(root, &list)?;
    Ok(item)
}

pub fn put_credential_with_id(
    root: &Path,
    cred: &StoredCredential,
    overwrite: bool,
) -> Result<(), VaultError> {
    let mut list = load_credentials(root)?;
    if let Some(pos) = list.iter().position(|c| c.id == cred.id) {
        if overwrite {
            list[pos] = cred.clone();
        }
    } else {
        list.push(cred.clone());
    }
    save_credentials(root, &list)
}

pub(crate) fn clean_cred_name(name: &str, kind: CredentialKind) -> String {
    let trimmed = name.trim();
    let clean = if trimmed.is_empty() {
        kind.label()
    } else {
        trimmed
    };
    clean.chars().take(80).collect()
}

pub(crate) fn find_credential_by_plaintext(
    list: &[StoredCredential],
    kind: CredentialKind,
    secret: &str,
) -> Option<StoredCredential> {
    list.iter()
        .find(|c| {
            c.kind == kind && decrypt_credential_secret(c).is_ok_and(|p| p.as_str() == secret)
        })
        .cloned()
}

pub fn delete_credential(root: &Path, id: &str) -> Result<(), VaultError> {
    let used = credential_usage(root, id)?;
    if !used.is_empty() {
        return Err(VaultError::InUse(used.join("、")));
    }
    let mut list = load_credentials(root)?;
    list.retain(|c| c.id != id);
    save_credentials(root, &list)
}

pub fn decrypt_credential_secret(item: &StoredCredential) -> Result<Zeroizing<String>, VaultError> {
    let plain = decrypt_rt01(&item.secret_enc)?;
    Ok(Zeroizing::new(plain))
}

/// 根据连接 raw JSON 中的 `secretId`/`passphraseId` 或内联 `RT01` 字段解析明文秘密。
pub fn decrypt_profile_secret(
    root: &Path,
    raw: &Map<String, Value>,
    slot: SecretSlot,
) -> Option<Zeroizing<String>> {
    let (ref_key, inline_key) = match slot {
        SecretSlot::Password => ("secretId", "secretEnc"),
        SecretSlot::Passphrase => ("passphraseId", "passphraseEnc"),
    };
    if let Some(cred_id) = raw
        .get(ref_key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && let Ok(list) = load_credentials(root)
        && let Some(item) = list.iter().find(|c| c.id == cred_id)
        && let Ok(plain) = decrypt_credential_secret(item)
    {
        return Some(plain);
    }
    if let Some(inline) = raw
        .get(inline_key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && inline.starts_with("RT01:")
        && let Ok(plain) = decrypt_rt01(inline)
    {
        return Some(Zeroizing::new(plain));
    }
    None
}

pub fn find_credential_for_profile(
    list: &[StoredCredential],
    raw: &Map<String, Value>,
    kind: CredentialKind,
) -> Option<StoredCredential> {
    let field = match kind {
        CredentialKind::Password => "secretId",
        CredentialKind::Passphrase => "passphraseId",
    };
    raw.get(field)
        .and_then(Value::as_str)
        .and_then(|id| list.iter().find(|c| c.id == id))
        .cloned()
}

pub fn generate_strong_secret(length: usize) -> String {
    const ALPHABET: &[u8] =
        b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789!@#$%^&*-_=+";
    let len = length.clamp(8, 64);
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let mut buf = [0u8; 64];
        if getrandom::fill(&mut buf).is_err() {
            break;
        }
        for b in buf {
            out.push(ALPHABET[(b as usize) % ALPHABET.len()] as char);
            if out.len() == len {
                break;
            }
        }
    }
    out
}
