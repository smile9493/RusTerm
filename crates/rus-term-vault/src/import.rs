//! Electron `v10` 密文导入（Local State -> DPAPI 主密钥 -> AES-256-GCM 解 `v10`）。
//!
//! 全程只读源目录，绝不修改旧 Electron 的任何文件。

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::key_store::import_key_bytes;
use crate::store::{
    CredentialKind, VaultEntryKind, put_raw_secret_batch, read_legacy_credentials_file,
};
use crate::{VaultError, atomic_write_json, new_id, read_optional};

pub struct LegacyDecryptor {
    key: [u8; 32],
}

impl LegacyDecryptor {
    pub fn load(source_dir: &Path) -> Result<Option<Self>, VaultError> {
        let path = source_dir.join("Local State");
        let Some(bytes) = read_optional(&path)? else {
            return Ok(None);
        };
        let json: Value = serde_json::from_slice(&bytes)
            .map_err(|_| VaultError::Format("Local State 不是有效 JSON".into()))?;
        let enc_key = json
            .get("os_crypt")
            .and_then(|v| v.get("encrypted_key"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| VaultError::Format("Local State 缺少 os_crypt.encrypted_key".into()))?;
        let raw = STANDARD
            .decode(enc_key)
            .map_err(|e| VaultError::Format(e.to_string()))?;
        if !raw.starts_with(b"DPAPI") {
            return Err(VaultError::Format(
                "Local State encrypted_key 缺少 DPAPI 前缀".into(),
            ));
        }
        // 标准 Electron safeStorage 无 entropy；若解不开则回退尝试带 RusTerm entropy 的格式。
        let plain = crate::dpapi::unprotect_electron_dpapi(&raw[5..])
            .or_else(|_| crate::dpapi::unprotect_user_blob(&raw[5..]))?;
        if plain.len() != 32 {
            return Err(VaultError::Format(
                "解出的 safeStorage 主密钥不是 32 字节".into(),
            ));
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&plain);
        Ok(Some(Self { key }))
    }

    pub fn decrypt_b64(&self, b64: &str) -> Result<String, VaultError> {
        let bytes = STANDARD
            .decode(b64.trim())
            .map_err(|e| VaultError::Format(e.to_string()))?;
        let plain = self.decrypt_bytes(&bytes)?;
        String::from_utf8(plain.to_vec()).map_err(|_| VaultError::Format("明文不是 UTF-8".into()))
    }

    pub fn decrypt_bytes(&self, bytes: &[u8]) -> Result<Vec<u8>, VaultError> {
        if bytes.len() < 31 || !bytes.starts_with(b"v10") {
            return Err(VaultError::Format("不是 v10 密文格式".into()));
        }
        let cipher =
            Aes256Gcm::new_from_slice(&self.key).map_err(|e| VaultError::Crypto(e.to_string()))?;
        let nonce: aes_gcm::Nonce<_> = (&bytes[3..15])
            .try_into()
            .map_err(|_| VaultError::Format("nonce 长度错误".into()))?;
        cipher
            .decrypt(&nonce, &bytes[15..])
            .map_err(|_| VaultError::Crypto("v10 密文 GCM 认证失败".into()))
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyPreview {
    pub source_dir: String,
    pub profiles: usize,
    pub credentials: usize,
    pub keys: usize,
    pub settings_present: bool,
    pub snippets_present: bool,
    pub history_present: bool,
    pub local_state_present: bool,
    pub source_exists: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub profiles_added: usize,
    pub credentials_added: usize,
    pub keys_added: usize,
    pub settings_imported: bool,
    pub snippets_imported: bool,
    pub history_imported: bool,
    pub failed: Vec<String>,
}

pub fn preview_legacy_dir(source_dir: &Path) -> Result<LegacyPreview, VaultError> {
    let credentials = read_legacy_credentials_file(source_dir)?.len();
    Ok(LegacyPreview {
        source_dir: source_dir.to_string_lossy().into_owned(),
        profiles: read_json_array(&source_dir.join("connections.json"))?.len(),
        credentials,
        keys: fs_list_bin_files(&source_dir.join("keys"))?.len(),
        settings_present: source_dir.join("settings.json").exists(),
        snippets_present: source_dir.join("snippets.json").exists(),
        history_present: source_dir.join("command-history.json").exists(),
        local_state_present: source_dir.join("Local State").exists(),
        source_exists: source_dir.join("connections.json").exists() || credentials > 0,
    })
}

fn read_json_array(path: &Path) -> Result<Vec<Value>, VaultError> {
    let Some(bytes) = read_optional(path)? else {
        return Ok(Vec::new());
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| VaultError::Format(format!("{}: {e}", path.display())))?;
    Ok(value.as_array().cloned().unwrap_or_default())
}

fn fs_list_bin_files(dir: &Path) -> Result<Vec<PathBuf>, VaultError> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    Ok(rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "bin"))
        .collect())
}

fn merge_setting_if_missing(target: &Path, source: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(source) else {
        return false;
    };
    let Ok(Value::Object(src_obj)) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    let mut dst_obj = std::fs::read_to_string(target)
        .ok()
        .and_then(|t| serde_json::from_str::<Map<String, Value>>(&t).ok())
        .unwrap_or_default();
    let mut changed = !target.exists();
    for (k, v) in src_obj {
        if k == "lockPinHash" || k == "lockPinEnabled" {
            continue;
        }
        if !dst_obj.contains_key(&k) {
            dst_obj.insert(k, v);
            changed = true;
        }
    }
    if changed {
        let _ = atomic_write_json(target, &Value::Object(dst_obj));
    }
    changed
}

struct SecretCollector {
    pending: Vec<(String, String, VaultEntryKind, String)>,
    plaintext_credential_ids: HashMap<(CredentialKind, String), String>,
}

impl SecretCollector {
    fn collect(&mut self, id: String, name: String, kind: CredentialKind, plain: String) -> String {
        let key = (kind, plain.clone());
        if let Some(existing_id) = self.plaintext_credential_ids.get(&key) {
            return existing_id.clone();
        }
        let vk = match kind {
            CredentialKind::Password => VaultEntryKind::Password,
            CredentialKind::Passphrase => VaultEntryKind::Passphrase,
        };
        self.pending.push((id.clone(), name, vk, plain.clone()));
        self.plaintext_credential_ids.insert(key, id.clone());
        id
    }

    fn flush(&self, target: &Path) -> Result<usize, VaultError> {
        put_raw_secret_batch(target, self.pending.clone())
    }
}

pub fn import_legacy_dir(source_dir: &Path, target_dir: &Path) -> Result<ImportReport, VaultError> {
    if let (Ok(a), Ok(b)) = (
        std::fs::canonicalize(source_dir),
        std::fs::canonicalize(target_dir),
    ) && a == b
    {
        return Err(VaultError::Format(
            "旧版数据目录不能与当前原生数据目录相同".into(),
        ));
    }
    std::fs::create_dir_all(target_dir).map_err(|e| crate::io_err(target_dir, e))?;
    let mut report = ImportReport::default();
    let decryptor = LegacyDecryptor::load(source_dir).ok().flatten();
    let mut collector = SecretCollector {
        pending: Vec::new(),
        plaintext_credential_ids: HashMap::new(),
    };

    for c in read_legacy_credentials_file(source_dir)? {
        match decrypt_any_secret(&c.secret_enc, decryptor.as_ref()) {
            Ok(plain) => {
                let label = if c.id.trim().is_empty() {
                    new_id()
                } else {
                    c.id.clone()
                };
                collector.collect(label, c.name.clone(), c.kind, plain);
            }
            Err(e) => report
                .failed
                .push(format!("凭据「{}」解密失败: {e}", c.name)),
        }
    }

    // 私钥：导入 `keys/index.json` + `keys/<id>.bin`，同时支持连接上的 `privateKeyPath` 文件。
    let mut pem_id_map: HashMap<String, String> = HashMap::new();
    let src_index: Vec<Value> = std::fs::read_to_string(source_dir.join("keys").join("index.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("keys").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    for k in &src_index {
        let (Some(id), Some(name)) = (
            k.get("id").and_then(Value::as_str),
            k.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        match std::fs::read(source_dir.join("keys").join(format!("{id}.bin"))) {
            Ok(raw) => {
                let pem = decryptor
                    .as_ref()
                    .and_then(|d| d.decrypt_bytes(&raw).ok())
                    .and_then(|b| String::from_utf8(b).ok());
                match pem {
                    Some(pem_text) => {
                        let src_name = k
                            .get("sourceFileName")
                            .and_then(Value::as_str)
                            .unwrap_or(name);
                        match import_key_bytes(
                            target_dir,
                            pem_text.as_bytes(),
                            name,
                            Some(src_name),
                            None,
                        ) {
                            Ok((meta, added)) => {
                                pem_id_map.insert(id.to_string(), meta.id.clone());
                                if added {
                                    report.keys_added += 1;
                                }
                            }
                            Err(e) => report
                                .failed
                                .push(format!("私钥「{name}」格式无效未导入：{e}")),
                        }
                    }
                    None => report.failed.push(format!("私钥「{name}」解密失败")),
                }
            }
            Err(_) => report.failed.push(format!("私钥「{name}」密文文件缺失")),
        }
    }

    let dst_conn_path = target_dir.join("connections.json");
    let mut dst_arr = read_json_array(&dst_conn_path)?;
    for p in read_json_array(&source_dir.join("connections.json"))? {
        let Some(mut obj) = p.as_object().cloned() else {
            continue;
        };
        if obj
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        {
            obj.insert("id".into(), Value::String(new_id()));
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if dst_arr
            .iter()
            .any(|v| v.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            continue;
        }
        convert_inline_secret(
            &mut obj,
            "secretEnc",
            "secretId",
            CredentialKind::Password,
            &decryptor,
            &mut collector,
            &mut report,
        );
        convert_inline_secret(
            &mut obj,
            "passphraseEnc",
            "passphraseId",
            CredentialKind::Passphrase,
            &decryptor,
            &mut collector,
            &mut report,
        );
        import_profile_key_path(source_dir, target_dir, &mut obj, &mut report);
        if let Some(pk_id) = obj
            .get("privateKeyId")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            if let Some(mapped) = pem_id_map.get(&pk_id) {
                obj.insert("privateKeyId".into(), Value::String(mapped.clone()));
                obj.remove("privateKeyPath");
            } else if obj.get("privateKeyPath").is_none() {
                obj.remove("privateKeyId");
            }
        }
        if obj.get("tmuxMode").is_none() {
            obj.insert("tmuxMode".into(), Value::String("off".into()));
        }
        dst_arr.push(Value::Object(obj));
        report.profiles_added += 1;
    }
    report.credentials_added = collector.flush(target_dir)?;
    crate::atomic_write_json(&dst_conn_path, &dst_arr)?;

    report.settings_imported = merge_setting_if_missing(
        &target_dir.join("settings.json"),
        &source_dir.join("settings.json"),
    );
    report.snippets_imported = copy_json_if_absent(
        &source_dir.join("snippets.json"),
        &target_dir.join("snippets.json"),
    ) | copy_json_if_absent(
        &source_dir.join("snippet-packs.json"),
        &target_dir.join("snippet-packs.json"),
    );
    report.history_imported = copy_json_if_absent(
        &source_dir.join("command-history.json"),
        &target_dir.join("command-history.json"),
    );
    Ok(report)
}

fn convert_inline_secret(
    obj: &mut Map<String, Value>,
    field: &str,
    ref_field: &str,
    kind: CredentialKind,
    decryptor: &Option<LegacyDecryptor>,
    collector: &mut SecretCollector,
    report: &mut ImportReport,
) {
    let Some(enc) = obj
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return;
    };
    if obj.get(ref_field).is_none() {
        match decrypt_any_secret(&enc, decryptor.as_ref()) {
            Ok(plain) => {
                let label = obj.get("name").and_then(Value::as_str).unwrap_or("连接");
                let suffix = if kind == CredentialKind::Passphrase {
                    " 的私钥口令"
                } else {
                    " 的密码"
                };
                let cred_id = collector.collect(new_id(), format!("{label}{suffix}"), kind, plain);
                obj.insert(ref_field.into(), Value::String(cred_id));
            }
            Err(_) => {
                let label = obj.get("name").and_then(Value::as_str).unwrap_or("连接");
                report
                    .failed
                    .push(format!("连接「{label}」内联密文解密失败"));
            }
        }
    }
    obj.remove(field);
}

fn import_profile_key_path(
    source_dir: &Path,
    target_dir: &Path,
    obj: &mut Map<String, Value>,
    report: &mut ImportReport,
) {
    if obj
        .get("privateKeyId")
        .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
    {
        return;
    }
    let Some(raw_path) = obj
        .get("privateKeyPath")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    let expanded = expand_home(&raw_path);
    let candidates = [PathBuf::from(&expanded), source_dir.join(&expanded)];
    if let Some(found) = candidates.iter().find(|p| p.is_file()) {
        let file_label = Path::new(&raw_path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "key".to_string());
        if let Ok((meta, added)) = import_key_bytes(
            target_dir,
            &std::fs::read(found).unwrap_or_default(),
            &file_label,
            None,
            None,
        ) {
            obj.insert("privateKeyId".into(), Value::String(meta.id));
            obj.remove("privateKeyPath");
            if obj.get("authKind").and_then(Value::as_str) == Some("auto") {
                obj.insert("authKind".into(), Value::String("key".into()));
            }
            if added {
                report.keys_added += 1;
            }
        }
    }
}

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/")
        && let Ok(home) = std::env::var("USERPROFILE")
    {
        return format!("{home}\\{}", rest.replace('/', "\\"));
    }
    path.to_string()
}

fn copy_json_if_absent(src: &Path, dst: &Path) -> bool {
    if !src.exists() || dst.exists() {
        return false;
    }
    let Ok(bytes) = std::fs::read(src) else {
        return false;
    };
    if serde_json::from_slice::<Value>(&bytes).is_err() {
        return false;
    }
    std::fs::write(dst, bytes).is_ok()
}

fn decrypt_any_secret(enc: &str, dec: Option<&LegacyDecryptor>) -> Result<String, VaultError> {
    if enc.starts_with("RT01:") {
        return crate::decrypt_rt01(enc);
    }
    let d = dec.ok_or_else(|| VaultError::Crypto("缺少 Local State 主密钥".into()))?;
    d.decrypt_b64(enc)
}

pub fn write_local_state_for_test(dir: &Path, raw_key: &[u8; 32]) -> Result<(), VaultError> {
    let mut raw = b"DPAPI".to_vec();
    raw.extend_from_slice(&crate::dpapi::protect_electron_dpapi_for_test(raw_key)?);
    let json = serde_json::json!({ "os_crypt": { "encrypted_key": STANDARD.encode(raw) } });
    std::fs::create_dir_all(dir).map_err(|e| crate::io_err(dir, e))?;
    atomic_write_json(&dir.join("Local State"), &json)
}

/// 辅助：为测试和 Node 兼容脚本构造 v10 密文。
pub fn encrypt_v10_for_test_with_key(raw_key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; 12];
    let _ = getrandom::fill(&mut nonce);
    let cipher = Aes256Gcm::new_from_slice(raw_key).unwrap();
    let ct = cipher.encrypt((&nonce).into(), plain).unwrap();
    let mut out = b"v10".to_vec();
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// 收集导入源中涉及的凭据 ID 集合（供备份/调试引用检查）。
pub fn referenced_credential_ids(conns: &[Value]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for item in conns {
        for f in ["secretId", "passphraseId"] {
            if let Some(s) = item.get(f).and_then(Value::as_str) {
                set.insert(s.to_string());
            }
        }
    }
    set
}
