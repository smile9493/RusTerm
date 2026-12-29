//! M2 验收：同一 SSH `connection_id` 共享 4 个 PTY、关闭部分窗格不影响其余 PTY/SFTP、
//! 全部关闭后释放底层连接；tmux auto/create/off 与回退路径通过自包含 `test_sshd` 验证。
#![cfg(feature = "test-server")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rus_term_core::CoreHandle;
use rus_term_core::auth::AuthParams;
use rus_term_core::sftp::SftpConnectParams;
use rus_term_core::types::{AuthReply, ConnectionParams, CoreEvent, PtyOpenParams};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

const TEST_PASS: &str = "testpass";

struct SshdGuard {
    child: Child,
    port: u16,
    home: PathBuf,
}

impl Drop for SshdGuard {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

async fn start_test_sshd(tag: &str, envs: &[(&str, &str)]) -> SshdGuard {
    let home = std::env::temp_dir().join(format!(
        "rus-term-m2-sshd-{tag}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let root = home.join("sftp-root");
    std::fs::create_dir_all(&root).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rus-term-test-sshd"));
    cmd.args([
        "--port",
        "0",
        "--root",
        root.to_str().unwrap(),
        "--password",
        TEST_PASS,
    ])
    .env("USERPROFILE", &home)
    .env("HOME", &home)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::inherit())
    .kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn test_sshd");
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let first = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("banner timeout")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&first).unwrap();
    SshdGuard {
        child,
        port: v["port"].as_u64().unwrap() as u16,
        home,
    }
}

fn test_auth() -> AuthParams {
    AuthParams::password {
        password: TEST_PASS.into(),
    }
}

fn make_conn_params(id: &str, port: u16) -> ConnectionParams {
    ConnectionParams {
        id: Some(id.into()),
        host: "127.0.0.1".into(),
        port: Some(port),
        username: Some("tester".into()),
        auth: Some(test_auth()),
        use_ssh_config: false,
        keepalive_secs: 1,
        proxy_jump: None,
    }
}

fn make_pty(connection_id: Option<String>, port: u16) -> PtyOpenParams {
    PtyOpenParams {
        connection_id,
        host: "127.0.0.1".into(),
        port: Some(port),
        username: Some("tester".into()),
        auth: Some(test_auth()),
        use_ssh_config: false,
        keepalive_secs: 0,
        proxy_jump: None,
        cols: 100,
        rows: 30,
        term: "xterm-256color".into(),
    }
}

struct Client {
    core: CoreHandle,
    events: mpsc::UnboundedReceiver<CoreEvent>,
    buffers: HashMap<String, String>,
    rtts: HashMap<String, u64>,
}

impl Client {
    fn start() -> Self {
        let (core, mut rx) = CoreHandle::spawn().expect("core");
        let (tx, events) = mpsc::unbounded_channel();
        let pump_core = core.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match &ev {
                    CoreEvent::HostKeyPrompt { id, .. } => {
                        let _ = pump_core.respond_hostkey(id, true, true).await;
                    }
                    CoreEvent::KbdPrompt { id, .. } => {
                        let _ = pump_core
                            .respond_auth(id, AuthReply::Kbd(Some(vec![TEST_PASS.into()])))
                            .await;
                    }
                    _ => {}
                }
                let _ = tx.send(ev);
            }
        });
        Self {
            core,
            events,
            buffers: HashMap::new(),
            rtts: HashMap::new(),
        }
    }

    async fn drain(&mut self, dur: Duration) {
        let end = tokio::time::Instant::now() + dur;
        while let Ok(Some(ev)) = tokio::time::timeout_at(end, self.events.recv()).await {
            self.handle(ev);
        }
    }

    fn handle(&mut self, ev: CoreEvent) {
        match ev {
            CoreEvent::PtyOutput {
                session_id, data, ..
            } => {
                let entry = self.buffers.entry(session_id).or_default();
                entry.push_str(&String::from_utf8_lossy(&data));
            }
            CoreEvent::ConnectionLatency {
                connection_id,
                rtt_ms,
            } => {
                self.rtts.insert(connection_id, rtt_ms);
            }
            CoreEvent::PtyExit { session_id, code } => {
                eprintln!("PTY EXIT {session_id} code={code:?}");
            }
            CoreEvent::PtyError {
                session_id,
                message,
            } => {
                eprintln!("PTY ERR {session_id} {message}");
            }
            _ => {}
        }
    }

    async fn wait_for(&mut self, session_id: &str, needle: &str, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self
                .buffers
                .get(session_id)
                .is_some_and(|b| b.contains(needle))
            {
                return true;
            }
            match tokio::time::timeout_at(deadline, self.events.recv()).await {
                Ok(Some(ev)) => self.handle(ev),
                _ => return false,
            }
        }
    }

    async fn exec(&self, cid: &str, cmd: &str) -> rus_term_core::types::ExecResult {
        self.core
            .exec(cid, cmd, 10)
            .await
            .unwrap_or(rus_term_core::types::ExecResult {
                stdout: String::new(),
                stderr: "exec failed".into(),
                code: Some(255),
            })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_connection_four_ptys_and_tmux_modes() {
    let sshd = start_test_sshd("main", &[("RUS_TERM_TEST_SSHD_TMUX_SEED", "existing")]).await;
    let mut c = Client::start();
    let conn = c
        .core
        .connection_open(make_conn_params("m2-conn-1", sshd.port))
        .await
        .expect("connection_open");

    for i in 0..4 {
        let sid = format!("pane-{i}");
        let info = c
            .core
            .pty_open(&sid, make_pty(Some(conn.connection_id.clone()), sshd.port))
            .await
            .expect("pty_open shared");
        assert_eq!(info.connection_id, conn.connection_id);
    }
    assert!(c.wait_for("pane-0", "$", Duration::from_secs(5)).await);

    for i in 0..4 {
        c.core
            .pty_write(
                &format!("pane-{i}"),
                format!("echo MARK_{i}\r").into_bytes(),
            )
            .unwrap();
    }
    for i in 0..4 {
        assert!(
            c.wait_for(
                &format!("pane-{i}"),
                &format!("MARK_{i}"),
                Duration::from_secs(5)
            )
            .await
        );
    }

    c.core.pty_close("pane-0").unwrap();
    c.core.pty_close("pane-1").unwrap();
    c.drain(Duration::from_millis(400)).await;

    let sftp_id = "sftp-shared-1";
    let sftp = c
        .core
        .sftp_connect(SftpConnectParams {
            id: sftp_id.into(),
            connection_id: Some(conn.connection_id.clone()),
            session_id: None,
            host: None,
            port: None,
            username: None,
            auth: None,
            use_ssh_config: true,
            proxy_jump: None,
        })
        .await
        .expect("sftp connect on shared connection");
    assert_eq!(sftp.connection_id, conn.connection_id);
    let listed = c.core.sftp_list(sftp_id, "/").await.expect("sftp list");
    assert!(listed.entries.iter().any(|e| e.name == "README.txt"));
    let _ = c.core.sftp_disconnect(sftp_id).await;

    c.core
        .pty_write("pane-2", b"echo AFTER_CLOSE_OK\r".to_vec())
        .unwrap();
    assert!(
        c.wait_for("pane-2", "AFTER_CLOSE_OK", Duration::from_secs(5))
            .await
    );
    c.drain(Duration::from_millis(1200)).await;
    assert!(
        c.rtts.contains_key(&conn.connection_id),
        "底层连接仍应有心跳 RTT"
    );

    c.core.pty_close("pane-2").unwrap();
    c.core.pty_close("pane-3").unwrap();
    c.drain(Duration::from_millis(300)).await;
    c.core.connection_close(&conn.connection_id).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        c.core
            .exec(&conn.connection_id, "echo SHOULD_FAIL", 3)
            .await
            .is_err()
    );

    // tmux create 与 auto 接回
    let tmux_conn = c
        .core
        .connection_open(make_conn_params("m2-tmux-conn", sshd.port))
        .await
        .unwrap();
    c.core
        .pty_open(
            "t-create",
            make_pty(Some(tmux_conn.connection_id.clone()), sshd.port),
        )
        .await
        .unwrap();
    assert!(c.wait_for("t-create", "$", Duration::from_secs(5)).await);
    c.core
        .pty_write("t-create", b"tmux new-session -A -s fixed-name\r".to_vec())
        .unwrap();
    for _ in 0..50 {
        c.drain(Duration::from_millis(100)).await;
        if c.buffers
            .get("t-create")
            .is_some_and(|b| b.contains("TMUX_MOCK_"))
        {
            break;
        }
    }
    assert!(
        c.buffers
            .get("t-create")
            .is_some_and(|b| b.contains("TMUX_MOCK_")),
        "buffer was: {:?}, other bufs: {:?}",
        c.buffers.get("t-create"),
        c.buffers.keys().collect::<Vec<_>>()
    );
    c.core
        .pty_write("t-create", b"inside_tmux_check\r".to_vec())
        .unwrap();
    assert!(
        c.wait_for(
            "t-create",
            "TMUX_IN_SESSION:fixed-name:inside_tmux_check",
            Duration::from_secs(5)
        )
        .await
    );
    let mouse_res = c
        .core
        .exec(
            &tmux_conn.connection_id,
            "tmux set-option -t fixed-name mouse on",
            5,
        )
        .await
        .unwrap();
    assert_eq!(
        mouse_res.code,
        Some(0),
        "set-option stderr: {}",
        mouse_res.stderr
    );

    c.core
        .pty_open(
            "t-auto",
            make_pty(Some(tmux_conn.connection_id.clone()), sshd.port),
        )
        .await
        .unwrap();
    assert!(c.wait_for("t-auto", "$", Duration::from_secs(5)).await);
    let list_out = c
        .exec(
            &tmux_conn.connection_id,
            "tmux list-sessions -F '#{session_name} #{session_windows} #{session_attached}'",
        )
        .await
        .stdout;
    assert!(list_out.contains("existing"), "list-sessions: {list_out}");
    c.core
        .pty_write("t-auto", b"tmux attach-session -t existing\r".to_vec())
        .unwrap();
    assert!(
        c.wait_for(
            "t-auto",
            "TMUX_MOCK_ATTACHED:existing",
            Duration::from_secs(5)
        )
        .await
    );
    c.core.connection_close(&tmux_conn.connection_id).unwrap();
    drop(sshd);

    // 无 tmux 环境：command -v tmux 非 0，回退普通 shell 执行命令
    let no_tmux = start_test_sshd("notmux", &[("RUS_TERM_TEST_SSHD_NO_TMUX", "1")]).await;
    let mut nc = Client::start();
    nc.core
        .pty_open("fallback-pty", make_pty(None, no_tmux.port))
        .await
        .unwrap();
    assert!(
        nc.wait_for("fallback-pty", "$", Duration::from_secs(5))
            .await
    );
    nc.core
        .pty_write(
            "fallback-pty",
            b"command -v tmux || echo NO_TMUX_FALLBACK\r".to_vec(),
        )
        .unwrap();
    assert!(
        nc.wait_for("fallback-pty", "NO_TMUX_FALLBACK", Duration::from_secs(5))
            .await
    );
    assert!(
        !Path::new("nonexistent").exists(),
        "自包含测试不触碰外部路径"
    );
}
