//! 本地 JSON 存储：原子替换、保留旧凭据引用字段、损坏文件防覆盖保护。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::model::{AppSettings, ConnectionProfile, new_uuid_v4};
use crate::workspace::{WorkspaceState, sanitize_workspace};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("读写文件失败 {0}: {1}")]
    Io(String, io::Error),
    #[error("解析 JSON 失败 {0}: {1}")]
    Json(String, serde_json::Error),
    #[error("{0}")]
    Message(String),
}

fn io_err(path: &Path, e: io::Error) -> StorageError {
    StorageError::Io(path.display().to_string(), e)
}

/// 原子写 JSON：先写同目录 `.tmp` 再 rename，避免半写损坏。
pub fn atomic_write_json<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| StorageError::Json(path.display().to_string(), e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes).map_err(|e| io_err(&tmp, e))?;
    replace_file(&tmp, path).map_err(|e| io_err(path, e))
}

#[cfg(windows)]
fn replace_file(tmp: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    let from: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: from/to 为有效以 NUL 结尾的 UTF-16 路径，调用期间指针有效。
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(tmp, dst)
}

#[derive(Clone, Debug)]
pub struct DataPaths {
    pub root: PathBuf,
}

impl DataPaths {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn connections_file(&self) -> PathBuf {
        self.root.join("connections.json")
    }

    pub fn workspace_file(&self) -> PathBuf {
        self.root.join("workspace.json")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn known_hosts_file(&self) -> PathBuf {
        self.root.join("known_hosts")
    }
}

/// `connections.json` 中一条记录：保留原始对象以携带 `secretId`/`privateKeyId` 等未迁移字段。
#[derive(Clone, Debug)]
pub struct StoredConnection {
    pub profile: ConnectionProfile,
    raw: Map<String, Value>,
}

impl StoredConnection {
    pub fn from_raw(raw: Map<String, Value>) -> Option<Self> {
        let value = Value::Object(raw.clone());
        let profile = serde_json::from_value::<ConnectionProfile>(value)
            .ok()?
            .sanitized()?;
        Some(Self { profile, raw })
    }

    pub fn raw_field(&self, key: &str) -> Option<&Value> {
        self.raw.get(key)
    }

    pub fn raw_object(&self) -> &Map<String, Value> {
        &self.raw
    }

    pub fn raw_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.raw
    }

    pub fn with_raw_entry(mut self, key: &str, value: Option<Value>) -> Self {
        match value {
            Some(v) => {
                self.raw.insert(key.to_string(), v);
            }
            None => {
                self.raw.remove(key);
            }
        }
        self
    }

    pub fn has_legacy_key_only(&self) -> bool {
        self.raw_field("privateKeyId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
            && self.profile.private_key_path.is_none()
    }

    pub fn clone_without_secrets(&self, new_id: String) -> Self {
        let mut raw = self.raw.clone();
        for k in [
            "secretId",
            "secretEnc",
            "privateKeyId",
            "passphraseId",
            "passphraseEnc",
        ] {
            raw.remove(k);
        }
        raw.insert("id".into(), Value::String(new_id));
        Self {
            profile: self.profile.clone(),
            raw,
        }
    }

    pub fn to_merged_value(&self) -> Value {
        let mut merged = self.raw.clone();
        let clean = serde_json::to_value(&self.profile).unwrap_or(Value::Object(Map::new()));
        if let Value::Object(obj) = clean {
            for (k, v) in obj {
                merged.insert(k, v);
            }
        }
        for optional_key in [
            "port",
            "username",
            "privateKeyPath",
            "proxyJump",
            "group",
            "startupCommand",
            "tmuxSession",
            "countryCode",
            "envLevel",
        ] {
            if !self.profile_has_optional(optional_key) {
                merged.remove(optional_key);
            }
        }
        Value::Object(merged)
    }

    fn profile_has_optional(&self, key: &str) -> bool {
        let p = &self.profile;
        match key {
            "port" => p.port.is_some(),
            "username" => p.username.is_some(),
            "privateKeyPath" => p.private_key_path.is_some(),
            "proxyJump" => p.proxy_jump.is_some(),
            "group" => p.group.is_some(),
            "startupCommand" => p.startup_command.is_some(),
            "tmuxSession" => p.tmux_session.is_some(),
            "countryCode" => p.country_code.is_some(),
            "envLevel" => p.env_level.is_some(),
            _ => false,
        }
    }
}

/// 读取连接列表。文件不存在返回空列表；文件损坏返回错误（调用方不得随后自动覆盖）。
pub fn load_connections(paths: &DataPaths) -> Result<Vec<StoredConnection>, StorageError> {
    let path = paths.connections_file();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| StorageError::Json(path.display().to_string(), e))?;
    let arr = parsed
        .as_array()
        .ok_or_else(|| StorageError::Message("connections.json 顶层不是数组".into()))?;
    let mut out = Vec::new();
    let mut changed = false;
    for item in arr {
        if let Some(obj) = item.as_object() {
            let mut obj = obj.clone();
            if obj
                .get("id")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
            {
                obj.insert("id".into(), Value::String(new_uuid_v4()));
                changed = true;
            }
            if let Some(conn) = StoredConnection::from_raw(obj) {
                out.push(conn);
            }
        }
    }
    if changed {
        let values: Vec<Value> = out.iter().map(StoredConnection::to_merged_value).collect();
        atomic_write_json(&path, &values)?;
    }
    Ok(out)
}

pub fn save_connections(paths: &DataPaths, items: &[StoredConnection]) -> Result<(), StorageError> {
    save_connections_values(paths, &merged_values(items))
}

pub fn merged_values(items: &[StoredConnection]) -> Vec<Value> {
    items
        .iter()
        .map(StoredConnection::to_merged_value)
        .collect()
}

/// 供防抖线程直接排队的 JSON 值写入（connections.json 顶层为数组）。
pub fn save_connections_values(paths: &DataPaths, values: &[Value]) -> Result<(), StorageError> {
    atomic_write_json(&paths.connections_file(), values)
}

impl StoredConnection {
    pub fn with_profile(&self, profile: ConnectionProfile) -> Self {
        Self {
            profile,
            raw: self.raw.clone(),
        }
    }
}

pub fn load_workspace(paths: &DataPaths) -> Result<WorkspaceState, StorageError> {
    let path = paths.workspace_file();
    if !path.exists() {
        return Ok(WorkspaceState::default());
    }
    let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
    let raw: Value = serde_json::from_str(&text)
        .map_err(|e| StorageError::Json(path.display().to_string(), e))?;
    Ok(sanitize_workspace(&raw))
}

pub fn save_workspace(paths: &DataPaths, ws: &WorkspaceState) -> Result<(), StorageError> {
    atomic_write_json(&paths.workspace_file(), ws)
}

pub fn load_settings(paths: &DataPaths) -> Result<AppSettings, StorageError> {
    let path = paths.settings_file();
    if !path.exists() {
        return Ok(AppSettings::default());
    }
    let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
    let raw: Value = serde_json::from_str(&text)
        .map_err(|e| StorageError::Json(path.display().to_string(), e))?;
    if !raw.is_object() {
        return Err(StorageError::Message("settings.json 顶层不是对象".into()));
    }
    let mut settings: AppSettings = serde_json::from_value::<AppSettings>(raw.clone())
        .map_err(|e| StorageError::Json(path.display().to_string(), e))?
        .sanitized();
    if raw
        .get("preferProfileTitle")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        settings.tab_title_mode = crate::model::TabTitleMode::Profile;
    }
    Ok(settings)
}

/// 更新 `settings.json` 中的原生设置字段，同时保留旧版其它设置键（主题、字号等）。
pub fn save_settings(paths: &DataPaths, settings: &AppSettings) -> Result<(), StorageError> {
    let path = paths.settings_file();
    let mut merged = if path.exists() {
        let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
        match serde_json::from_str::<Map<String, Value>>(&text) {
            Ok(map) => map,
            Err(e) => return Err(StorageError::Json(path.display().to_string(), e)),
        }
    } else {
        Map::new()
    };
    if let Ok(Value::Object(obj)) = serde_json::to_value(settings) {
        for (k, v) in obj {
            merged.insert(k, v);
        }
    }
    atomic_write_json(&path, &Value::Object(merged))
}

enum WriteCmd {
    Queue { path: PathBuf, value: Value },
    Flush { reply: std::sync::mpsc::Sender<()> },
}

/// 后台防抖写入器：默认 350 ms 合并多次修改；`flush_now` 立即落盘所有待写文件。
pub struct DebouncedStorage {
    tx: std::sync::mpsc::Sender<WriteCmd>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl DebouncedStorage {
    pub fn new() -> Self {
        Self::with_delay(std::time::Duration::from_millis(350))
    }

    pub fn with_delay(delay: std::time::Duration) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<WriteCmd>();
        let handle = std::thread::Builder::new()
            .name("rus-term-storage".into())
            .spawn(move || {
                let mut pending: std::collections::BTreeMap<PathBuf, Value> =
                    std::collections::BTreeMap::new();
                loop {
                    match rx.recv_timeout(delay) {
                        Ok(WriteCmd::Queue { path, value }) => {
                            pending.insert(path, value);
                        }
                        Ok(WriteCmd::Flush { reply }) => {
                            write_batch(&pending);
                            pending.clear();
                            let _ = reply.send(());
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            write_batch(&pending);
                            pending.clear();
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            write_batch(&pending);
                            break;
                        }
                    }
                }
            })
            .ok();
        Self { tx, handle }
    }

    pub fn queue<T: Serialize>(&self, path: PathBuf, value: &T) {
        if let Ok(v) = serde_json::to_value(value) {
            let _ = self.tx.send(WriteCmd::Queue { path, value: v });
        }
    }

    pub fn flush_now(&self) {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        if self.tx.send(WriteCmd::Flush { reply: reply_tx }).is_ok() {
            let _ = reply_rx.recv_timeout(std::time::Duration::from_secs(3));
        }
    }
}

impl Default for DebouncedStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DebouncedStorage {
    fn drop(&mut self) {
        self.flush_now();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn write_batch(pending: &std::collections::BTreeMap<PathBuf, Value>) {
    for (path, value) in pending {
        if let Err(err) = atomic_write_json(path, value) {
            tracing::warn!(path = %path.display(), error = %err, "后台 JSON 写入失败");
        }
    }
}
