//! 解析 `~/.ssh/config` 具体别名（跳过通配符），供设置页预览后创建或匹配已有连接。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 一条来自 `~/.ssh/config` 的具体 `Host` 条目（不含 `*`/`?` 通配段）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConfigAlias {
    pub alias: String,
    pub host_name: String,
    pub user: String,
    pub port: u16,
    pub identity_files: Vec<String>,
    pub proxy_jump: String,
    pub matched_profile_id: Option<String>,
}

/// 读取默认 `~/.ssh/config` 并解析具体别名；可选传入已有连接 `(id, name, host)` 列表做匹配。
pub fn read_home_ssh_config(existing: &[(String, String, String)]) -> Vec<SshConfigAlias> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let path = home.join(".ssh").join("config");
    parse_ssh_config_file(&path, &home, existing)
}

pub fn parse_ssh_config_file(
    path: &Path,
    home: &Path,
    existing: &[(String, String, String)],
) -> Vec<SshConfigAlias> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut entries: Vec<SshConfigAlias> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, val) = match line.split_once(char::is_whitespace) {
            Some((k, v)) => (k.to_ascii_lowercase(), v.trim().trim_matches('"')),
            None => continue,
        };
        match key.as_str() {
            "host" => {
                current.clear();
                for h in val.split_whitespace() {
                    if h.contains('*') || h.contains('?') || h.starts_with('!') {
                        continue;
                    }
                    entries.push(SshConfigAlias {
                        alias: h.to_string(),
                        host_name: h.to_string(),
                        port: 22,
                        ..Default::default()
                    });
                    current.push(entries.len() - 1);
                }
            }
            "hostname" => {
                for &idx in &current {
                    entries[idx].host_name = val.to_string();
                }
            }
            "user" => {
                for &idx in &current {
                    entries[idx].user = val.to_string();
                }
            }
            "port" => {
                if let Ok(p) = val.parse::<u16>()
                    && p > 0
                {
                    for &idx in &current {
                        entries[idx].port = p;
                    }
                }
            }
            "identityfile" => {
                let expanded = expand_identity_path(val, home);
                for &idx in &current {
                    if !entries[idx].identity_files.contains(&expanded) {
                        entries[idx].identity_files.push(expanded.clone());
                    }
                }
            }
            "proxyjump" => {
                for &idx in &current {
                    entries[idx].proxy_jump = val.to_string();
                }
            }
            _ => {}
        }
    }
    for entry in &mut entries {
        entry.matched_profile_id = existing
            .iter()
            .find(|(_, name, host)| {
                name.eq_ignore_ascii_case(&entry.alias) || host.eq_ignore_ascii_case(&entry.alias)
            })
            .map(|(id, _, _)| id.clone());
    }
    entries
}

fn expand_identity_path(val: &str, home: &Path) -> String {
    if let Some(rest) = val.strip_prefix("~/").or_else(|| val.strip_prefix("~\\")) {
        return home.join(rest).to_string_lossy().into_owned();
    }
    val.to_string()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}
