//! 自包含测试用临时 SSH 服务器 / SSH Agent（feature = "test-server"）。
//!
//! 不依赖系统 OpenSSH Server、Python 或管理员权限，不修改任何机器上的
//! `~/.ssh/authorized_keys`。
//!
//! 用法：
//!   rus-term-test-sshd --port 0 --allow-pubkey pubkeys.txt --root /tmp/sandbox --password test-pass
//!   rus-term-test-sshd --agent-pipe /tmp/agent.sock

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::agent::client::AgentClient;
use russh::keys::agent::server::{Agent as AgentTrait, serve as agent_serve};
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Server as _, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status, StatusCode, Version,
};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::sync::Mutex as AsyncMutex;

fn arg_value(args: &[String], key: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].clone())
}

struct TestServer {
    allow_keys: Vec<String>,
    password: Option<String>,
    root: PathBuf,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    tmux: Arc<AsyncMutex<MockTmuxState>>,
}

#[derive(Default, Clone)]
struct MockTmuxSession {
    windows: u32,
    attached: u32,
    mouse_on: bool,
}

#[derive(Default)]
struct MockTmuxState {
    installed: bool,
    sessions: HashMap<String, MockTmuxSession>,
    fail_mouse: bool,
}


fn decode_base64_simple(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for &b in input.as_bytes() {
        if b == b'=' { break; }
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

/** 仅识别 RusTerm 固定部署脚本：把公钥追加到本测试进程临时 HOME/.ssh/authorized_keys */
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
    let b64 = &rest[q1 + 1..];
    let decoded = String::from_utf8(decode_base64_simple(b64)?).ok()?;
    let line = decoded.trim().to_string();
    if !(line.starts_with("ssh-ed25519 ") || line.starts_with("ssh-rsa ")) {
        return Some(("invalid pubkey\n".into(), 1));
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    let ssh_dir = std::path::Path::new(&home).join(".ssh");
    if std::fs::create_dir_all(&ssh_dir).is_err() {
        return Some(("mkdir failed\n".into(), 1));
    }
    let ak = ssh_dir.join("authorized_keys");
    let existing = std::fs::read_to_string(&ak).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == line) {
        let next = if existing.is_empty() || existing.ends_with('\n') {
            format!("{existing}{line}\n")
        } else {
            format!("{existing}\n{line}\n")
        };
        if std::fs::write(&ak, next).is_err() {
            return Some(("write failed\n".into(), 1));
        }
    }
    Some((format!("{line}\nRUS_TERM_DEPLOY_OK\n"), 0))
}

impl MockTmuxState {
    fn parse_session_arg(rest: &str, flag: &str) -> Option<String> {
        let toks: Vec<&str> = rest.split_whitespace().collect();
        for (i, t) in toks.iter().enumerate() {
            if *t == flag && i + 1 < toks.len() {
                return Some(toks[i + 1].trim_matches('\'').trim_matches('"').to_string());
            }
        }
        None
    }

    fn exec_tmux(&mut self, cmd: &str) -> (String, i32) {
        if !self.installed {
            return (String::new(), 127);
        }
        if cmd == "command -v tmux" {
            return ("/usr/bin/tmux\n".into(), 0);
        }
        let rest = cmd.trim_start_matches("tmux").trim();
        if rest.starts_with("list-sessions") {
            if self.sessions.is_empty() {
                return ("no server running\n".into(), 1);
            }
            let mut names: Vec<&String> = self.sessions.keys().collect();
            names.sort();
            let out = names
                .iter()
                .filter_map(|n| {
                    let s = self.sessions.get(*n)?;
                    Some(format!("{} {} {}\n", n, s.windows, s.attached))
                })
                .collect::<String>();
            return (out, 0);
        }
        if rest.starts_with("set-option") {
            if self.fail_mouse && rest.contains("mouse on") {
                return ("mouse option rejected by mock\n".into(), 1);
            }
            if let Some(name) = Self::parse_session_arg(rest, "-t") {
                if let Some(s) = self.sessions.get_mut(&name) {
                    if rest.contains("mouse on") {
                        s.mouse_on = true;
                    }
                    return (String::new(), 0);
                }
            }
            return ("no current target\n".into(), 1);
        }
        (String::new(), 0)
    }
}

impl russh::server::Server for TestServer {
    type Handler = TestSession;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Self::Handler {
        TestSession {
            allow_keys: self.allow_keys.clone(),
            password: self.password.clone(),
            root: self.root.clone(),
            channels: self.channels.clone(),
            pty_sizes: Arc::new(Mutex::new(HashMap::new())),
            shell_bufs: Arc::new(Mutex::new(HashMap::new())),
            cwds: Arc::new(Mutex::new(HashMap::new())),
            sftp_channels: Arc::new(Mutex::new(std::collections::HashSet::new())),
            tmux: self.tmux.clone(),
            active_tmux: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

struct TestSession {
    allow_keys: Vec<String>,
    password: Option<String>,
    root: PathBuf,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    pty_sizes: Arc<Mutex<HashMap<ChannelId, (u32, u32)>>>,
    shell_bufs: Arc<Mutex<HashMap<ChannelId, String>>>,
    cwds: Arc<Mutex<HashMap<ChannelId, String>>>,
    sftp_channels: Arc<Mutex<std::collections::HashSet<ChannelId>>>,
    tmux: Arc<AsyncMutex<MockTmuxState>>,
    active_tmux: Arc<Mutex<HashMap<ChannelId, String>>>,
}

impl TestSession {
    async fn is_sftp(&self, id: ChannelId) -> bool {
        self.sftp_channels.lock().await.contains(&id)
    }
}

fn virtual_to_local(root: &Path, vpath: &str) -> PathBuf {
    let clean = vpath.trim_start_matches('/');
    let mut out = root.to_path_buf();
    for part in Path::new(clean).components() {
        if let std::path::Component::Normal(seg) = part {
            out.push(seg);
        }
    }
    out
}

fn io_status(e: &std::io::Error) -> russh_sftp::server::StatusReply {
    let code = match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    };
    russh_sftp::server::StatusReply::new(code).with_message(e.to_string())
}

fn ok_status(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: "en-US".into() }
}

fn meta_attrs(local: &Path) -> FileAttributes {
    let meta = std::fs::metadata(local).ok();
    let mut attrs = meta.as_ref().map(FileAttributes::from).unwrap_or_default();
    if meta.as_ref().is_some_and(|m| m.is_dir()) {
        attrs.permissions = Some(0o040755);
    } else {
        attrs.permissions = Some(0o100644);
    }
    attrs
}

struct SandboxSftp {
    root: PathBuf,
    dir_offsets: HashMap<Vec<u8>, usize>,
}

impl SandboxSftp {
    fn new(root: PathBuf) -> Self {
        Self { root, dir_offsets: HashMap::new() }
    }

    fn resolve_handle(&self, bytes: &[u8]) -> Result<PathBuf, russh_sftp::server::StatusReply> {
        let raw = String::from_utf8_lossy(bytes);
        if let Some(rest) = raw.strip_prefix("f:") {
            return Ok(PathBuf::from(rest));
        }
        Err(StatusCode::Failure.into())
    }
}

impl russh_sftp::server::Handler for SandboxSftp {
    type Error = russh_sftp::server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(&mut self, _version: u32, _extensions: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        let rel = local.strip_prefix(&self.root).unwrap_or(&local);
        let norm = rel.to_string_lossy().replace('\\', "/");
        let vp = if norm.is_empty() || norm == "." { "/".to_string() } else { format!("/{norm}") };
        Ok(Name { id, files: vec![File::new(vp, FileAttributes::dummy())] })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        if !local.is_dir() { return Err(StatusCode::NoSuchFile.into()); }
        let h: Vec<u8> = format!("dir:{path}").into_bytes();
        self.dir_offsets.insert(h.clone(), 0);
        Ok(Handle { id, handle: h.into() })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let key = handle.as_bytes().to_vec();
        let raw = String::from_utf8_lossy(&key).to_string();
        if !raw.starts_with("dir:") { return Err(StatusCode::Eof.into()); }
        let vdir = raw.trim_start_matches("dir:").to_string();
        let local = virtual_to_local(&self.root, &vdir);
        let mut entries: Vec<File> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&local) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name == "." || name == ".." { continue; }
                entries.push(File::new(name, meta_attrs(&entry.path())));
            }
        } else {
            return Err(StatusCode::NoSuchFile.into());
        }
        entries.sort_by(|a, b| a.filename.cmp(&b.filename));
        let offset = self.dir_offsets.entry(key).or_insert(0);
        if *offset >= entries.len() {
            return Err(StatusCode::Eof.into());
        }
        let end = (*offset + 32).min(entries.len());
        let slice = entries[*offset..end].to_vec();
        *offset = end;
        Ok(Name { id, files: slice })
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let local = virtual_to_local(&self.root, &filename);
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create(pflags.contains(OpenFlags::CREATE));
        if pflags.contains(OpenFlags::TRUNCATE) {
            opts.truncate(true);
        }
        let _file = opts.open(&local).map_err(|e| io_status(&e))?;
        let h = format!("f:{}", local.to_string_lossy().replace('\\', "/")).into_bytes();
        Ok(Handle { id, handle: h.into() })
    }

    async fn close(&mut self, id: u32, _handle: SftpHandle) -> Result<Status, Self::Error> {
        Ok(ok_status(id))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, Self::Error> {
        let p = self.resolve_handle(handle.as_bytes())?;
        let mut f = std::fs::File::open(&p).map_err(|e| io_status(&e))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| io_status(&e))?;
        let mut buf = vec![0u8; len.min(512 * 1024) as usize];
        let n = f.read(&mut buf).map_err(|e| io_status(&e))?;
        if n == 0 {
            return Err(StatusCode::Eof.into());
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let p = self.resolve_handle(handle.as_bytes())?;
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut f = std::fs::OpenOptions::new().write(true).create(true).open(&p).map_err(|e| io_status(&e))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| io_status(&e))?;
        f.write_all(&data).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        if !local.exists() {
            return Err(StatusCode::NoSuchFile.into());
        }
        Ok(Attrs { id, attrs: meta_attrs(&local) })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.lstat(id, path).await
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let p = self.resolve_handle(handle.as_bytes())?;
        if !p.exists() {
            return Err(StatusCode::NoSuchFile.into());
        }
        Ok(Attrs { id, attrs: meta_attrs(&p) })
    }

    async fn mkdir(&mut self, id: u32, path: SftpString, _attrs: FileAttributes) -> Result<Status, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        if local.exists() {
            return Err(StatusCode::Failure.with_message("already exists"));
        }
        std::fs::create_dir_all(&local).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        std::fs::remove_dir(virtual_to_local(&self.root, &path)).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        std::fs::remove_file(virtual_to_local(&self.root, &filename)).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn rename(&mut self, id: u32, oldpath: SftpString, newpath: SftpString) -> Result<Status, Self::Error> {
        std::fs::rename(virtual_to_local(&self.root, &oldpath), virtual_to_local(&self.root, &newpath))
            .map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn setstat(&mut self, id: u32, _path: SftpString, _attrs: FileAttributes) -> Result<Status, Self::Error> {
        Ok(ok_status(id))
    }

    async fn fsetstat(&mut self, id: u32, _handle: SftpHandle, _attrs: FileAttributes) -> Result<Status, Self::Error> {
        Ok(ok_status(id))
    }
}

fn sample_probe_stdout() -> String {
    "HOST rus-term-test-sshd\nCPU 100 0 100 800 0 0 0 0 0 0\nMemTotal 8388608\nMemAvailable 4194304\nNET 1024 2048\nDISK 10000000 5000000\nUPTIME 3600\nLOAD 0.01 0.02 0.03\nPROCS 42\nUNAME Linux rus-term-test\n".into()
}

fn run_shell_command(
    cmd_raw: &str,
    root: &Path,
    cwd: &str,
    size: (u32, u32),
    tmux: Option<&Arc<AsyncMutex<MockTmuxState>>>,
) -> (String, i32, Option<String>, bool) {
    let cmd = cmd_raw.trim();
    if cmd.is_empty() {
        return (String::new(), 0, None, false);
    }
    if let Some((out, code)) = try_exec_deploy_script(cmd) {
        return (out, code, None, false);
    }
    // Batch Exec / Batch Push 验收辅助：支持多命令串联 (;、;、&&、||) 与退出码（不拆 sha256sum 的 || 回退以外的引号内内容）
    if cmd.contains(';') || cmd.contains("&&") || cmd.contains("||") {
        let mut parts: Vec<(String, Option<&str>)> = Vec::new();
        let bytes = cmd.as_bytes();
        let mut start = 0usize;
        let mut i = 0usize;
        let mut quote: u8 = 0;
        let mut split_count = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if quote != 0 {
                if b == quote { quote = 0; }
                i += 1;
                continue;
            }
            if b == b'\'' || b == b'"' { quote = b; i += 1; continue; }
            if b == b';' {
                parts.push((cmd[start..i].to_string(), Some(";")));
                split_count += 1;
                i += 1; start = i; continue;
            }
            if b == b'&' && i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                parts.push((cmd[start..i].to_string(), Some("&&")));
                split_count += 1;
                i += 2; start = i; continue;
            }
            if b == b'|' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                parts.push((cmd[start..i].to_string(), Some("||")));
                split_count += 1;
                i += 2; start = i; continue;
            }
            i += 1;
        }
        if split_count > 0 {
            parts.push((cmd[start..].to_string(), None));
            let mut last_out = String::new();
            let mut last_code = 0;
            let mut prev_op: Option<&str> = None;
            for (part, next_op) in &parts {
                if let Some(op) = prev_op {
                    if op == "&&" && last_code != 0 {
                        prev_op = *next_op;
                        continue;
                    }
                    if op == "||" && last_code == 0 {
                        prev_op = *next_op;
                        continue;
                    }
                }
                let (o, c, _nc, ex) = run_shell_command(part, root, cwd, size, tmux);
                last_out.push_str(&o);
                last_code = c;
                prev_op = *next_op;
                if ex {
                    return (last_out, last_code, None, true);
                }
            }
            return (last_out, last_code, None, false);
        }
    }
    if cmd == "false" {
        return (String::new(), 1, None, false);
    }
    if cmd == "uname -a" || cmd == "uname" {
        return ("Linux rus-term-test 6.1.0 x86_64 GNU/Linux\n".into(), 0, None, false);
    }
    if cmd == "hostname" {
        return ("rus-term-test\n".into(), 0, None, false);
    }
    if cmd.starts_with("exit ") {
        let code: i32 = cmd[5..].trim().parse().unwrap_or(0);
        return (String::new(), code, None, true);
    }
    if let Some(rest) = cmd.strip_prefix("sha256sum") {
        let p = rest.trim().trim_start_matches("--").trim().trim_matches('"').trim_matches('\'');
        let full = virtual_to_local(root, p);
        return match std::fs::read(&full) {
            Ok(bytes) => {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(&bytes);
                (format!("{:x}  {}\n", h.finalize(), p), 0, None, false)
            }
            Err(e) => (format!("sha256sum: {}: {}\n", p, e), 1, None, false),
        };
    }
    if cmd.starts_with("sh -c ") || cmd.starts_with("bash -c ") {
        let inner = cmd.split_once("-c").map(|x| x.1).unwrap_or("").trim().trim_matches('\'').trim_matches('"');
        return run_shell_command(inner, root, cwd, size, tmux);
    }
    if let Some(rest) = cmd.strip_prefix("osc52-test") {
        let b64 = rest.trim();
        return (format!("\x1b]52;c;{b64}\x07"), 0, None, false);
    }
    if cmd == "mkdir" || cmd.starts_with("mkdir ") {
        let target = cmd.trim_start_matches("mkdir").trim().trim_start_matches("-p").trim();
        let full = virtual_to_local(root, target);
        return match std::fs::create_dir_all(&full) {
            Ok(()) => (String::new(), 0, None, false),
            Err(e) => (format!("mkdir: {e}\n"), 1, None, false),
        };
    }
    if cmd == "cat" || cmd.starts_with("cat ") {
        let target = cmd.trim_start_matches("cat").trim();
        let full = virtual_to_local(root, target);
        return match std::fs::read_to_string(&full) {
            Ok(s) => (format!("{}\r\n", s.trim_end()), 0, None, false),
            Err(e) => (format!("cat: {}: {}\n", target, e), 1, None, false),
        };
    }
    if cmd.starts_with("rm ") {
        let target = cmd.split_whitespace().filter(|w| !w.starts_with('-')).nth(1).unwrap_or("");
        let full = virtual_to_local(root, target);
        let res = if full.is_dir() { std::fs::remove_dir_all(&full) } else { std::fs::remove_file(&full) };
        return match res {
            Ok(()) => (String::new(), 0, None, false),
            Err(e) => (format!("rm: cannot remove '{}': {}\r\n", target, e), 1, None, false),
        };
    }
    if cmd.starts_with("echo ") {
        if let Some(gt) = cmd.find('>') {
            let content = cmd[5..gt].trim().trim_matches('"').trim_matches('\'').to_string() + "\n";
            let target = cmd[gt + 1..].trim().trim_matches('"').trim_matches('\'');
            let full = virtual_to_local(root, target);
            if let Some(parent) = full.parent() { let _ = std::fs::create_dir_all(parent); }
            return match std::fs::write(&full, content.as_bytes()) {
                Ok(()) => (String::new(), 0, None, false),
                Err(e) => (format!("echo: {e}\n"), 1, None, false),
            };
        }
    }
    if cmd == "command -v tmux" || cmd.starts_with("tmux ") {
        if let Some(t) = tmux {
            let mut state = t.blocking_lock();
            let (out, code) = state.exec_tmux(cmd);
            return (out, code, None, false);
        }
    }
    if cmd.contains("/proc/stat") && cmd.contains("MemTotal") {
        return (sample_probe_stdout(), 0, None, false);
    }
    let mut parts = cmd.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    match head {
        "exit" => (String::new(), rest.parse::<i32>().unwrap_or(0), None, true),
        "echo" => (format!("{}\r\n", rest.trim_matches('"').trim_matches('\'')), 0, None, false),
        "osc-title" => {
            let t = if rest.is_empty() { "vim /tmp/notes.txt" } else { rest };
            (format!("\x1b]2;{t}\x07<title set: {t}>\r\n"), 0, None, false)
        }
        "stty" => {
            if rest.starts_with("size") {
                (format!("{} {}\r\n", size.1, size.0), 0, None, false)
            } else {
                (String::new(), 0, None, false)
            }
        }
        "pwd" => (format!("{cwd}\r\n"), 0, None, false),
        "ls" => {
            let target = if rest.is_empty() { cwd.to_string() } else { rest.to_string() };
            let local = virtual_to_local(root, &target);
            let mut names: Vec<String> = std::fs::read_dir(&local)
                .ok()
                .into_iter()
                .flat_map(|rd| rd.flatten())
                .map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    if e.path().is_dir() { format!("{n}/") } else { n }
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
                let next = if norm.is_empty() || norm == "." { "/".into() } else { format!("/{norm}") };
                (String::new(), 0, Some(next), false)
            } else {
                (format!("cd: no such file or directory: {target}\r\n"), 1, None, false)
            }
        }
        "sleep" => {
            let secs: f64 = rest.parse().unwrap_or(1.0);
            std::thread::sleep(Duration::from_secs_f64(secs.min(10.0)));
            (String::new(), 0, None, false)
        }
        _ => (format!("rus-term-test-sshd: unsupported command '{head}'\r\n"), 127, None, false),
    }
}

impl russh::server::Handler for TestSession {
    type Error = russh::Error;

    async fn auth_publickey(&mut self, _user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        let s = key.public_key.to_openssh().unwrap_or_default();
        let body = s.split_whitespace().nth(1).unwrap_or("");
        if self.allow_keys.iter().any(|allowed| {
            let ab = allowed.split_whitespace().nth(1).unwrap_or(allowed.as_str());
            !ab.is_empty() && ab == body
        }) {
            return Ok(Auth::Accept);
        }
        let home = std::env::var("HOME").unwrap_or_default();
        if !home.is_empty() {
            if let Ok(ak) = std::fs::read_to_string(std::path::Path::new(&home).join(".ssh").join("authorized_keys")) {
                if ak.lines().filter_map(|l| l.split_whitespace().nth(1)).any(|b| b == body) {
                    return Ok(Auth::Accept);
                }
            }
        }
        Ok(Auth::reject())
    }

    async fn auth_password(&mut self, _user: &str, password: &str) -> Result<Auth, Self::Error> {
        match &self.password {
            Some(expected) if password == expected => Ok(Auth::Accept),
            _ => Ok(Auth::reject()),
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        match TcpStream::connect((host_to_connect, port_to_connect as u16)).await {
            Ok(stream) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut up = channel.into_stream();
                    let mut down = stream;
                    if tokio::io::copy_bidirectional(&mut up, &mut down).await.is_ok() {
                        let _ = up.shutdown().await;
                    }
                    drop(down);
                });
            }
            Err(_) => {
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            }
        }
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.pty_sizes.lock().await.insert(channel, (col_width, row_height));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.pty_sizes.lock().await.insert(channel, (col_width, row_height));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        self.cwds.lock().await.entry(channel).or_insert_with(|| "/".into());
        let _ = session.data(channel, bytes::Bytes::from_static(b"RusTerm test sshd ready\r\n$ "));
        Ok(())
    }

    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let cmd = String::from_utf8_lossy(data).to_string();
        let root = self.root.clone();
        let handle = session.handle();
        let tmux = self.tmux.clone();
        let active_tmux = self.active_tmux.clone();
        let is_mouse_set = cmd.contains("set-option") && cmd.contains("mouse on");
        let mouse_target = MockTmuxState::parse_session_arg(&cmd, "-t");
        tokio::spawn(async move {
            let (out, code, _cwd, _exit) =
                tokio::task::spawn_blocking(move || run_shell_command(&cmd, &root, "/", (80, 24), Some(&tmux)))
                    .await
                    .unwrap_or_default();
            if !out.is_empty() {
                let _ = handle.data(channel, bytes::Bytes::from(out.into_bytes())).await;
            }
            // 模拟真实 tmux：set-option mouse on 后向附着到目标会话的 PTY 推送 DECSET 鼠标上报序列
            if code == 0 && is_mouse_set {
                let target = mouse_target;
                let active = active_tmux.lock().await;
                for (&ch, name) in active.iter() {
                    if target.as_deref().map(|t| t == name).unwrap_or(true) {
                        let _ = handle.data(ch, bytes::Bytes::from_static(b"\x1b[?1000h\x1b[?1006h")).await;
                    }
                }
            }
            let _ = handle.exit_status_request(channel, code as u32).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    async fn data(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        if self.is_sftp(channel).await {
            return Ok(());
        }
        // 已进入 mock tmux 会话的 PTY：鼠标序列与命令行输入单独回显，支持 detach
        {
            let sess_name = self.active_tmux.lock().await.get(&channel).cloned();
            if let Some(sess_name) = sess_name {
                let raw = String::from_utf8_lossy(data).to_string();
                if raw.contains("\x1b[<") || raw.contains("\x1b[M") {
                    let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
                    let _ = session.data(channel, bytes::Bytes::from(format!("\r\nTMUX_MOUSE_INPUT:{hex}\r\n")));
                    return Ok(());
                }
                for &b in data {
                    if b == b'\r' || b == b'\n' {
                        let line = self.shell_bufs.lock().await.remove(&channel).unwrap_or_default();
                        if line.trim() == "exit" {
                            self.active_tmux.lock().await.remove(&channel);
                            let mut st = self.tmux.lock().await;
                            if let Some(s) = st.sessions.get_mut(&sess_name) {
                                s.attached = s.attached.saturating_sub(1);
                            }
                            let out = format!("\r\n[detached from {sess_name}]\r\ntest@localhost:/$ ");
                            let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
                        } else {
                            let out = format!("\r\nTMUX_IN_SESSION:{sess_name}:{line}\r\n[tmux:{sess_name}]$ ");
                            let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
                        }
                    } else if b == 3 {
                        self.shell_bufs.lock().await.remove(&channel);
                        let out = format!("^C\r\n[tmux:{sess_name}]$ ");
                        let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
                    } else if b >= 32 {
                        self.shell_bufs.lock().await.entry(channel).or_default().push(b as char);
                        let _ = session.data(channel, bytes::Bytes::from(vec![b]));
                    }
                }
                return Ok(());
            }
        }

        let mut bufs = self.shell_bufs.lock().await;
        let buf = bufs.entry(channel).or_default();
        for &b in data {
            match b {
                b'\r' | b'\n' => {
                    let line = std::mem::take(buf);
                    drop(bufs);
                    // PTY 中执行 tmux attach-session / new-session：进入模拟 tmux 界面
                    let trimmed_line = line.trim().to_string();
                    if trimmed_line.starts_with("tmux attach-session") || trimmed_line.starts_with("tmux new-session") {
                        let mut out_opt = None;
                        {
                            let mut st = self.tmux.lock().await;
                            if st.installed {
                                let is_attach = trimmed_line.starts_with("tmux attach-session");
                                let rest = trimmed_line.trim_start_matches("tmux attach-session")
                                    .trim_start_matches("tmux new-session").trim();
                                let name = MockTmuxState::parse_session_arg(rest, "-t")
                                    .or_else(|| MockTmuxState::parse_session_arg(rest, "-s"))
                                    .unwrap_or_else(|| "rusterm".into());
                                let had = st.sessions.contains_key(&name);
                                let fail_mouse = st.fail_mouse;
                                let entry = st.sessions.entry(name.clone()).or_insert(MockTmuxSession { windows: 1, attached: 0, mouse_on: false });
                                entry.attached += 1;
                                if trimmed_line.contains("set-option") && trimmed_line.contains("mouse on") && !fail_mouse {
                                    entry.mouse_on = true;
                                }
                                self.active_tmux.lock().await.insert(channel, name.clone());
                                let tag = if is_attach { "ATTACHED" } else if had { "ATTACHED_EXISTING" } else { "CREATED" };
                                let mouse_flag = if entry.mouse_on { "\x1b[?1000h\x1b[?1006h" } else { "" };
                                let out = format!(
                                    "\r\n\x1b[?1049h{mouse_flag}\r\nTMUX_MOCK_{tag}:{name}\r\n[tmux:{name}]$ "
                                );
                                out_opt = Some(out);
                            }
                        }
                        if let Some(out) = out_opt {
                            let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
                            return Ok(());
                        }
                    }
                    let size = self.pty_sizes.lock().await.get(&channel).copied().unwrap_or((80, 24));
                    let cwd = self.cwds.lock().await.get(&channel).cloned().unwrap_or_else(|| "/".into());
                    let root = self.root.clone();
                    let sess_handle = session.handle();
                    let cwds = self.cwds.clone();
                    let tmux = self.tmux.clone();
                    tokio::spawn(async move {
                        let cwd_inner = cwd.clone();
                        let (out, code, next_cwd, exit) =
                            tokio::task::spawn_blocking(move || run_shell_command(&line, &root, &cwd_inner, size, Some(&tmux)))
                                .await
                                .unwrap_or_default();
                        if let Some(ref nc) = next_cwd {
                            cwds.lock().await.insert(channel, nc.clone());
                        }
                        if exit {
                            let _ = sess_handle.exit_status_request(channel, code as u32).await;
                            let _ = sess_handle.eof(channel).await;
                            let _ = sess_handle.close(channel).await;
                        } else {
                            let osc7 = if next_cwd.is_some() {
                                format!("\x1b]7;file://localhost{}\x07", next_cwd.as_deref().unwrap_or("/"))
                            } else { String::new() };
                            let prompt = format!("{osc7}{out}\rtest@localhost:{next_path}$ ", next_path = next_cwd.as_deref().unwrap_or(&cwd));
                            let _ = sess_handle.data(channel, bytes::Bytes::from(prompt.into_bytes())).await;
                        }
                    });
                    return Ok(());
                }
                3 => {
                    buf.clear();
                    let _ = session.data(channel, bytes::Bytes::from_static(b"^C\r\n$ "));
                }
                21 => {
                    // Ctrl+U：清空当前行缓冲（与真实 tty 一致）
                    buf.clear();
                    let _ = session.data(channel, bytes::Bytes::from_static(b"\r\ntest@localhost:$ "));
                }
                127 | 8 => {
                    if !buf.is_empty() {
                        buf.pop();
                        let _ = session.data(channel, bytes::Bytes::from_static(b"\x08 \x08"));
                    }
                }
                _ if b >= 32 => {
                    buf.push(b as char);
                    let _ = session.data(channel, bytes::Bytes::from(vec![b]));
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn channel_eof(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        if let Some(name) = self.active_tmux.lock().await.remove(&channel) {
            if let Some(s) = self.tmux.lock().await.sessions.get_mut(&name) {
                s.attached = s.attached.saturating_sub(1);
            }
        }
        let _ = session.eof(channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        self.sftp_channels.lock().await.insert(channel_id);
        let channel = self.channels.lock().await.remove(&channel_id);
        match channel {
            Some(ch) => {
                session.channel_success(channel_id)?;
                let root = self.root.clone();
                tokio::spawn(async move {
                    russh_sftp::server::run(ch.into_stream(), SandboxSftp::new(root)).await;
                });
            }
            None => session.channel_failure(channel_id)?,
        }
        Ok(())
    }
}

#[derive(Clone)]
struct LocalAgent;
impl AgentTrait for LocalAgent {}

async fn run_agent_with_key(args: Vec<String>) -> anyhow::Result<()> {
    let pipe = arg_value(&args, "--agent-pipe").unwrap();
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let pub_openssh = key.public_key().to_openssh().unwrap_or_default();
    let key_for_save = key.clone();

    // 后台任务：等监听就绪后通过真实客户端握手把测试私钥加入 Agent
    let pipe_clone = pipe.clone();
    tokio::spawn(async move {
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            #[cfg(unix)]
            let res = tokio::net::UnixStream::connect(&pipe_clone).await;
            #[cfg(windows)]
            let res = tokio::net::windows::named_pipe::ClientOptions::new().open(&pipe_clone);
            if let Ok(conn) = res {
                let mut client = AgentClient::connect(conn);
                match client.add_identity(&key_for_save, &[]).await {
                    Ok(()) => {
                        eprintln!("[test-agent] test identity added");
                        return;
                    }
                    Err(e) => eprintln!("[test-agent] add_identity failed: {e}"),
                }
            }
        }
        eprintln!("[test-agent] failed to inject identity");
    });

    // 预先绑定监听端并先输出 listening 行
    #[cfg(unix)]
    {
        let listener = tokio::net::UnixListener::bind(&pipe)?;
        println!(
            "{}",
            serde_json::json!({ "event": "agent-listening", "pipe": pipe, "publicKey": pub_openssh })
        );
        std::io::stdout().flush().ok();
        agent_serve(tokio_stream::wrappers::UnixListenerStream::new(listener), LocalAgent).await?;
    }
    #[cfg(windows)]
    {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer>>();
        let pname = pipe.clone();
        let first = tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(&pname)?;
        println!(
            "{}",
            serde_json::json!({ "event": "agent-listening", "pipe": pipe, "publicKey": pub_openssh })
        );
        std::io::stdout().flush().ok();
        tokio::spawn(async move {
            let mut next = Some(first);
            loop {
                let srv = match next.take() {
                    Some(s) => s,
                    None => match tokio::net::windows::named_pipe::ServerOptions::new().create(&pname) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            break;
                        }
                    },
                };
                if srv.connect().await.is_err() {
                    continue;
                }
                if tx.send(Ok(srv)).is_err() {
                    break;
                }
            }
        });
        let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
        agent_serve(stream, LocalAgent).await?;
    }
    Ok(())
}

async fn main_sshd(args: Vec<String>) -> anyhow::Result<()> {
    let pubkey_file = arg_value(&args, "--allow-pubkey");
    let mut allow_keys = Vec::new();
    if let Some(f) = &pubkey_file {
        if let Ok(content) = std::fs::read_to_string(f) {
            for line in content.lines() {
                if !line.trim().is_empty() {
                    allow_keys.push(line.trim().to_string());
                }
            }
        }
    }
    let pass = arg_value(&args, "--password").or(Some("password".into()));
    let root = arg_value(&args, "--root")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rus-term-test-sshd-root"));
    std::fs::create_dir_all(&root)?;
    std::fs::write(root.join("README.txt"), b"hello from sandbox sftp\n").ok();
    std::fs::write(root.join("hello-upload.txt"), b"seed\n").ok();
    std::fs::create_dir_all(root.join("subdir")).ok();
    let _ = std::fs::write(root.join("subdir/inner.txt"), b"nested file content\n");
    std::fs::create_dir_all(root.join("more")).ok();
    let _ = std::fs::write(root.join("more/extra.log"), b"extra\n");

    let port: u16 = arg_value(&args, "--port").and_then(|s| s.parse().ok()).unwrap_or(0);
    let no_tmux = std::env::var("RUS_TERM_TEST_SSHD_NO_TMUX").map(|v| v == "1").unwrap_or(false);
    let mut initial_sessions = HashMap::new();
    // 可选预置已有 tmux 会话（逗号分隔会话名），用于测试“远端已有其他会话”的选择弹窗
    if let Ok(seed) = std::env::var("RUS_TERM_TEST_SSHD_TMUX_SEED") {
        for name in seed.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
            initial_sessions.insert(
                name.to_string(),
                MockTmuxSession { windows: 2, attached: 0, mouse_on: false },
            );
        }
    }
    let fail_mouse = std::env::var("RUS_TERM_TEST_SSHD_TMUX_FAIL_MOUSE").map(|v| v == "1").unwrap_or(false);
    let tmux_state = Arc::new(AsyncMutex::new(MockTmuxState {
        installed: !no_tmux,
        sessions: initial_sessions,
        fail_mouse,
    }));
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let make_config = || {
        let mut cfg = russh::server::Config::default();
        cfg.auth_rejection_time = Duration::from_millis(100);
        cfg.auth_rejection_time_initial = Some(Duration::from_millis(50));
        cfg.keys = vec![key.clone()];
        Arc::new(cfg)
    };
    let mut server = TestServer {
        allow_keys,
        password: pass,
        root: root.clone(),
        channels: Arc::new(Mutex::new(HashMap::new())),
        tmux: tmux_state,
    };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let bound = listener.local_addr()?.port();
    println!(
        "{}",
        serde_json::json!({ "event": "listening", "port": bound, "root": root.to_string_lossy() })
    );
    std::io::stdout().flush().ok();
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[test-sshd] listener accept failed: {e}");
                return Err(e.into());
            }
        };
        let config = make_config();
        let handler = server.new_client(Some(peer));
        tokio::spawn(async move {
            match russh::server::run_stream(config, stream, handler).await {
                Ok(running) => {
                    let _ = running.await;
                }
                Err(e) => eprintln!("[test-sshd] session error: {e}"),
            }
        });
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--agent-pipe") {
        return run_agent_with_key(args).await;
    }
    main_sshd(args).await
}
