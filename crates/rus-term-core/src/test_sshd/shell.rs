use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex as AsyncMutex;

use super::sftp::virtual_to_local;
use super::tmux::MockTmuxState;

pub const PROMPT: &str = "test@localhost:/$ ";

fn decode_base64_simple(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for &b in input.as_bytes() {
        if b == b'=' {
            break;
        }
        let val = TABLE.iter().position(|&x| x == b)? as u32;
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

fn try_exec_deploy_script(cmd: &str) -> Option<(String, i32)> {
    if !cmd.contains("RUS_TERM_DEPLOY_OK") || !cmd.contains("authorized_keys") {
        return None;
    }
    let marker = "| base64 -d";
    let pos = cmd.find(marker)?;
    let before = &cmd[..pos];
    let q2 = before.rfind('\'')?;
    let rest = &before[..q2];
    let q1 = rest.rfind('\'')?;
    let decoded = String::from_utf8(decode_base64_simple(&rest[q1 + 1..])?).ok()?;
    let line = decoded.trim().to_string();
    if !(line.starts_with("ssh-ed25519 ") || line.starts_with("ssh-rsa ")) {
        return Some(("invalid pubkey\n".into(), 1));
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    let ssh_dir = Path::new(&home).join(".ssh");
    std::fs::create_dir_all(&ssh_dir).ok()?;
    let ak = ssh_dir.join("authorized_keys");
    let existing = std::fs::read_to_string(&ak).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == line) {
        let next = format!("{existing}{line}\n");
        std::fs::write(&ak, next).ok()?;
    }
    Some((format!("{line}\nRUS_TERM_DEPLOY_OK\n"), 0))
}

fn sample_probe_stdout() -> String {
    "HOST rus-term-test-sshd\nCPU 100 0 100 800 0 0 0 0 0 0\nMemTotal 8388608\nMemAvailable 4194304\nNET 1024 2048\nDISK 10000000 5000000\nUPTIME 3600\nLOAD 0.01 0.02 0.03\nPROCS 42\nUNAME Linux rus-term-test\n".into()
}

fn color_demo() -> String {
    let mut s = String::from("16色:\r\n");
    for i in 0..8 {
        s.push_str(&format!("\x1b[3{i}mC{i}\x1b[0m \x1b[4{i}m  \x1b[0m "));
    }
    s.push_str("\r\n256色:\r\n");
    for i in (16..232).step_by(6) {
        s.push_str(&format!("\x1b[48;5;{i}m {i} \x1b[0m"));
    }
    s.push_str("\r\nTrueColor 渐变:\r\n");
    for i in 0..16u8 {
        s.push_str(&format!(
            "\x1b[38;2;{};{};{}m█\x1b[0m",
            i * 16,
            255 - i * 16,
            128
        ));
    }
    s.push_str("\r\n颜色演示结束\r\n");
    s
}

fn cjk_demo() -> String {
    "中文宽字符对齐测试\r\n\
     第一行：你好世界\r\n\
     第二行：中文ABC混排中文DEF混排\r\n\
     第三行：0123456789ABCDEFGHIJ中文GHIJKLMNOPQR\r\n\
     第四行：αβγδ 表格 | 中文列A | 中文列B |\r\n\
     第五行：     | 短值     | 长一点的值 |\r\n"
        .into()
}

fn ascii_table() -> String {
    "+------+--------------------+-------+\r\n\
     | Col1 | Name               | Value |\r\n\
     +------+--------------------+-------+\r\n\
     |    1 | alpha              |   100 |\r\n\
     |    2 | beta               |   200 |\r\n\
     |    3 | gamma              |   300 |\r\n\
     +------+--------------------+-------+\r\n"
        .into()
}

fn ls_long(root: &Path, target: &str) -> String {
    let local = virtual_to_local(root, target);
    let mut names: Vec<String> = std::fs::read_dir(&local)
        .ok()
        .into_iter()
        .flat_map(|rd| rd.flatten())
        .map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() {
                format!("{n}/")
            } else {
                n
            }
        })
        .collect();
    names.sort();
    let mut out = format!("total {}\r\n", names.len());
    for n in names {
        out.push_str(&format!("-rw-r--r-- 1 test users 128 Dec 27 12:00 {n}\r\n"));
    }
    out
}

pub type ShellResult = (String, i32, Option<String>, bool);

fn split_compound(cmd: &str) -> Vec<(String, Option<&str>)> {
    let mut parts: Vec<(String, Option<&str>)> = Vec::new();
    let bytes = cmd.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: u8 = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = b;
            i += 1;
            continue;
        }
        if b == b';' {
            parts.push((cmd[start..i].to_string(), Some(";")));
            start = i + 1;
        } else if b == b'&' && i + 1 < bytes.len() && bytes[i + 1] == b'&' {
            parts.push((cmd[start..i].to_string(), Some("&&")));
            start = i + 2;
            i += 1;
        } else if b == b'|' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
            parts.push((cmd[start..i].to_string(), Some("||")));
            start = i + 2;
            i += 1;
        }
        i += 1;
    }
    parts.push((cmd[start..].to_string(), None));
    parts
}

fn run_compound(
    parts: Vec<(String, Option<&str>)>,
    root: &Path,
    cwd: &str,
    size: (u32, u32),
    tmux: Option<&Arc<AsyncMutex<MockTmuxState>>>,
) -> ShellResult {
    let mut last_out = String::new();
    let mut last_code = 0;
    let mut prev_op: Option<&str> = None;
    for (part, next_op) in &parts {
        if let Some(op) = prev_op
            && ((op == "&&" && last_code != 0) || (op == "||" && last_code == 0))
        {
            prev_op = *next_op;
            continue;
        }
        let (o, c, _, ex) = run_shell_command(part, root, cwd, size, tmux);
        last_out.push_str(&o);
        last_code = c;
        prev_op = *next_op;
        if ex {
            return (last_out, last_code, None, true);
        }
    }
    (last_out, last_code, None, false)
}

#[allow(clippy::too_many_lines)]
pub fn run_shell_command(
    cmd_raw: &str,
    root: &Path,
    cwd: &str,
    size: (u32, u32),
    tmux: Option<&Arc<AsyncMutex<MockTmuxState>>>,
) -> ShellResult {
    let cmd = cmd_raw.trim();
    if cmd.is_empty() {
        return (String::new(), 0, None, false);
    }
    if let Some((out, code)) = try_exec_deploy_script(cmd) {
        return (out, code, None, false);
    }
    if cmd.contains(';') || cmd.contains("&&") || cmd.contains("||") {
        return run_compound(split_compound(cmd), root, cwd, size, tmux);
    }
    match cmd {
        "false" => return (String::new(), 1, None, false),
        "uname" | "uname -a" => {
            return (
                "Linux rus-term-test 6.1.0 x86_64 GNU/Linux\n".into(),
                0,
                None,
                false,
            );
        }
        "hostname" => return ("rus-term-test\n".into(), 0, None, false),
        "cjk" | "中文" => return (cjk_demo(), 0, None, false),
        "table" => return (ascii_table(), 0, None, false),
        "colors" => return (color_demo(), 0, None, false),
        "altscreen" => {
            return (
                "\x1b[?1049h\x1b[H\x1b[2J\x1b[2;5H全屏程序 ALTSCREEN 第 1 行\x1b[4;5H中文宽字符第二行（按 q 退出）\x1b[3J"
                    .into(),
                0,
                None,
                false,
            );
        }
        _ => {}
    }
    if cmd.starts_with("altscreen") {
        // 纯进入 alt screen 供宽字符渲染测试（不退出）
        return ("\x1b[?1049h\x1b[H\x1b[2JALTSCREEN 宽字符测试：你好，终端！第 1 行\r\nLine 2: 中文ABC中文DEF\r\n".into(), 0, None, false);
    }
    if let Some(rest) = cmd.strip_prefix("exit") {
        return (String::new(), rest.trim().parse().unwrap_or(0), None, true);
    }
    if let Some(rest) = cmd.strip_prefix("sha256sum") {
        let p = rest
            .trim()
            .trim_start_matches("--")
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        let full = virtual_to_local(root, p);
        return match std::fs::read(&full) {
            Ok(bytes) => {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(&bytes);
                (format!("{:x}  {p}\n", h.finalize()), 0, None, false)
            }
            Err(e) => (format!("sha256sum: {p}: {e}\n"), 1, None, false),
        };
    }
    if cmd.starts_with("sh -c ") || cmd.starts_with("bash -c ") {
        let inner = cmd
            .split_once("-c")
            .map(|x| x.1)
            .unwrap_or("")
            .trim()
            .trim_matches('\'')
            .trim_matches('"');
        return run_shell_command(inner, root, cwd, size, tmux);
    }
    if let Some(rest) = cmd.strip_prefix("osc52-test") {
        return (format!("\x1b]52;c;{}\x07", rest.trim()), 0, None, false);
    }
    if let Some(rest) = cmd.strip_prefix("osc7") {
        let p = if rest.trim().is_empty() {
            "/tmp/demo"
        } else {
            rest.trim()
        };
        return (
            format!("\x1b]7;file://localhost{p}\x07osc7 set\r\n"),
            0,
            Some(p.to_string()),
            false,
        );
    }
    if cmd.starts_with("mkdir ") {
        let target = cmd
            .trim_start_matches("mkdir")
            .trim()
            .trim_start_matches("-p")
            .trim();
        return match std::fs::create_dir_all(virtual_to_local(root, target)) {
            Ok(()) => (String::new(), 0, None, false),
            Err(e) => (format!("mkdir: {e}\n"), 1, None, false),
        };
    }
    if cmd == "cat" || cmd.starts_with("cat ") {
        let target = cmd.trim_start_matches("cat").trim();
        return match std::fs::read_to_string(virtual_to_local(root, target)) {
            Ok(s) => (format!("{}\r\n", s.trim_end()), 0, None, false),
            Err(e) => (format!("cat: {target}: {e}\r\n"), 1, None, false),
        };
    }
    if cmd.starts_with("rm ") {
        let target = cmd
            .split_whitespace()
            .filter(|w| !w.starts_with('-'))
            .nth(1)
            .unwrap_or("");
        let full = virtual_to_local(root, target);
        let res = if full.is_dir() {
            std::fs::remove_dir_all(&full)
        } else {
            std::fs::remove_file(&full)
        };
        return match res {
            Ok(()) => (String::new(), 0, None, false),
            Err(e) => (
                format!("rm: cannot remove '{target}': {e}\r\n"),
                1,
                None,
                false,
            ),
        };
    }
    if cmd.starts_with("echo ")
        && let Some(gt) = cmd.find('>')
    {
        let content = cmd[5..gt]
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string()
            + "\n";
        let target = cmd[gt + 1..].trim().trim_matches('"').trim_matches('\'');
        let full = virtual_to_local(root, target);
        if let Some(parent) = full.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return match std::fs::write(&full, content.as_bytes()) {
            Ok(()) => (String::new(), 0, None, false),
            Err(e) => (format!("echo: {e}\n"), 1, None, false),
        };
    }
    if (cmd == "command -v tmux" || cmd.starts_with("tmux "))
        && let Some(t) = tmux
    {
        let (out, code) = t.blocking_lock().exec_tmux(cmd);
        return (out, code, None, false);
    }
    if cmd.contains("/proc/stat") && cmd.contains("MemTotal") {
        return (sample_probe_stdout(), 0, None, false);
    }
    let mut parts = cmd.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    match head {
        "echo" => (
            format!("{}\r\n", rest.trim_matches('"').trim_matches('\'')),
            0,
            None,
            false,
        ),
        "osc-title" => {
            let t = if rest.is_empty() {
                "vim /tmp/notes.txt"
            } else {
                rest
            };
            (
                format!("\x1b]2;{t}\x07<title set: {t}>\r\n"),
                0,
                None,
                false,
            )
        }
        "stty" if rest.starts_with("size") => {
            (format!("{} {}\r\n", size.1, size.0), 0, None, false)
        }
        "pwd" => (format!("{cwd}\r\n"), 0, None, false),
        "ls" if rest.starts_with("-la") || rest.starts_with("-l") => {
            let target = rest
                .trim_start_matches("-la")
                .trim_start_matches("-l")
                .trim();
            (
                ls_long(root, if target.is_empty() { cwd } else { target }),
                0,
                None,
                false,
            )
        }
        "ls" => {
            let target = if rest.is_empty() { cwd } else { rest };
            let local = virtual_to_local(root, target);
            let mut names: Vec<String> = std::fs::read_dir(&local)
                .ok()
                .into_iter()
                .flat_map(|rd| rd.flatten())
                .map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    if e.path().is_dir() {
                        format!("{n}/")
                    } else {
                        n
                    }
                })
                .collect();
            names.sort();
            (format!("{}\r\n", names.join("  ")), 0, None, false)
        }
        "cd" => {
            let target = if rest.is_empty() { "/" } else { rest };
            let local = virtual_to_local(root, target);
            if local.is_dir() {
                let rel = local.strip_prefix(root).unwrap_or(&local);
                let norm = rel.to_string_lossy().replace('\\', "/");
                let next = if norm.is_empty() || norm == "." {
                    "/".into()
                } else {
                    format!("/{norm}")
                };
                (String::new(), 0, Some(next), false)
            } else {
                (
                    format!("cd: no such file or directory: {target}\r\n"),
                    1,
                    None,
                    false,
                )
            }
        }
        "sleep" => {
            let secs: f64 = rest.parse().unwrap_or(1.0);
            std::thread::sleep(Duration::from_secs_f64(secs.min(10.0)));
            (String::new(), 0, None, false)
        }
        _ => (
            format!("rus-term-test-sshd: unsupported command '{head}'\r\n"),
            127,
            None,
            false,
        ),
    }
}
