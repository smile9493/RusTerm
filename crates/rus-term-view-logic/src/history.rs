//! 按 `connKey` 隔离的命令历史持久化与脱敏（兼容 `command-history.json` 与 `app/src/main.ts`）。

use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const HISTORY_MAX_ENTRIES: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub command: String,
    pub ts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "connKey")]
    pub conn_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "profileId")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewHistoryEntry<'a> {
    pub command: &'a str,
    pub conn_key: &'a str,
    pub profile_id: Option<&'a str>,
    pub host: Option<&'a str>,
    pub name: Option<&'a str>,
    pub group: Option<&'a str>,
    pub source: &'a str,
}

pub fn history_file(root: &Path) -> PathBuf {
    root.join("command-history.json")
}

/// 口令参数脱敏（不误伤 `ssh -p 22`）：`--password` / `password=` / `sshpass -p` / `mysql -p`。
pub fn mask_sensitive_cmd(cmd: &str) -> String {
    let patterns = [
        (r"(?i)((?:--password|password|passwd)\s*=\s*)\S+", "$1***"),
        (r"(?i)((?:--password|sshpass\s+-p)\s+)\S+", "$1***"),
        (r"(?i)(mysql[^\n;]*?\s-p)(\S+)", "${1}***"),
    ];
    let mut out = cmd.to_string();
    for (pat, rep) in patterns {
        if let Ok(re) = Regex::new(pat) {
            out = re.replace_all(&out, rep).into_owned();
        }
    }
    out
}

pub fn read_history(root: &Path) -> Vec<HistoryEntry> {
    let Ok(text) = std::fs::read_to_string(history_file(root)) else {
        return Vec::new();
    };
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    raw.as_array()
        .into_iter()
        .flatten()
        .filter(|v| {
            v.get("command").and_then(|c| c.as_str()).is_some()
                && v.get("ts").and_then(|t| t.as_i64()).is_some()
        })
        .filter_map(|v| serde_json::from_value::<HistoryEntry>(v.clone()).ok())
        .collect()
}

pub fn write_history(root: &Path, list: &[HistoryEntry]) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    std::fs::write(history_file(root), bytes).map_err(|e| format!("写入命令历史失败：{e}"))
}

fn entry_matches_conn(x: &HistoryEntry, conn_key: &str, profile_id: Option<&str>) -> bool {
    if !conn_key.is_empty() {
        if let Some(ck) = x.conn_key.as_deref().filter(|s| !s.is_empty()) {
            return ck == conn_key;
        }
        return profile_id.is_some() && x.profile_id.as_deref() == profile_id;
    }
    profile_id.is_some() && x.profile_id.as_deref() == profile_id
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 追加历史（返回 `false` 表示被跳过：过短、私钥内容或锁屏拒绝）。
pub fn add_history_entry(
    root: &Path,
    input: NewHistoryEntry<'_>,
    locked: bool,
) -> Result<bool, String> {
    if locked {
        return Ok(false);
    }
    let raw = input.command.trim_end_matches(['\r', '\n']).trim();
    if raw.chars().count() < 2
        || regex::Regex::new("(?i)PRIVATE KEY").is_ok_and(|re| re.is_match(raw))
    {
        return Ok(false);
    }
    let cmd = mask_sensitive_cmd(raw);
    let conn_key = input.conn_key.trim().to_string();
    let mut list: Vec<HistoryEntry> = read_history(root)
        .into_iter()
        .filter(|x| {
            if !conn_key.is_empty() {
                !entry_matches_conn(x, &conn_key, input.profile_id) || x.command != cmd
            } else {
                !(x.command == cmd
                    && x.group.as_deref().unwrap_or("") == input.group.unwrap_or("")
                    && x.conn_key.is_none())
            }
        })
        .collect();
    list.insert(
        0,
        HistoryEntry {
            command: cmd,
            ts: now_millis(),
            conn_key: (!conn_key.is_empty()).then_some(conn_key),
            profile_id: input.profile_id.map(str::to_string),
            host: input.host.map(str::to_string),
            name: input.name.map(str::to_string),
            group: input.group.map(str::to_string),
            source: (input.source == "startup").then(|| "startup".to_string()),
        },
    );
    list.truncate(HISTORY_MAX_ENTRIES);
    write_history(root, &list)?;
    Ok(true)
}

pub fn list_history_for_conn(
    root: &Path,
    conn_key: &str,
    profile_id: Option<&str>,
    query: &str,
    limit: usize,
    locked: bool,
) -> Vec<HistoryEntry> {
    if locked {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    read_history(root)
        .into_iter()
        .filter(|x| entry_matches_conn(x, conn_key, profile_id))
        .filter(|x| q.is_empty() || x.command.to_lowercase().contains(&q))
        .take(limit.clamp(1, 500))
        .collect()
}

pub fn search_history_all(
    root: &Path,
    query: &str,
    limit: usize,
    locked: bool,
) -> Vec<HistoryEntry> {
    if locked {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    read_history(root)
        .into_iter()
        .filter(|x| {
            q.is_empty()
                || x.command.to_lowercase().contains(&q)
                || x.name.as_deref().unwrap_or("").to_lowercase().contains(&q)
                || x.host.as_deref().unwrap_or("").to_lowercase().contains(&q)
        })
        .take(limit.clamp(1, 500))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masking_preserves_port_flag_and_isolates_conn_key() {
        assert_eq!(
            mask_sensitive_cmd("ssh -p 22 ops@example"),
            "ssh -p 22 ops@example"
        );
        assert_eq!(
            mask_sensitive_cmd("sshpass -p s3cr3t ssh host"),
            "sshpass -p *** ssh host"
        );
        assert_eq!(
            mask_sensitive_cmd("mysql -uroot -psecret db"),
            "mysql -uroot -p*** db"
        );
        assert_eq!(
            mask_sensitive_cmd("cmd --password=hunter2"),
            "cmd --password=***"
        );

        let root = std::env::temp_dir().join(format!("rus-term-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for cmd in ["echo one", "echo two", "mysql -uroot -psecret db"] {
            add_history_entry(
                &root,
                NewHistoryEntry {
                    command: cmd,
                    conn_key: "id:c1",
                    profile_id: Some("c1"),
                    host: Some("192.0.2.1"),
                    name: Some("A"),
                    group: None,
                    source: "user",
                },
                false,
            )
            .unwrap();
        }
        add_history_entry(
            &root,
            NewHistoryEntry {
                command: "secret-cmd-on-other",
                conn_key: "id:c2",
                profile_id: Some("c2"),
                host: Some("192.0.2.2"),
                name: Some("B"),
                group: None,
                source: "user",
            },
            false,
        )
        .unwrap();
        let c1 = list_history_for_conn(&root, "id:c1", Some("c1"), "", 200, false);
        assert_eq!(c1.len(), 3);
        assert!(c1[0].command.contains("-p***"));
        let c2 = list_history_for_conn(&root, "id:c2", Some("c2"), "", 200, false);
        assert_eq!(c2.len(), 1);
        assert!(list_history_for_conn(&root, "id:c1", Some("c1"), "", 200, true).is_empty());
        assert!(search_history_all(&root, "other", 100, false).len() == 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
