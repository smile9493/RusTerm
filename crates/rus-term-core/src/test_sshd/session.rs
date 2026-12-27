use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use russh::keys::{Algorithm, PrivateKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Mutex as AsyncMutex};

use super::sftp::SandboxSftp;
use super::tmux::MockTmuxState;

pub const KBD_OTP: &str = "654321";
pub const KBD_PIN: &str = "9876";
pub const ENCRYPTED_KEY_PASSPHRASE: &str = "test-key-pass";

pub struct TestServer {
    pub allow_keys: Vec<String>,
    pub password: Option<String>,
    pub kbd_two_rounds: bool,
    pub root: PathBuf,
    pub channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    pub tmux: Arc<AsyncMutex<MockTmuxState>>,
}

impl russh::server::Server for TestServer {
    type Handler = TestSession;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Self::Handler {
        TestSession {
            allow_keys: self.allow_keys.clone(),
            password: self.password.clone(),
            kbd_two_rounds: self.kbd_two_rounds,
            kbd_stage: Arc::new(Mutex::new(0)),
            root: self.root.clone(),
            channels: self.channels.clone(),
            pty_sizes: Arc::new(Mutex::new(HashMap::new())),
            shell_bufs: Arc::new(Mutex::new(HashMap::new())),
            cwds: Arc::new(Mutex::new(HashMap::new())),
            sftp_channels: Arc::new(Mutex::new(HashSet::new())),
            tmux: self.tmux.clone(),
            active_tmux: Arc::new(Mutex::new(HashMap::new())),
            sleepers: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

pub struct TestSession {
    pub(super) allow_keys: Vec<String>,
    pub(super) password: Option<String>,
    pub(super) kbd_two_rounds: bool,
    pub(super) kbd_stage: Arc<Mutex<u8>>,
    pub(super) root: PathBuf,
    pub(super) channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    pub(super) pty_sizes: Arc<Mutex<HashMap<ChannelId, (u32, u32)>>>,
    pub(super) shell_bufs: Arc<Mutex<HashMap<ChannelId, Vec<u8>>>>,
    pub(super) cwds: Arc<Mutex<HashMap<ChannelId, String>>>,
    pub(super) sftp_channels: Arc<Mutex<HashSet<ChannelId>>>,
    pub(super) tmux: Arc<AsyncMutex<MockTmuxState>>,
    pub(super) active_tmux: Arc<Mutex<HashMap<ChannelId, String>>>,
    pub(super) sleepers: Arc<Mutex<HashMap<ChannelId, tokio::sync::watch::Sender<bool>>>>,
}

fn kbd_step(stage: u8, response: Option<russh::server::Response<'_>>) -> (u8, Auth) {
    fn partial(name: &'static str, prompt: &'static str) -> Auth {
        Auth::Partial {
            name: name.into(),
            instructions: "RusTerm 2FA".into(),
            prompts: std::borrow::Cow::Owned(vec![(
                std::borrow::Cow::Owned(prompt.to_string()),
                false,
            )]),
        }
    }
    match (stage, response) {
        (0, None) => (1, partial("RusTerm 2FA", "OTP code: ")),
        (1, Some(mut r)) => {
            let got = r
                .next()
                .map(|v| String::from_utf8_lossy(&v).into_owned())
                .unwrap_or_default();
            if got == KBD_OTP {
                (2, partial("RusTerm 2FA", "PIN: "))
            } else {
                (0, Auth::reject())
            }
        }
        (2, Some(mut r)) => {
            let got = r
                .next()
                .map(|v| String::from_utf8_lossy(&v).into_owned())
                .unwrap_or_default();
            if got == KBD_PIN {
                (0, Auth::Accept)
            } else {
                (0, Auth::reject())
            }
        }
        _ => (0, Auth::reject()),
    }
}

impl russh::server::Handler for TestSession {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let s = key.public_key.to_openssh().unwrap_or_default();
        let body = s.split_whitespace().nth(1).unwrap_or("");
        if self.allow_keys.iter().any(|allowed| {
            let ab = allowed
                .split_whitespace()
                .nth(1)
                .unwrap_or(allowed.as_str());
            !ab.is_empty() && ab == body
        }) {
            return Ok(Auth::Accept);
        }
        Ok(Auth::reject())
    }

    async fn auth_password(&mut self, _user: &str, password: &str) -> Result<Auth, Self::Error> {
        match &self.password {
            Some(expected) if password == expected => Ok(Auth::Accept),
            _ => Ok(Auth::reject()),
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _: &str,
        _: &str,
        response: Option<russh::server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        if !self.kbd_two_rounds {
            return Ok(Auth::reject());
        }
        let mut stage = self.kbd_stage.lock().await;
        let (next, auth) = kbd_step(*stage, response);
        *stage = next;
        Ok(auth)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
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
                    if tokio::io::copy_bidirectional(&mut up, &mut down)
                        .await
                        .is_ok()
                    {
                        let _ = tokio::io::AsyncWriteExt::shutdown(&mut up).await;
                    }
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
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
        self.pty_sizes
            .lock()
            .await
            .insert(channel, (col_width, row_height));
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
        self.pty_sizes
            .lock()
            .await
            .insert(channel, (col_width, row_height));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        self.cwds
            .lock()
            .await
            .entry(channel)
            .or_insert_with(|| "/".into());
        let _ = session.data(
            channel,
            bytes::Bytes::from_static(b"RusTerm test sshd ready\r\n$ "),
        );
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let cmd = String::from_utf8_lossy(data).to_string();
        let root = self.root.clone();
        let handle = session.handle();
        let tmux = self.tmux.clone();
        tokio::spawn(async move {
            let (out, code, _, _) = tokio::task::spawn_blocking(move || {
                super::shell::run_shell_command(&cmd, &root, "/", (80, 24), Some(&tmux))
            })
            .await
            .unwrap_or_default();
            if !out.is_empty() {
                let _ = handle
                    .data(channel, bytes::Bytes::from(out.into_bytes()))
                    .await;
            }
            let _ = handle.exit_status_request(channel, code as u32).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.sftp_channels.lock().await.contains(&channel) {
            return Ok(());
        }
        if self.active_tmux.lock().await.contains_key(&channel) {
            return super::pty::data_in_tmux(self, channel, data, session).await;
        }
        if self
            .shell_bufs
            .lock()
            .await
            .get(&channel)
            .is_some_and(|b| b == b"\0ALT")
        {
            if data
                .iter()
                .any(|&b| b == b'q' || b == b'Q' || b == 0x1b || b == b'\r')
            {
                self.shell_bufs.lock().await.insert(channel, Vec::new());
                let tail = "\x1b[?1049l回到主屏 normal screen\r\n$ ";
                let _ = session.data(channel, bytes::Bytes::from(tail.as_bytes().to_vec()));
            }
            return Ok(());
        }
        for &b in data {
            if b == 3 {
                let cancel = self.sleepers.lock().await.get(&channel).cloned();
                self.shell_bufs
                    .lock()
                    .await
                    .entry(channel)
                    .or_default()
                    .clear();
                if let Some(tx) = cancel {
                    let _ = tx.send(true);
                }
                let _ = session.data(channel, bytes::Bytes::from_static(b"^C\r\n$ "));
            } else if b == b'\r' || b == b'\n' {
                let line = {
                    let mut bufs = self.shell_bufs.lock().await;
                    String::from_utf8_lossy(&bufs.remove(&channel).unwrap_or_default()).into_owned()
                };
                super::pty::run_line(self, channel, line, session).await?;
            } else if b == 21 {
                self.shell_bufs
                    .lock()
                    .await
                    .entry(channel)
                    .or_default()
                    .clear();
                let _ = session.data(channel, bytes::Bytes::from_static(b"\r\ntest@localhost:$ "));
            } else if b == 127 || b == 8 {
                let mut bufs = self.shell_bufs.lock().await;
                let buf = bufs.entry(channel).or_default();
                if !buf.is_empty() {
                    buf.pop();
                    let _ = session.data(channel, bytes::Bytes::from_static(b"\x08 \x08"));
                }
            } else if b >= 32 {
                self.shell_bufs
                    .lock()
                    .await
                    .entry(channel)
                    .or_default()
                    .push(b);
                let _ = session.data(channel, bytes::Bytes::from(vec![b]));
            }
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(name) = self.active_tmux.lock().await.remove(&channel)
            && let Some(s) = self.tmux.lock().await.sessions.get_mut(&name)
        {
            s.attached = s.attached.saturating_sub(1);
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

pub fn make_encrypted_key(passphrase: &str) -> anyhow::Result<(String, String)> {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let encrypted = key.encrypt(&mut rand::rng(), passphrase.as_bytes())?;
    let pem = encrypted
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)?
        .to_string();
    let pub_openssh = key.public_key().to_openssh()?;
    Ok((pem, pub_openssh))
}
