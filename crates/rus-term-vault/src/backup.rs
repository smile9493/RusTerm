//! 与 `app/src/vault-backup.ts` 互通的 scrypt + AES-256-GCM 备份信封。

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use scrypt::Params;
use serde::{Deserialize, Serialize};

use crate::store::{
    CredentialKind, decrypt_credential_secret, find_credential_by_plaintext, load_credentials,
    put_credential_with_id,
};
use crate::{VaultError, new_id};

pub const BACKUP_FORMAT: &str = "rusterm-vault-backup";
pub const BACKUP_VERSION: u32 = 1;

const MAX_KDF_LOG_N: u8 = 18;
const MAX_KDF_R: u32 = 16;
const MAX_KDF_P: u32 = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupKey {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub source_file_name: String,
    pub pem: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupCredential {
    pub id: String,
    pub name: String,
    pub kind: CredentialKind,
    pub secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProfile {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub auth_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BackupPayload {
    pub keys: Vec<BackupKey>,
    pub credentials: Vec<BackupCredential>,
    pub profiles: Vec<BackupProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupEnvelope {
    pub format: String,
    pub version: u32,
    pub kdf: String,
    pub salt: String,
    #[serde(rename = "N")]
    pub n: u32,
    pub r: u32,
    pub p: u32,
    pub iv: String,
    pub tag: String,
    pub data: String,
}

fn random_array<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    let _ = getrandom::fill(&mut buf);
    buf
}

fn derive_key(pass: &str, salt: &[u8], n: u32, r: u32, p: u32) -> Result<[u8; 32], VaultError> {
    if n < 2 || !n.is_power_of_two() {
        return Err(VaultError::Format("scrypt N 参数非法".into()));
    }
    let log_n = n.trailing_zeros() as u8;
    if log_n > MAX_KDF_LOG_N || !(1..=MAX_KDF_R).contains(&r) || !(1..=MAX_KDF_P).contains(&p) {
        return Err(VaultError::Format("备份 KDF 参数超出安全上限".into()));
    }
    let params = Params::new(log_n, r, p).map_err(|e| VaultError::Crypto(e.to_string()))?;
    let mut key = [0u8; 32];
    scrypt::scrypt(pass.as_bytes(), salt, &params, &mut key)
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    Ok(key)
}

pub fn encrypt_backup_payload(payload: &BackupPayload, pass: &str) -> Result<String, VaultError> {
    if pass.chars().count() < 4 {
        return Err(VaultError::Format("备份口令至少需要 4 个字符".into()));
    }
    let salt = random_array::<16>();
    let iv = random_array::<12>();
    let (n, r, p) = (16_384u32, 8u32, 1u32);
    let key = derive_key(pass, &salt, n, r, p)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| VaultError::Crypto(e.to_string()))?;
    let plain = serde_json::to_vec(payload).map_err(|e| VaultError::Format(e.to_string()))?;
    let nonce: aes_gcm::Nonce<_> = iv
        .as_slice()
        .try_into()
        .map_err(|_| VaultError::Format("iv 长度错误".into()))?;
    let ct_with_tag = cipher
        .encrypt(&nonce, plain.as_slice())
        .map_err(|e| VaultError::Crypto(e.to_string()))?;
    if ct_with_tag.len() < 16 {
        return Err(VaultError::Crypto("加密输出过短".into()));
    }
    let split = ct_with_tag.len() - 16;
    let env = BackupEnvelope {
        format: BACKUP_FORMAT.into(),
        version: BACKUP_VERSION,
        kdf: "scrypt".into(),
        salt: STANDARD.encode(salt),
        n,
        r,
        p,
        iv: STANDARD.encode(iv),
        tag: STANDARD.encode(&ct_with_tag[split..]),
        data: STANDARD.encode(&ct_with_tag[..split]),
    };
    serde_json::to_string_pretty(&env).map_err(|e| VaultError::Format(e.to_string()))
}

pub fn decrypt_backup_payload(raw_text: &str, pass: &str) -> Result<BackupPayload, VaultError> {
    let env: BackupEnvelope = serde_json::from_str(raw_text)
        .map_err(|_| VaultError::Format("备份文件不是有效的 JSON".into()))?;
    if env.format != BACKUP_FORMAT || env.version != BACKUP_VERSION || env.kdf != "scrypt" {
        return Err(VaultError::Format("不支持的备份文件格式或版本".into()));
    }
    let salt = STANDARD
        .decode(&env.salt)
        .map_err(|_| VaultError::Format("salt 编码损坏".into()))?;
    let iv = STANDARD
        .decode(&env.iv)
        .map_err(|_| VaultError::Format("iv 编码损坏".into()))?;
    let tag = STANDARD
        .decode(&env.tag)
        .map_err(|_| VaultError::Format("tag 编码损坏".into()))?;
    let data = STANDARD
        .decode(&env.data)
        .map_err(|_| VaultError::Format("data 编码损坏".into()))?;
    if salt.len() != 16 || iv.len() != 12 || tag.len() != 16 {
        return Err(VaultError::Format("备份文件头损坏".into()));
    }
    let key = derive_key(pass, &salt, env.n.max(1), env.r.max(1), env.p.max(1))?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| VaultError::Crypto(e.to_string()))?;
    let mut combined = Vec::with_capacity(data.len() + tag.len());
    combined.extend_from_slice(&data);
    combined.extend_from_slice(&tag);
    let nonce: aes_gcm::Nonce<_> = iv
        .as_slice()
        .try_into()
        .map_err(|_| VaultError::Format("iv 长度错误".into()))?;
    let plain = cipher.decrypt(&nonce, combined.as_slice()).map_err(|_| {
        VaultError::Crypto("备份口令不正确，或备份文件已损坏（未写入任何数据）".into())
    })?;
    serde_json::from_slice(&plain).map_err(|_| VaultError::Format("备份载荷结构不完整".into()))
}

#[derive(Debug, Default, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreReport {
    pub keys_added: usize,
    pub creds_added: usize,
    pub profiles_added: usize,
}

pub fn build_backup_payload(root: &std::path::Path) -> Result<BackupPayload, VaultError> {
    let mut keys = Vec::new();
    for k in crate::key_store::list_keys(root)? {
        if let Ok(pem) = crate::key_store::read_key_pem(root, &k.id, None) {
            keys.push(BackupKey {
                id: k.id,
                name: k.name,
                source_file_name: k.source_file_name,
                pem,
            });
        }
    }
    let creds = load_credentials(root)?
        .into_iter()
        .filter_map(|c| {
            let secret = decrypt_credential_secret(&c).ok()?;
            Some(BackupCredential {
                id: c.id,
                name: c.name,
                kind: c.kind,
                secret: secret.to_string(),
            })
        })
        .collect();
    let mut profiles = Vec::new();
    if let Ok(text) = std::fs::read_to_string(root.join("connections.json"))
        && let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&text)
    {
        for item in arr {
            let (Some(id), Some(name), Some(host)) = (
                item.get("id").and_then(|v| v.as_str()),
                item.get("name").and_then(|v| v.as_str()),
                item.get("host").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            profiles.push(BackupProfile {
                id: id.into(),
                name: name.into(),
                host: host.into(),
                port: item.get("port").and_then(|v| v.as_u64()).map(|n| n as u16),
                username: item
                    .get("username")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                auth_kind: item
                    .get("authKind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("password")
                    .into(),
                group: item
                    .get("group")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                private_key_id: item
                    .get("privateKeyId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                secret_id: item
                    .get("secretId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                passphrase_id: item
                    .get("passphraseId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
            });
        }
    }
    Ok(BackupPayload {
        keys,
        credentials: creds,
        profiles,
    })
}

pub fn restore_backup_payload(
    root: &std::path::Path,
    payload: &BackupPayload,
) -> Result<RestoreReport, VaultError> {
    for k in &payload.keys {
        if !k.pem.contains("PRIVATE KEY") {
            return Err(VaultError::Format(
                "备份包内私钥数据无效，未写入任何数据".into(),
            ));
        }
    }
    let mut report = RestoreReport::default();
    let mut key_map = std::collections::HashMap::new();
    let mut cred_map = std::collections::HashMap::new();
    let rollback_files = [
        "connections.json",
        "credentials.json",
        "native-vault.json",
        "keys/index.json",
    ]
    .into_iter()
    .map(|rel| {
        let p = root.join(rel);
        let prev = std::fs::read(&p).ok();
        (p, prev)
    })
    .collect::<Vec<_>>();

    let mut conn_arr: Vec<serde_json::Value> =
        std::fs::read_to_string(root.join("connections.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

    let op = (|| -> Result<(), VaultError> {
        for k in &payload.keys {
            let (meta, added) = crate::key_store::import_key_bytes(
                root,
                k.pem.as_bytes(),
                &k.name,
                Some(&k.source_file_name),
                None,
            )?;
            key_map.insert(k.id.clone(), meta.id);
            if added {
                report.keys_added += 1;
            }
        }
        let existing = load_credentials(root)?;
        for c in &payload.credentials {
            if let Some(found) = find_credential_by_plaintext(&existing, c.kind, &c.secret) {
                cred_map.insert(c.id.clone(), found.id);
            } else {
                let id = if c.id.trim().is_empty() {
                    new_id()
                } else {
                    c.id.clone()
                };
                let cred = crate::StoredCredential {
                    id: id.clone(),
                    name: c.name.clone(),
                    kind: c.kind,
                    secret_enc: crate::encrypt_rt01(&c.secret)?,
                };
                put_credential_with_id(root, &cred, false)?;
                cred_map.insert(c.id.clone(), id);
                report.creds_added += 1;
            }
        }
        for bp in &payload.profiles {
            let mapped_key = bp
                .private_key_id
                .as_ref()
                .and_then(|k| key_map.get(k))
                .cloned();
            let mapped_secret = bp.secret_id.as_ref().and_then(|k| cred_map.get(k)).cloned();
            let mapped_pp = bp
                .passphrase_id
                .as_ref()
                .and_then(|k| cred_map.get(k))
                .cloned();
            if let Some(item) = conn_arr
                .iter_mut()
                .find(|v| v.get("id").and_then(|x| x.as_str()) == Some(bp.id.as_str()))
            {
                if let Some(obj) = item.as_object_mut() {
                    if obj.get("privateKeyId").is_none()
                        && let Some(k) = &mapped_key
                    {
                        obj.insert("privateKeyId".into(), serde_json::Value::String(k.clone()));
                        obj.remove("privateKeyPath");
                    }
                    if obj.get("secretId").is_none()
                        && let Some(s) = &mapped_secret
                    {
                        obj.insert("secretId".into(), serde_json::Value::String(s.clone()));
                    }
                    if obj.get("passphraseId").is_none()
                        && let Some(p) = &mapped_pp
                    {
                        obj.insert("passphraseId".into(), serde_json::Value::String(p.clone()));
                    }
                }
            } else {
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), bp.id.clone().into());
                obj.insert("name".into(), bp.name.clone().into());
                obj.insert("host".into(), bp.host.clone().into());
                obj.insert("port".into(), bp.port.unwrap_or(22).into());
                obj.insert(
                    "username".into(),
                    bp.username.clone().unwrap_or_default().into(),
                );
                obj.insert("authKind".into(), bp.auth_kind.clone().into());
                obj.insert("tmuxMode".into(), "off".into());
                if let Some(k) = mapped_key {
                    obj.insert("privateKeyId".into(), k.into());
                }
                if let Some(s) = mapped_secret {
                    obj.insert("secretId".into(), s.into());
                }
                if let Some(p) = mapped_pp {
                    obj.insert("passphraseId".into(), p.into());
                }
                conn_arr.push(serde_json::Value::Object(obj));
                report.profiles_added += 1;
            }
        }
        crate::atomic_write_json(&root.join("connections.json"), &conn_arr)?;
        Ok(())
    })();

    if let Err(err) = op {
        for (path, previous) in &rollback_files {
            match previous {
                Some(bytes) => {
                    let _ = std::fs::write(path, bytes);
                }
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        return Err(err);
    }
    Ok(report)
}
