use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;
use russh::keys::known_hosts::learn_known_hosts_path;
use russh::keys::PublicKey;

/// 与 russh 内部 std::env::home_dir() 完全一致：Windows 用 USERPROFILE，Unix 用 HOME。
/// 写错目录会导致下次校验读的还是旧文件，持久化「看似不生效」。
#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

pub fn known_hosts_path() -> anyhow::Result<PathBuf> {
    let home = home_dir().context("no home directory for known_hosts")?;
    Ok(home.join(".ssh").join("known_hosts"))
}

fn line_hostspec(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut fields = trimmed.split_whitespace();
    let first = fields.next()?;
    // `@cert-authority host key` / `! revoked host key`：主机列表在第二个字段
    if first.starts_with('@') || first.starts_with('!') {
        fields.next()
    } else {
        Some(first)
    }
}

/// 删除该主机的明文条目，返回删除行数。
/// `|1|` 哈希条目无法在不引入 HMAC 依赖的情况下匹配，故不触碰。
fn drop_host_lines(path: &Path, host: &str, port: u16) -> io::Result<usize> {
    let content = fs::read_to_string(path)?;
    let bracketed = format!("[{host}]:{port}");
    let mut kept = String::with_capacity(content.len());
    let mut removed = 0usize;

    for line in content.lines() {
        let matched = line_hostspec(line).is_some_and(|spec| {
            spec.split(',')
                .any(|entry| entry == host || entry == bracketed)
        });
        if matched {
            removed += 1;
            continue;
        }
        kept.push_str(line);
        kept.push('\n');
    }

    fs::write(path, kept)?;
    Ok(removed)
}

/// 把主机密钥写入 known_hosts；`replace = true` 用于密钥变更，先删旧条目再写，
/// 否则旧行会让后续每次连接都判定为 KeyChanged。
pub fn remember(
    host: &str,
    port: u16,
    key: &PublicKey,
    replace: bool,
) -> anyhow::Result<usize> {
    let path = known_hosts_path()?;
    let mut removed = 0usize;
    if replace && path.exists() {
        removed = drop_host_lines(&path, host, port)?;
    }
    learn_known_hosts_path(host, port, key, &path)
        .map_err(|err| anyhow::anyhow!("写入 known_hosts 失败: {err}"))?;
    tracing::info!(host, port, removed, path = %path.display(), "host key recorded");
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_marked_hostspecs() {
        assert_eq!(line_hostspec("example.com ssh-ed25519 AAAA"), Some("example.com"));
        assert_eq!(
            line_hostspec("[example.com]:2222 ssh-ed25519 AAAA"),
            Some("[example.com]:2222")
        );
        assert_eq!(
            line_hostspec("@cert-authority example.com ssh-ed25519 AAAA"),
            Some("example.com")
        );
        assert_eq!(line_hostspec("# comment"), None);
        assert_eq!(line_hostspec("   "), None);
    }
}
