//! 阶段 2 集成测试公共辅助：内存 SSH 服务端、引擎子进程、带令牌的 WS 客户端。
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use russh::ChannelId;
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Config as ServerConfig, Handler, Server};
use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message;
#[derive(Clone)]
pub enum AuthMode {
    /// 两轮键盘交互：第一轮 OTP 提示 echo=false，第二轮 PIN 提示 echo=false
    KbdTwoStep,
    /// 只接受指定公钥集合
    PublicKeyOnly(Vec<PublicKey>),
    /// 跳板：接受任意公钥认证 + 允许 direct-tcpip
    Jump,
    /// 指定密码认证
    Password(String),
}

pub struct DemoHandler {
    mode: AuthMode,
    kbd_stage: u8,
    pty_channels: std::collections::HashSet<ChannelId>,
    tcp_txs: HashMap<ChannelId, tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
}

impl Handler for DemoHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Self::Error> {
        match &self.mode {
            AuthMode::Password(p) if p == password => Ok(Auth::Accept),
            _ => Ok(Auth::reject()),
        }
    }

    async fn auth_publickey(
        &mut self,
        _: &str,
        key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        match &self.mode {
            AuthMode::PublicKeyOnly(allowed) => {
                if allowed.iter().any(|k| k == key.public_key) {
                    Ok(Auth::Accept)
                } else {
                    Ok(Auth::reject())
                }
            }
            AuthMode::Jump => Ok(Auth::Accept),
            _ => Ok(Auth::reject()),
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _: &str,
        _: &str,
        response: Option<russh::server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        if !matches!(self.mode, AuthMode::KbdTwoStep) {
            return Ok(Auth::reject());
        }
        match (self.kbd_stage, response) {
            (0, None) => {
                self.kbd_stage = 1;
                Ok(Auth::Partial {
                    name: "Demo 2FA".into(),
                    instructions: "enter otp then pin".into(),
                    prompts: std::borrow::Cow::Owned(vec![("OTP code: ".into(), false)]),
                })
            }
            (1, Some(mut r)) => {
                let first = r.next().unwrap_or_default();
                if first.as_ref() != b"654321" {
                    return Ok(Auth::reject());
                }
                self.kbd_stage = 2;
                Ok(Auth::Partial {
                    name: "Step 2".into(),
                    instructions: "second factor".into(),
                    prompts: std::borrow::Cow::Owned(vec![("PIN: ".into(), false)]),
                })
            }
            (2, Some(mut r)) => {
                let second = r.next().unwrap_or_default();
                if second.as_ref() == b"9876" {
                    Ok(Auth::Accept)
                } else {
                    Ok(Auth::reject())
                }
            }
            _ => Ok(Auth::reject()),
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<russh::server::Msg>,
        reply: ChannelOpenHandle,
        _: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        self.pty_channels.insert(channel.id());
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<russh::server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let host = host.to_string();
        let chan_id = channel.id();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        self.tcp_txs.insert(chan_id, tx);
        reply.accept().await;
        let handle = session.handle();
        tokio::spawn(async move {
            if let Ok(tcp) = TcpStream::connect((host.as_str(), port as u16)).await {
                let (mut r, mut w) = tokio::io::split(tcp);
                let mut buf = [0u8; 8192];
                loop {
                    tokio::select! {
                        n = r.read(&mut buf) => {
                            match n {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    if handle.data(chan_id, buf[..n].to_vec()).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        data = rx.recv() => {
                            match data {
                                Some(bytes) => {
                                    if w.write_all(&bytes).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_success(channel);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_success(channel);
        let _ = session.data(channel, "SHELL_READY\n");
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _: u32,
        _: u32,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let msg = format!("WINSIZE:{col_width}x{row_height}");
        let _ = session.data(channel, msg);
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        if self.tcp_txs.contains_key(&channel) {
            if let Some(tx) = self.tcp_txs.get(&channel) {
                let _ = tx.send(data.to_vec());
            }
            return Ok(());
        }
        if data == b"kill-conn" {
            let _ = session.close(channel);
            return Ok(());
        }
        let _ = session.data(channel, data.to_vec());
        Ok(())
    }
}

pub struct DemoServer {
    pub mode: AuthMode,
}

impl russh::server::Server for DemoServer {
    type Handler = DemoHandler;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
        DemoHandler {
            mode: self.mode.clone(),
            kbd_stage: 0,
            pty_channels: Default::default(),
            tcp_txs: Default::default(),
        }
    }
}

pub async fn start_ssh_server(
    mode: AuthMode,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let mut cfg = ServerConfig::default();
    cfg.keys = vec![key];
    cfg.auth_rejection_time = Duration::from_millis(20);
    cfg.auth_rejection_time_initial = Some(Duration::from_millis(20));
    let cfg = Arc::new(cfg);
    let mut server = DemoServer { mode };
    let task = tokio::spawn(async move {
        let _ = server.run_on_socket(cfg, &socket).await;
    });
    (addr, task)
}

pub struct EngineProc {
    pub child: Child,
    pub port: u16,
    pub token: String,
}

pub async fn spawn_engine(home: &Path, extra_env: &[(&str, &str)]) -> EngineProc {
    let bin = env!("CARGO_BIN_EXE_rus-term-engine");
    let mut cmd = Command::new(bin);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("SSH_AUTH_SOCK", "");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn engine");
    let stdout = child.stdout.take().unwrap();
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
        .await
        .expect("engine startup timeout")
        .unwrap()
        .expect("engine exited before listening");
    let info: Value = serde_json::from_str(&line).unwrap();
    EngineProc {
        child,
        port: info["port"].as_u64().unwrap() as u16,
        token: info["token"].as_str().unwrap().to_string(),
    }
}

impl EngineProc {
    /// 关闭 stdin，确认引擎按设计因 stdin EOF 自动退出
    pub async fn shutdown_on_stdin_eof(mut self) {
        self.child.stdin.take();
        let status = tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .expect("engine did not exit on stdin EOF")
            .unwrap();
        assert!(status.success(), "engine exit status {status}");
    }
}

pub fn write_key_pair(dir: &Path, name: &str, pass: Option<&str>) -> (PathBuf, PublicKey) {
    std::fs::create_dir_all(dir).unwrap();
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let pub_key = key.public_key().clone();
    let openssh = match pass {
        Some(p) => key
            .encrypt(&mut rand::rng(), p)
            .unwrap()
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .unwrap(),
        None => key
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .unwrap(),
    };
    let path = dir.join(name);
    std::fs::write(&path, openssh.as_bytes()).unwrap();
    (path, pub_key)
}

pub struct WsTest {
    ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    next_id: u64,
    responses: HashMap<String, Value>,
    pub events: Vec<Value>,
    pub bins: Vec<(u8, u32, Vec<u8>)>,
    /// (必须包含的子串, 应答列表)
    pub kbd_script: VecDeque<(Vec<String>, Vec<String>)>,
    pub pass_script: VecDeque<String>,
    pub kbd_seen: Vec<Value>,
}

impl WsTest {
    pub async fn connect(port: u16, token: &str) -> Self {
        let url = format!("ws://127.0.0.1:{port}/?token={token}");
        let (ws, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("ws connect");
        Self {
            ws,
            next_id: 1,
            responses: HashMap::new(),
            events: Vec::new(),
            bins: Vec::new(),
            kbd_script: VecDeque::new(),
            pass_script: VecDeque::new(),
            kbd_seen: Vec::new(),
        }
    }

    async fn handle_event(&mut self, msg: Value) {
        let name = msg["event"].as_str().unwrap_or("").to_string();
        let data = msg["data"].clone();
        if name == "auth.kbdinteractive" {
            self.kbd_seen.push(data.clone());
            if let Some((_, answers)) = self.kbd_script.pop_front() {
                let id = data["id"].as_str().unwrap_or("").to_string();
                let _ = self
                    .ws
                    .send(Message::Text(
                        json!({
                            "id": format!("r-{}", id), "method": "auth.kbdinteractive.respond",
                            "params": {"id": id, "responses": answers},
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
        } else if name == "auth.passphrase" {
            if let Some(pass) = self.pass_script.pop_front() {
                let id = data["id"].as_str().unwrap_or("").to_string();
                let _ = self
                    .ws
                    .send(Message::Text(
                        json!({
                            "id": format!("r-{}", id), "method": "auth.passphrase.respond",
                            "params": {"id": id, "passphrase": pass},
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
        } else if name == "hostkey.verify" {
            let id = data["id"].as_str().unwrap_or("").to_string();
            let _ = self
                .ws
                .send(Message::Text(
                    json!({
                        "id": format!("r-{}", id), "method": "hostkey.respond",
                        "params": {"id": id, "accept": true, "remember": false},
                    })
                    .to_string()
                    .into(),
                ))
                .await;
        }
        self.events.push(msg);
    }

    pub async fn pump_once(&mut self, ms: u64) -> bool {
        let timeout = Duration::from_millis(ms);
        match tokio::time::timeout(timeout, self.ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let msg: Value = serde_json::from_str(&text).unwrap();
                if msg.get("event").is_some() {
                    self.handle_event(msg).await;
                } else if let Some(id) = msg.get("id").and_then(|i| {
                    i.as_str()
                        .map(str::to_string)
                        .or_else(|| i.as_u64().map(|n| n.to_string()))
                }) {
                    self.responses.insert(id, msg);
                }
                true
            }
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                if bytes.len() >= 5 {
                    let kind = bytes[0];
                    let chan = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
                    self.bins.push((kind, chan, bytes[5..].to_vec()));
                }
                true
            }
            Ok(Some(Ok(_))) => true,
            _ => false,
        }
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id.to_string();
        let msg = json!({"id": id, "method": method, "params": params}).to_string();
        self.ws.send(Message::Text(msg.into())).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(r) = self.responses.remove(&id) {
                return r;
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                panic!("timeout waiting response for {method}");
            }
            self.pump_once(left.as_millis().min(300) as u64).await;
        }
    }

    pub async fn pump_for(&mut self, ms: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
        while tokio::time::Instant::now() < deadline {
            self.pump_once(100).await;
        }
    }

    pub fn output_text(&self, channel: u32) -> String {
        let mut out = Vec::new();
        for (kind, ch, data) in &self.bins {
            if *ch == channel && (*kind == 2 || *kind == 3) {
                out.extend_from_slice(data);
            }
        }
        String::from_utf8_lossy(&out).to_string()
    }

    pub fn event_names(&self) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| e["event"].as_str().map(str::to_string))
            .collect()
    }

    pub async fn close(self) {
        drop(self.ws);
    }
}
