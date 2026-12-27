//! `rus-term-core` 进程内 API 对接 `rus-term-test-sshd` 的自包含集成测试。
//!
//! 合并为单个测试函数串行执行，避免 `RUS_TERM_KNOWN_HOSTS` 进程环境变量在多测试并行时互相覆盖。
#![cfg(feature = "test-server")]

use std::path::Path;
use std::time::Duration;

use rus_term_core::CoreHandle;
use rus_term_core::auth::AuthParams;
use rus_term_core::types::{AuthReply, CoreEvent, PtyOpenParams};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

struct SshdGuard {
    child: Child,
    port: u16,
}

impl Drop for SshdGuard {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn start_test_sshd(home: &Path, extra_args: &[&str]) -> SshdGuard {
    let root = home.join("sftp-root");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rus-term-test-sshd"));
    cmd.args([
        "--port",
        "0",
        "--root",
        root.to_str().unwrap(),
        "--password",
        "test-pass",
    ])
    .args(extra_args)
    .env("USERPROFILE", home)
    .env("HOME", home)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);
    let mut child = cmd.spawn().expect("spawn rus-term-test-sshd");
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let first = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("test_sshd listening timeout")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(v["event"], "listening", "unexpected banner: {first}");
    SshdGuard {
        child,
        port: v["port"].as_u64().unwrap() as u16,
    }
}

fn make_pty(port: u16, auth: AuthParams) -> PtyOpenParams {
    PtyOpenParams {
        connection_id: None,
        host: "127.0.0.1".into(),
        port: Some(port),
        username: Some("tester".into()),
        auth: Some(auth),
        use_ssh_config: false,
        keepalive_secs: 0,
        proxy_jump: None,
        cols: 100,
        rows: 30,
        term: "xterm-256color".into(),
    }
}

struct TestClient {
    core: CoreHandle,
    pty_rx: mpsc::UnboundedReceiver<(String, String)>,
}

fn start_client(kbd_answers: Vec<Vec<String>>, pass_phrase: String) -> TestClient {
    let (core, mut rx) = CoreHandle::spawn().expect("core spawn");
    let (pty_tx, pty_rx) = mpsc::unbounded_channel::<(String, String)>();
    let (prompt_tx, _prompt_rx) = mpsc::unbounded_channel::<String>();
    let pump_core = core.clone();
    let prompt_tx_inner = prompt_tx.clone();
    tokio::spawn(async move {
        let mut answers = std::collections::VecDeque::from(kbd_answers);
        while let Some(ev) = rx.recv().await {
            match ev {
                CoreEvent::HostKeyPrompt { id, .. } => {
                    pump_core.respond_hostkey(&id, true, true).await.ok();
                }
                CoreEvent::KbdPrompt { id, .. } => {
                    if let Some(ans) = answers.pop_front() {
                        pump_core
                            .respond_auth(&id, AuthReply::Kbd(Some(ans)))
                            .await
                            .ok();
                    }
                }
                CoreEvent::PassphrasePrompt { id, prompt, .. } => {
                    let _ = prompt_tx_inner.send(prompt);
                    pump_core
                        .respond_auth(&id, AuthReply::Passphrase(Some(pass_phrase.clone())))
                        .await
                        .ok();
                }
                CoreEvent::PtyOutput {
                    session_id, data, ..
                } => {
                    let _ = pty_tx.send((session_id, String::from_utf8_lossy(&data).into_owned()));
                }
                _ => {}
            }
        }
    });
    // 排空额外 sender 防止永不触发

    TestClient { core, pty_rx }
}

async fn collect_pty(
    self_rx: &mut mpsc::UnboundedReceiver<(String, String)>,
    sid: &str,
    needle: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut out = String::new();
    while tokio::time::Instant::now() < deadline {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Some((s, chunk))) =
            tokio::time::timeout(left.min(Duration::from_millis(200)), self_rx.recv()).await
            && s == sid
        {
            out.push_str(&chunk);
            if out.contains(needle) {
                return out;
            }
        }
    }
    panic!("timeout waiting '{needle}' for {sid}: {out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_in_process_full_suite_against_test_sshd() {
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("RUS_TERM_KNOWN_HOSTS", home.path().join("known_hosts"));
    }

    // 1. 密码登录 + hostkey remember + PTY 回显 + resize + 中文宽字符输出 + 颜色 + altscreen + Ctrl+C
    let sshd = start_test_sshd(home.path(), &[]).await;
    let mut tc = start_client(vec![], String::new());
    let auth = AuthParams::password {
        password: "test-pass".into(),
    };
    let info = tc
        .core
        .pty_open("s1", make_pty(sshd.port, auth.clone()))
        .await
        .unwrap();
    assert_eq!(info.channel, 1);
    assert_eq!(
        collect_pty(&mut tc.pty_rx, "s1", "$ ").await,
        "RusTerm test sshd ready\r\n$ "
    );
    let kh = std::fs::read_to_string(home.path().join("known_hosts")).unwrap();
    assert!(
        kh.contains("ssh-ed25519"),
        "remember should persist host key: {kh}"
    );

    tc.core.pty_write("s1", "echo hello-core\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "hello-core")
            .await
            .contains("hello-core")
    );

    tc.core.pty_resize("s1", 132, 43).unwrap();
    tc.core.pty_write("s1", "stty size\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "43 132")
            .await
            .contains("43 132")
    );

    tc.core.pty_write("s1", "cjk\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "中文DEF混排")
            .await
            .contains("第一行：你好世界")
    );

    tc.core.pty_write("s1", "table\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "| Col1 |")
            .await
            .contains("alpha")
    );

    tc.core.pty_write("s1", "colors\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "TrueColor")
            .await
            .contains("\x1b[38;2;")
    );

    tc.core.pty_write("s1", "ls -la\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "README.txt")
            .await
            .contains("-rw-r--r--")
    );

    tc.core.pty_write("s1", "altscreen\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "中文宽字符第二行")
            .await
            .contains("?1049h")
    );
    tc.core.pty_write("s1", "q").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "回到主屏")
            .await
            .contains("?1049l")
    );

    tc.core.pty_write("s1", "sleep 5\r").unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    tc.core.pty_write("s1", "\x03").unwrap();
    assert!(collect_pty(&mut tc.pty_rx, "s1", "^C").await.contains("^C"));
    // 确认中断后 shell 仍能响应新命令
    tc.core.pty_write("s1", "echo after-int\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "after-int")
            .await
            .contains("after-int")
    );

    // OSC 标题 / OSC 7 / OSC 52 透传到 PTY 字节流
    tc.core.pty_write("s1", "osc-title 中文标签\r").unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "s1", "<title set: 中文标签>")
            .await
            .contains("\x1b]2;中文标签\x07")
    );

    tc.core.pty_close("s1").ok();
    tc.core.connection_close(&info.connection_id).ok();

    // 2. ed25519 明文私钥登录
    let key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let key_path = home.path().join("id_test_ed25519");
    std::fs::write(
        &key_path,
        key.to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .unwrap(),
    )
    .unwrap();
    std::fs::write(
        home.path().join(".ssh").join("authorized_keys"),
        key.public_key().to_openssh().unwrap(),
    )
    .ok();
    // 走 allow-pubkey 显式白名单更稳：重启带公钥白名单实例
    drop(sshd);
    let pubkey_file = home.path().join("pubkeys.txt");
    std::fs::write(&pubkey_file, key.public_key().to_openssh().unwrap()).unwrap();
    let sshd2 = start_test_sshd(
        home.path(),
        &["--allow-pubkey", pubkey_file.to_str().unwrap()],
    )
    .await;
    let mut key_pty = make_pty(
        sshd2.port,
        AuthParams::Key {
            private_key: None,
            private_key_path: Some(key_path.to_string_lossy().into_owned()),
            passphrase: None,
        },
    );
    tc.core.pty_open("key1", key_pty.clone()).await.unwrap();
    assert!(
        collect_pty(&mut tc.pty_rx, "key1", "$ ")
            .await
            .contains("ready")
    );
    tc.core.pty_close("key1").ok();
    key_pty = make_pty(1, auth);
    let _ = key_pty;

    // 3. keyboard-interactive 两轮 2FA
    let sshd3 = start_test_sshd(home.path(), &["--kbd-2fa"]).await;
    let mut tc2 = start_client(
        vec![vec!["654321".into()], vec!["9876".into()]],
        String::new(),
    );
    let kbd_auth = AuthParams::KeyboardInteractive;
    tc2.core
        .pty_open("kbd1", make_pty(sshd3.port, kbd_auth))
        .await
        .unwrap();
    assert!(
        collect_pty(&mut tc2.pty_rx, "kbd1", "$ ")
            .await
            .contains("ready")
    );
    tc2.core.pty_close("kbd1").ok();

    // 4. 加密私钥口令提示（自动生成加密 ed25519 文件与口令）
    let enc_file = home.path().join("encrypted_key");
    let sshd4 = start_test_sshd(
        home.path(),
        &["--encrypted-key-file", enc_file.to_str().unwrap()],
    )
    .await;

    let (prompts_tx, mut prompts_rx) = mpsc::unbounded_channel::<String>();
    let (core4, mut rx4) = CoreHandle::spawn().unwrap();
    let core4_inner = core4.clone();
    tokio::spawn(async move {
        while let Some(ev) = rx4.recv().await {
            match ev {
                CoreEvent::HostKeyPrompt { id, .. } => {
                    core4_inner.respond_hostkey(&id, true, true).await.ok();
                }
                CoreEvent::PassphrasePrompt { id, prompt, .. } => {
                    prompts_tx.send(prompt).ok();
                    core4_inner
                        .respond_auth(&id, AuthReply::Passphrase(Some("test-key-pass".into())))
                        .await
                        .ok();
                }
                _ => {}
            }
        }
    });
    let enc_pty = make_pty(
        sshd4.port,
        AuthParams::Key {
            private_key: None,
            private_key_path: Some(enc_file.to_string_lossy().into_owned()),
            passphrase: None,
        },
    );
    // 加密私钥连接若未显式开 PTY 输出，这里用 connection_open 验证认证与口令回填
    let conn_res = core4
        .connection_open(rus_term_core::types::ConnectionParams {
            id: Some("conn-enc".into()),
            host: "127.0.0.1".into(),
            port: Some(sshd4.port),
            username: Some("tester".into()),
            auth: enc_pty.auth,
            use_ssh_config: false,
            keepalive_secs: 0,
            proxy_jump: None,
        })
        .await;
    assert!(
        conn_res.is_ok(),
        "encrypted key connection failed: {:?}",
        conn_res.err()
    );
    let hint = tokio::time::timeout(Duration::from_secs(2), prompts_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        hint.contains("私钥口令"),
        "expected passphrase prompt, got {hint}"
    );
}
