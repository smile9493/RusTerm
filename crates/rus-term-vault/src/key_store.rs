//! 原生密钥库：`keys/index.json` 存公开元数据，私钥 PEM 以 `key:<id>` 加密存 `native-vault.json`。
//!
//! 生成的临时私钥只落在 `keys/.tmp` 下并立即删除，绝不写入 `~/.ssh`。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    if let (Some(k), Some(pass)) = (pem.clone(), passphrase)
        && k.is_encrypted()
        && let Ok(dec) = k.decrypt(pass)
    {
        pem = Some(dec);
    }
    let encrypted = is_encrypted_key(text, pem.as_ref());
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

pub fn generate_key_pair(
    root: &Path,
    kind: GeneratedKeyKind,
    name: &str,
    passphrase: Option<&str>,
) -> Result<(KeyMeta, String), VaultError> {
    let tmp_dir = keys_dir(root).join(".tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| io_err(&tmp_dir, e))?;
    let base = tmp_dir.join(format!("gen-{}", new_id()));
    let pass = passphrase.unwrap_or("");
    let mut args: Vec<String> = match kind {
        GeneratedKeyKind::Ed25519 => vec!["-t".into(), "ed25519".into()],
        GeneratedKeyKind::Rsa(bits) => {
            vec![
                "-t".into(),
                "rsa".into(),
                "-b".into(),
                bits.clamp(3072, 4096).to_string(),
            ]
        }
    };
    args.extend([
        "-N".into(),
        pass.to_string(),
        "-q".into(),
        "-f".into(),
        base.to_string_lossy().into_owned(),
    ]);
    let output = run_keygen(&args)?;
    if !output.status.success() {
        cleanup_temp(&base);
        return Err(VaultError::Crypto(format!(
            "ssh-keygen 失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let result = (|| {
        let pem = fs::read_to_string(&base).map_err(|e| io_err(&base, e))?;
        let pub_line = fs::read_to_string(base.with_extension("pub")).map(|s| s.trim().to_string());
        let label = if name.trim().is_empty() {
            "generated-key"
        } else {
            name
        };
        let (meta, _) = import_key_bytes(
            root,
            pem.as_bytes(),
            label,
            Some("generated.openssh"),
            Some(pass),
        )?;
        let public = pub_line
            .or_else(|_| derive_public_key_line(root, &meta.id, Some(pass)))
            .unwrap_or_default();
        Ok((meta, public))
    })();
    cleanup_temp(&base);
    result
}

fn cleanup_temp(base: &Path) {
    let _ = fs::remove_file(base);
    let _ = fs::remove_file(base.with_extension("pub"));
}

fn derive_public_key_line(
    root: &Path,
    key_id: &str,
    passphrase: Option<&str>,
) -> Result<String, VaultError> {
    let pem = read_key_pem(root, key_id, passphrase)?;
    let tmp_dir = keys_dir(root).join(".tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| io_err(&tmp_dir, e))?;
    let tmp_key = tmp_dir.join(format!("pub-{}", new_id()));
    fs::write(&tmp_key, &pem).map_err(|e| io_err(&tmp_key, e))?;
    let out = run_keygen(&[
        "-y".to_string(),
        "-P".to_string(),
        passphrase.unwrap_or("").to_string(),
        "-f".to_string(),
        tmp_key.to_string_lossy().into_owned(),
    ]);
    let _ = fs::remove_file(&tmp_key);
    let out = out?;
    if !out.status.success() {
        return Err(VaultError::Crypto(
            "该私钥带有口令，请提供口令后重试".into(),
        ));
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !is_pub_algo(line.split_whitespace().next().unwrap_or("")) {
        return Err(VaultError::Format("推导出的公钥格式不正确".into()));
    }
    Ok(line)
}

pub fn export_public_key(
    root: &Path,
    key_id: &str,
    passphrase: Option<&str>,
) -> Result<String, VaultError> {
    if let Ok(pem) = read_key_pem(root, key_id, passphrase)
        && let Ok(k) = ssh_key::PrivateKey::from_openssh(&pem)
        && !k.is_encrypted()
        && let Ok(line) = k.public_key().to_openssh()
    {
        return Ok(line);
    }
    derive_public_key_line(root, key_id, passphrase)
}

pub(crate) fn ssh_keygen_path() -> PathBuf {
    if cfg!(windows)
        && let Ok(sys) = std::env::var("SystemRoot")
    {
        let p = PathBuf::from(sys)
            .join("System32")
            .join("OpenSSH")
            .join("ssh-keygen.exe");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("ssh-keygen")
}

fn run_keygen(args: &[String]) -> Result<std::process::Output, VaultError> {
    let mut cmd = Command::new(ssh_keygen_path());
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
        .map_err(|e| VaultError::Crypto(format!("无法调用 ssh-keygen: {e}")))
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
