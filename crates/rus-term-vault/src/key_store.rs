//! 原生密钥库：`keys/index.json` 存公开元数据，私钥 PEM 以 `key:<id>` 加密存 `native-vault.json`。
//!
//! 生成的临时私钥只落在 `keys/.tmp` 下并立即删除，绝不写入 `~/.ssh`。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store::{key_pem_slot, put_raw_secret, read_raw_secret};
use crate::{VaultError, atomic_write_json, io_err, keys_dir, new_id, read_optional};

const MAX_KEY_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyMeta {
    pub id: String,
    pub name: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub encrypted: bool,
    pub source_file_name: String,
    pub imported_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratedKeyKind {
    Ed25519,
    Rsa(u16),
}

#[derive(Serialize, Deserialize)]
struct KeyIndex {
    #[serde(default = "one")]
    version: u32,
    #[serde(default)]
    keys: Vec<KeyMeta>,
}

fn one() -> u32 {
    1
}

fn index_file(root: &Path) -> PathBuf {
    keys_dir(root).join("index.json")
}

pub fn list_keys(root: &Path) -> Result<Vec<KeyMeta>, VaultError> {
    let Some(bytes) = read_optional(&index_file(root))? else {
        return Ok(Vec::new());
    };
    let parsed: KeyIndex =
        serde_json::from_slice(&bytes).map_err(|e| VaultError::Format(e.to_string()))?;
    Ok(parsed.keys)
}

fn save_keys(root: &Path, keys: &[KeyMeta]) -> Result<(), VaultError> {
    let idx = KeyIndex {
        version: 1,
        keys: keys.to_vec(),
    };
    atomic_write_json(&index_file(root), &idx)
}

pub fn key_usage(root: &Path, key_id: &str) -> Result<Vec<String>, VaultError> {
    let path = root.join("connections.json");
    let Some(bytes) = read_optional(&path)? else {
        return Ok(Vec::new());
    };
    let arr: Vec<Value> =
        serde_json::from_slice(&bytes).map_err(|e| VaultError::Format(e.to_string()))?;
    Ok(arr
        .iter()
        .filter(|item| item.get("privateKeyId").and_then(Value::as_str) == Some(key_id))
        .filter_map(|item| item.get("name").and_then(Value::as_str).map(str::to_string))
        .collect())
}

fn looks_like_private_key(text: &str) -> bool {
    const MARKERS: &[&str] = &[
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN EC PRIVATE KEY-----",
        "-----BEGIN DSA PRIVATE KEY-----",
        "-----BEGIN PRIVATE KEY-----",
    ];
    MARKERS.iter().any(|m| text.contains(m))
}

fn is_encrypted_key(text: &str, pem: Option<&ssh_key::PrivateKey>) -> bool {
    if let Some(k) = pem {
        return k.is_encrypted();
    }
    if text.contains("ENCRYPTED") {
        return true;
    }
    detect_openssh_encrypted(text)
}

fn detect_openssh_encrypted(text: &str) -> bool {
    let b64: String = text
        .lines()
        .filter(|l| !l.trim().starts_with("-----") && !l.trim().is_empty())
        .collect();
    let Ok(raw) = base64_decode(&b64) else {
        return false;
    };
    if raw.len() < 24 || &raw[..15] != b"openssh-key-v1\0" {
        return false;
    }
    let len = u32::from_be_bytes([raw[15], raw[16], raw[17], raw[18]]) as usize;
    if 19 + len > raw.len() {
        return false;
    }
    &raw[19..19 + len] != b"none"
}

fn base64_decode(text: &str) -> Result<Vec<u8>, VaultError> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| VaultError::Format(format!("base64 解码失败: {e}")))
}

fn base64_no_pad(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(bytes)
}

/// 用公钥 blob 的 SHA-256 计算旧版一致的无 padding `SHA256:...` 指纹。
pub fn fingerprint_from_public_line(line: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    let idx = parts.iter().position(|p| is_pub_algo(p))?;
    let blob = base64_decode(parts[idx + 1]).ok()?;
    let hash = Sha256::digest(&blob);
    Some((
        parts[idx].to_string(),
        format!("SHA256:{}", base64_no_pad(&hash)),
    ))
}

fn is_pub_algo(s: &str) -> bool {
    s == "ssh-ed25519"
        || s == "ssh-rsa"
        || s.starts_with("ecdsa-sha2-")
        || s == "sk-ssh-ed25519@openssh.com"
        || s == "sk-ecdsa-sha2-nistp256@openssh.com"
}

fn describe_with_passphrase(
    text: &str,
    passphrase: Option<&str>,
) -> (String, String, bool, Option<String>) {
    let mut pem = ssh_key::PrivateKey::from_openssh(text).ok();
    let encrypted = is_encrypted_key(text, pem.as_ref());
    if let (Some(k), Some(pass)) = (pem.clone(), passphrase)
        && k.is_encrypted()
        && let Ok(dec) = k.decrypt(pass)
    {
        pem = Some(dec);
    }
    if let Some(k) = &pem {
        let pub_openssh = k.public_key().to_openssh().unwrap_or_default();
        if let Some((algo, fp)) = fingerprint_from_public_line(&pub_openssh) {
            return (algo, fp, encrypted, Some(pub_openssh));
        }
    }
    if let Ok(pub_key) = ssh_key::PublicKey::from_openssh(text) {
        let openssh = pub_key.to_openssh().unwrap_or_default();
        if let Some((algo, fp)) = fingerprint_from_public_line(&openssh) {
            return (algo, fp, encrypted, Some(openssh));
        }
    }
    let label = if text.contains("ED25519") {
        "ssh-ed25519"
    } else if text.contains("RSA") {
        "ssh-rsa"
    } else {
        "ssh-key"
    };
    let prefix = if encrypted { "encrypted:" } else { "local:" };
    (
        label.to_string(),
        format!(
            "{prefix}{}",
            base64_no_pad(&Sha256::digest(text.as_bytes()))
        ),
        encrypted,
        None,
    )
}

pub fn import_key_file(
    root: &Path,
    path: &Path,
    passphrase: Option<&str>,
) -> Result<(KeyMeta, bool), VaultError> {
    let meta = fs::metadata(path).map_err(|e| io_err(path, e))?;
    if meta.len() > MAX_KEY_BYTES as u64 {
        return Err(VaultError::Format("私钥文件超过 256 KiB 上限".into()));
    }
    let bytes = fs::read(path).map_err(|e| io_err(path, e))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "key".into());
    let text = String::from_utf8(bytes)
        .map_err(|_| VaultError::Format("私钥文件不是有效 UTF-8 文本".into()))?;
    let clean_name = name
        .trim_end_matches(".pub")
        .trim_end_matches(".pem")
        .to_string();
    import_key_bytes(root, text.as_bytes(), &clean_name, Some(&name), passphrase)
}

pub fn import_key_bytes(
    root: &Path,
    bytes: &[u8],
    name: &str,
    source_name: Option<&str>,
    passphrase: Option<&str>,
) -> Result<(KeyMeta, bool), VaultError> {
    if bytes.is_empty() || bytes.len() > MAX_KEY_BYTES {
        return Err(VaultError::Format("私钥内容为空或超过 256 KiB".into()));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| VaultError::Format("私钥内容不是有效 UTF-8".into()))?;
    if !looks_like_private_key(text) {
        return Err(VaultError::Format("未识别到有效的私钥 PEM 头".into()));
    }
    let (algo, fingerprint, encrypted, _) = describe_with_passphrase(text, passphrase);
    let mut keys = list_keys(root)?;
    if !fingerprint.starts_with("local:") && !fingerprint.starts_with("encrypted:") {
        if let Some(existing) = keys.iter().find(|k| k.fingerprint == fingerprint) {
            return Ok((existing.clone(), false));
        }
    } else if let Ok(existing) = list_keys(root) {
        // 同为 local:/encrypted: 占位时比较密文内容，避免重复导入同一份文件。
        for k in &existing {
            if let Ok(Some(cur)) = read_raw_secret(root, &key_pem_slot(&k.id))
                && cur.trim() == text.trim()
            {
                return Ok((k.clone(), false));
            }
        }
    }
    let clean_name = {
        let t = name.trim();
        let s = if t.is_empty() {
            source_name.unwrap_or("key")
        } else {
            t
        };
        s.chars().take(80).collect::<String>()
    };
    let source = source_name.unwrap_or("imported-key");
    let meta = KeyMeta {
        id: new_id(),
        name: clean_name,
        algorithm: algo,
        fingerprint,
        encrypted,
        source_file_name: Path::new(source)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.to_string()),
        imported_at: iso_now(),
    };
    put_raw_secret(
        root,
        &key_pem_slot(&meta.id),
        &meta.name,
        crate::VaultEntryKind::PrivateKey,
        text,
    )?;
    keys.push(meta.clone());
    save_keys(root, &keys)?;
    Ok((meta, true))
}

pub fn read_key_pem(
    root: &Path,
    key_id: &str,
    passphrase: Option<&str>,
) -> Result<String, VaultError> {
    let stored = read_raw_secret(root, &key_pem_slot(key_id))?
        .ok_or_else(|| VaultError::NotFound(format!("密钥 {key_id}")))?;
    if let Some(pass) = passphrase
        && !pass.is_empty()
    {
        let key = ssh_key::PrivateKey::from_openssh(&stored)
            .map_err(|e| VaultError::Format(format!("私钥解析失败: {e}")))?;
        if key.is_encrypted() {
            let dec = key
                .decrypt(pass)
                .map_err(|_| VaultError::Crypto("私钥口令不正确".into()))?;
            let openssh = dec
                .to_openssh(ssh_key::LineEnding::LF)
                .map_err(|e| VaultError::Format(e.to_string()))?;
            return Ok(openssh.to_string());
        }
    }
    Ok(stored)
}

pub fn delete_key(root: &Path, key_id: &str) -> Result<(), VaultError> {
    let used = key_usage(root, key_id)?;
    if !used.is_empty() {
        return Err(VaultError::InUse(used.join("、")));
    }
    let mut keys = list_keys(root)?;
    keys.retain(|k| k.id != key_id);
    save_keys(root, &keys)?;
    let mut vault = crate::load_native_vault(root)?;
    vault.secrets.remove(&key_pem_slot(key_id));
    crate::save_native_vault(root, &vault)
}

/// 在纯内存中生成 Ed25519 或 RSA 密钥对（可选口令加密 PEM），私钥明文绝不落盘。
pub fn generate_key_pair(
    root: &Path,
    kind: GeneratedKeyKind,
    name: &str,
    passphrase: Option<&str>,
) -> Result<(KeyMeta, String), VaultError> {
    let mut rng = getrandom::rand_core::UnwrapErr(getrandom::SysRng);
    let plain_key = match kind {
        GeneratedKeyKind::Ed25519 => {
            ssh_key::PrivateKey::from(ssh_key::private::Ed25519Keypair::random(&mut rng))
        }
        GeneratedKeyKind::Rsa(bits) => {
            let size = bits.clamp(3072, 4096) as usize;
            let kp = ssh_key::private::RsaKeypair::random(&mut rng, size)
                .map_err(|e| VaultError::Crypto(format!("RSA 密钥生成失败: {e}")))?;
            ssh_key::PrivateKey::from(kp)
        }
    };
    let pub_openssh = plain_key
        .public_key()
        .to_openssh()
        .map_err(|e| VaultError::Format(e.to_string()))?;
    let final_key = if let Some(pass) = passphrase.filter(|p| !p.is_empty()) {
        plain_key
            .encrypt(&mut rng, pass.as_bytes())
            .map_err(|e| VaultError::Crypto(format!("私钥口令加密失败: {e}")))?
    } else {
        plain_key
    };
    let pem = final_key
        .to_openssh(ssh_key::LineEnding::LF)
        .map_err(|e| VaultError::Format(e.to_string()))?;
    let label = if name.trim().is_empty() {
        "generated-key"
    } else {
        name
    };
    let (meta, _) = import_key_bytes(
        root,
        pem.to_string().as_bytes(),
        label,
        Some("generated.openssh"),
        passphrase.filter(|p| !p.is_empty()),
    )?;
    Ok((meta, pub_openssh))
}

pub fn export_public_key(
    root: &Path,
    key_id: &str,
    passphrase: Option<&str>,
) -> Result<String, VaultError> {
    let pem = read_key_pem(root, key_id, passphrase)?;
    let key = ssh_key::PrivateKey::from_openssh(&pem)
        .map_err(|e| VaultError::Format(format!("私钥解析失败: {e}")))?;
    if key.is_encrypted() {
        return Err(VaultError::Crypto(
            "该私钥带有口令，请提供口令后重试".into(),
        ));
    }
    key.public_key()
        .to_openssh()
        .map_err(|e| VaultError::Format(e.to_string()))
}

/// 重命名密钥（只改公开索引元数据，不动私钥密文）。
pub fn rename_key(root: &Path, key_id: &str, new_name: &str) -> Result<KeyMeta, VaultError> {
    let clean = new_name.trim().chars().take(80).collect::<String>();
    if clean.is_empty() {
        return Err(VaultError::Format("密钥名称不能为空".into()));
    }
    let mut keys = list_keys(root)?;
    let Some(item) = keys.iter_mut().find(|k| k.id == key_id) else {
        return Err(VaultError::NotFound(format!("密钥 {key_id}")));
    };
    item.name = clean;
    let out = item.clone();
    save_keys(root, &keys)?;
    Ok(out)
}

fn iso_now() -> String {
    // 与旧版 ISO 字符串排序兼容即可（避免额外 chrono 依赖）。
    let secs = crate::now_secs();
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u64, u64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u64, d as u64)
}
