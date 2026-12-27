//! 自包含测试 SSH 服务器 / Agent（Windows 与 Unix 通用，不依赖系统 OpenSSH 与 shell）。
//!
//! 用法：
//!   rus-term-test-sshd --port 0 --allow-pubkey pubkeys.txt --root <dir> --password test-pass
//!   rus-term-test-sshd --agent-pipe \\.\pipe\rus-term-test-agent

mod pty;
mod session;
mod sftp;
mod shell;
mod tmux;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use russh::keys::agent::client::AgentClient;
use russh::keys::agent::server::{Agent as AgentTrait, serve as agent_serve};
use russh::keys::{Algorithm, PrivateKey};
use tokio::sync::Mutex as AsyncMutex;

fn arg_value(args: &[String], key: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].clone())
}

#[derive(Clone)]
struct LocalAgent;

impl AgentTrait for LocalAgent {}

async fn run_agent_with_key(args: Vec<String>) -> anyhow::Result<()> {
    let pipe = arg_value(&args, "--agent-pipe").expect("--agent-pipe 必填");
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let pub_openssh = key.public_key().to_openssh().unwrap_or_default();
    let key_for_save = key.clone();

    tokio::spawn({
        let pipe = pipe.clone();
        async move {
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(40)).await;
                #[cfg(unix)]
                let res = tokio::net::UnixStream::connect(&pipe).await;
                #[cfg(windows)]
                let res = tokio::net::windows::named_pipe::ClientOptions::new().open(&pipe);
                if let Ok(conn) = res {
                    let mut client = AgentClient::connect(conn);
                    if client.add_identity(&key_for_save, &[]).await.is_ok() {
                        return;
                    }
                }
            }
        }
    });

    #[cfg(unix)]
    {
        let listener = tokio::net::UnixListener::bind(&pipe)?;
        println!(
            "{}",
            serde_json::json!({ "event": "agent-listening", "pipe": pipe, "publicKey": pub_openssh })
        );
        std::io::Write::flush(&mut std::io::stdout()).ok();
        agent_serve(
            tokio_stream::wrappers::UnixListenerStream::new(listener),
            LocalAgent,
        )
        .await?;
    }
    #[cfg(windows)]
    {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<
            std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer>,
        >();
        let pname = pipe.clone();
        let first = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pname)?;
        println!(
            "{}",
            serde_json::json!({ "event": "agent-listening", "pipe": pipe, "publicKey": pub_openssh })
        );
        std::io::Write::flush(&mut std::io::stdout()).ok();
        tokio::spawn(async move {
            let mut next = Some(first);
            loop {
                let srv = match next.take() {
                    Some(s) => s,
                    None => {
                        match tokio::net::windows::named_pipe::ServerOptions::new().create(&pname) {
                            Ok(s) => s,
                            Err(e) => {
                                let _ = tx.send(Err(e));
                                break;
                            }
                        }
                    }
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
    let mut allow_keys = Vec::new();
    if let Some(f) = arg_value(&args, "--allow-pubkey")
        && let Ok(content) = std::fs::read_to_string(f)
    {
        allow_keys.extend(
            content
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string),
        );
    }
    let mut extra_dirs_to_clean: Option<PathBuf> = None;
    let encrypted_key_file = arg_value(&args, "--encrypted-key-file");
    let mut extra_keys: Option<(String, String)> = None;
    if let Some(path) = encrypted_key_file {
        // 生成加密私钥并把公钥加入白名单，私钥 PEM 写到指定文件供测试读取
        let (pem, pubk) = session::make_encrypted_key(session::ENCRYPTED_KEY_PASSPHRASE)?;
        std::fs::write(&path, &pem)?;
        allow_keys.push(pubk.clone());
        extra_keys = Some((pem, pubk));
        extra_dirs_to_clean = PathBuf::from(&path).parent().map(PathBuf::from);
    }
    let _ = extra_keys;

    let password = arg_value(&args, "--password").or(Some("test-pass".into()));
    let kbd_two_rounds = args.iter().any(|a| a == "--kbd-2fa");
    let root = arg_value(&args, "--root")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("rus-term-test-sshd-{}", std::process::id()))
        });
    std::fs::create_dir_all(&root)?;
    std::fs::write(root.join("README.txt"), b"hello from sandbox sftp\n").ok();
    std::fs::write(root.join("hello-upload.txt"), b"seed\n").ok();
    std::fs::create_dir_all(root.join("subdir")).ok();
    std::fs::write(
        root.join("subdir").join("inner.txt"),
        b"nested file content\n",
    )
    .ok();
    std::fs::create_dir_all(root.join("more")).ok();
    std::fs::write(root.join("more").join("extra.log"), b"extra\n").ok();
    if let Some(dir) = extra_dirs_to_clean {
        let _ = std::fs::create_dir_all(dir);
    }

    let port: u16 = arg_value(&args, "--port")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let no_tmux = std::env::var("RUS_TERM_TEST_SSHD_NO_TMUX")
        .map(|v| v == "1")
        .unwrap_or(false);
    let mut initial_sessions = HashMap::new();
    if let Ok(seed) = std::env::var("RUS_TERM_TEST_SSHD_TMUX_SEED") {
        for name in seed.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
            initial_sessions.insert(
                name.to_string(),
                tmux::MockTmuxSession {
                    windows: 2,
                    attached: 0,
                    mouse_on: false,
                },
            );
        }
    }
    let fail_mouse = std::env::var("RUS_TERM_TEST_SSHD_TMUX_FAIL_MOUSE")
        .map(|v| v == "1")
        .unwrap_or(false);
    let tmux_state = Arc::new(AsyncMutex::new(tmux::MockTmuxState {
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
    let mut server = session::TestServer {
        allow_keys,
        password,
        kbd_two_rounds,
        root: root.clone(),
        channels: Arc::new(AsyncMutex::new(HashMap::new())),
        tmux: tmux_state,
    };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let bound = listener.local_addr()?.port();
    println!(
        "{}",
        serde_json::json!({
            "event": "listening",
            "port": bound,
            "root": root.to_string_lossy(),
            "kbdOtp": session::KBD_OTP,
            "kbdPin": session::KBD_PIN,
            "keyPassphrase": if encrypted_flag(&args) { Some(session::ENCRYPTED_KEY_PASSPHRASE) } else { None },
        })
    );
    std::io::Write::flush(&mut std::io::stdout()).ok();

    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[test-sshd] listener accept failed: {e}");
                return Err(e.into());
            }
        };
        let config = make_config();
        let handler = russh::server::Server::new_client(&mut server, Some(peer));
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

fn encrypted_flag(args: &[String]) -> bool {
    args.windows(2).any(|w| w[0] == "--encrypted-key-file")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--agent-pipe") {
        return run_agent_with_key(args).await;
    }
    main_sshd(args).await
}
