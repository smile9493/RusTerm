use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;
use data_encoding::BASE64_MIME;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::PublicKey;
use russh::keys::known_hosts::learn_known_hosts_path;
use sha1::Sha1;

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
    if let Some(custom) = std::env::var_os("RUS_TERM_KNOWN_HOSTS").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(custom));
    }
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

fn hash_matches(entry: &str, target: &str) -> bool {
    // 与 russh 的 match_hostname 一致：|1|<base64 salt>|<base64 hmac_sha1(salt, host_port)>，host_port 为 22 时裸主机名、否则 [host]:port
    let Some(rest) = entry.strip_prefix("|1|") else {
        return false;
    };
    let Some((salt_b64, hash_b64)) = rest.split_once('|') else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (
        BASE64_MIME.decode(salt_b64.as_bytes()),
        BASE64_MIME.decode(hash_b64.as_bytes()),
    ) else {
        return false;
    };
    Hmac::<Sha1>::new_from_slice(&salt)
        .map(|mut h| {
            h.update(target.as_bytes());
            h.verify_slice(&hash).is_ok()
        })
        .unwrap_or(false)
}

/// 该 hostspec（可能逗号分隔多个条目，含 |1| 哈希形式）是否匹配这台主机
fn spec_matches_host(spec: &str, host: &str, port: u16) -> bool {
    let target = if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    };
    spec.split(',')
        .any(|entry| entry == target || hash_matches(entry, &target))
}

/// 删除该主机的全部条目（明文与 `|1|` 哈希形式都删），返回删除行数。
fn drop_host_lines(path: &Path, host: &str, port: u16) -> io::Result<usize> {
    let content = fs::read_to_string(path)?;
    let mut kept = String::with_capacity(content.len());
    let mut removed = 0usize;

    for line in content.lines() {
        let matched = line_hostspec(line).is_some_and(|spec| spec_matches_host(spec, host, port));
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

/// 检查指定（或默认）known_hosts：返回 (known, changed)
pub fn check_at(path: Option<&Path>, host: &str, port: u16, key: &PublicKey) -> (bool, bool) {
    match path {
        Some(p) => match russh::keys::check_known_hosts_path(host, port, key, p) {
            Ok(true) => (true, false),
            Ok(false) => (false, false),
            Err(russh::keys::Error::KeyChanged { .. }) => (false, true),
            Err(_) => (false, false),
        },
        None => match russh::keys::check_known_hosts(host, port, key) {
            Ok(true) => (true, false),
            Ok(false) => (false, false),
            Err(russh::keys::Error::KeyChanged { .. }) => (false, true),
            Err(_) => (false, false),
        },
    }
}

/// 把主机密钥写入 known_hosts；`replace = true` 用于密钥变更，先删旧条目再写，
/// 否则旧行会让后续每次连接都判定为 KeyChanged。`path` 为 None 用默认路径。
pub fn remember_at(
    path: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
    replace: bool,
) -> anyhow::Result<usize> {
    let mut removed = 0usize;
    if replace && path.exists() {
        removed = drop_host_lines(path, host, port)?;
    }
    learn_known_hosts_path(host, port, key, path)
        .map_err(|err| anyhow::anyhow!("写入 known_hosts 失败: {err}"))?;
    tracing::info!(host, port, removed, path = %path.display(), "host key recorded");
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_marked_hostspecs() {
        assert_eq!(
            line_hostspec("example.com ssh-ed25519 AAAA"),
            Some("example.com")
        );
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

    #[test]
    fn matches_hashed_entries_like_openssh() {
        // 用真实 HMAC-SHA1 生成 |1| 条目，确认能识别且不误判别的 host/端口
        let salt = b"0123456789abcdefghij";
        let target = "192.0.2.227";
        let mut h = Hmac::<Sha1>::new_from_slice(salt).unwrap();
        h.update(target.as_bytes());
        let mac = h.finalize().into_bytes();
        let entry = format!(
            "|1|{}|{}",
            BASE64_MIME.encode(salt),
            BASE64_MIME.encode(&mac)
        );

        assert!(spec_matches_host(&entry, "192.0.2.227", 22));
        assert!(!spec_matches_host(&entry, "192.0.2.228", 22));
        assert!(!spec_matches_host(&entry, "192.0.2.227", 2222));
    }

    #[test]
    fn matches_non_default_port_hashed_entry() {
        let salt = b"salty-value-for-test";
        let target = "[192.0.2.227]:2222";
        let mut h = Hmac::<Sha1>::new_from_slice(salt).unwrap();
        h.update(target.as_bytes());
        let mac = h.finalize().into_bytes();
        let entry = format!(
            "|1|{}|{}",
            BASE64_MIME.encode(salt),
            BASE64_MIME.encode(&mac)
        );

        assert!(spec_matches_host(&entry, "192.0.2.227", 2222));
        assert!(!spec_matches_host(&entry, "192.0.2.227", 22));
    }
}
