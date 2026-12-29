//! M3 真实 `test_sshd` 集成验收：导入后免输密码连接、私钥库 + 口令连接、口令重试、多轮 2FA 与公钥部署。
//!
//! 运行前构建测试服务器：`cargo build -p rus-term-core --features test-server --bin rus-term-test-sshd`。

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use rus_term_core::CoreHandle;
use rus_term_core::auth::AuthParams;
use rus_term_core::types::{AuthReply, ConnectionParams, CoreEvent};
use rus_term_desktop::session_controller::build_conn_open_params;
use rus_term_desktop::vault_actions::{deploy_key_on_connection, deploy_key_with_temp_conn};
use rus_term_desktop::vault_bridge::{auth_params_with_vault, resolve_secrets};
use rus_term_vault::{CredentialKind, GeneratedKeyKind};
use rus_term_view_logic::model::{AuthKind, ConnectionProfile, TmuxMode, new_uuid_v4};
use rus_term_view_logic::storage::StoredConnection;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

struct SshdGuard {
    child: Child,
    port: u16,
}

impl Drop for SshdGuard {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

fn sshd_binary() -> Option<PathBuf> {
    let mut cur = std::env::current_exe().ok()?;
    loop {
        for cand in [
            cur.join("rus-term-test-sshd.exe"),
            cur.join("debug").join("rus-term-test-sshd.exe"),
        ] {
            if cand.exists() {
                return Some(cand);
            }
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

async fn start_test_sshd(home: &Path, extra_args: &[&str]) -> Option<SshdGuard> {
    let bin = sshd_binary()?;
    let root = home.join("sftp-root");
    let mut cmd = Command::new(bin);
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
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let first = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .ok()?
        .unwrap()?;
    let v: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(v["event"], "listening");
    Some(SshdGuard {
        child,
        port: v["port"].as_u64().unwrap() as u16,
    })
}

fn init_known_hosts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let p = std::env::temp_dir().join("rusterm-m3-it-known-hosts");
        unsafe { std::env::set_var("RUS_TERM_KNOWN_HOSTS", p) };
    });
}

struct TestHarness {
    core: CoreHandle,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        for t in self.tasks.drain(..) {
            t.abort();
        }
    }
}

fn start_harness(
    kbd_answers: Vec<Vec<String>>,
    pass_prompts: Vec<String>,
    cancel_passphrases: bool,
) -> TestHarness {
    let (core, mut rx) = CoreHandle::spawn().expect("spawn core");
    let inner = core.clone();
    let task = tokio::spawn(async move {
        let mut kbd = std::collections::VecDeque::from(kbd_answers);
        let mut passes = std::collections::VecDeque::from(pass_prompts);
        while let Some(ev) = rx.recv().await {
            match ev {
                CoreEvent::HostKeyPrompt { id, .. } => {
                    inner.respond_hostkey(&id, true, true).await.ok();
                }
                CoreEvent::KbdPrompt { id, prompts, .. } => {
                    let next = kbd.pop_front().unwrap_or_else(|| {
                        prompts
                            .iter()
                            .map(|(p, _)| {
                                if p.contains("OTP") {
                                    "654321".into()
                                } else {
                                    "9876".into()
                                }
                            })
                            .collect()
                    });
                    inner
                        .respond_auth(&id, AuthReply::Kbd(Some(next)))
                        .await
                        .ok();
                }
                CoreEvent::PassphrasePrompt { id, .. } => {
                    let ans = if cancel_passphrases {
                        None
                    } else {
                        Some(passes.pop_front().unwrap_or_else(|| "test-key-pass".into()))
                    };
                    inner
                        .respond_auth(&id, AuthReply::Passphrase(ans))
                        .await
                        .ok();
                }
                _ => {}
            }
        }
    });
    TestHarness {
        core,
        tasks: vec![task],
    }
}

fn base_profile(auth_kind: AuthKind, port: u16) -> ConnectionProfile {
    ConnectionProfile {
        id: Some(format!("prof-{}", new_uuid_v4())),
        name: "it-profile".into(),
        host: "127.0.0.1".into(),
        port: Some(port),
        username: Some("tester".into()),
        auth_kind,
        private_key_path: None,
        proxy_jump: None,
        tunnels: Vec::new(),
        group: None,
        startup_command: None,
        tmux_mode: TmuxMode::Off,
        tmux_session: None,
        tmux_mouse: true,
        country_code: None,
        tags: Vec::new(),
        env_level: None,
    }
}

fn stored_with_fields(profile: &ConnectionProfile, fields: &[(&str, &str)]) -> StoredConnection {
    let mut map: serde_json::Map<String, serde_json::Value> = serde_json::to_value(profile)
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    for (k, v) in fields {
        map.insert(
            (*k).to_string(),
            serde_json::Value::String((*v).to_string()),
        );
    }
    StoredConnection::from_raw(map).unwrap()
}

async fn open_with_profile(
    core: &CoreHandle,
    root: &Path,
    stored: &[StoredConnection],
    profile: &ConnectionProfile,
) -> Result<String, String> {
    let resolved = resolve_secrets(root, stored, profile, None, true);
    let auth = auth_params_with_vault(profile, None, &resolved);
    let cid = format!("it-conn-{}", new_uuid_v4());
    core.connection_open(build_conn_open_params(&cid, profile, auth))
        .await?;
    Ok(cid)
}

async fn exec_ok(core: &CoreHandle, cid: &str, cmd: &str) -> bool {
    core.exec(cid, cmd, 15)
        .await
        .is_ok_and(|r| r.code == Some(0))
}

fn base64_std(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        s.push(T[((n >> 18) & 63) as usize] as char);
        s.push(T[((n >> 12) & 63) as usize] as char);
        s.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        s.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m3_vault_import_encrypted_key_2fa_and_deploy_against_test_sshd() {
    init_known_hosts();
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("legacy");
    let dst = tmp.path().join("native");
    let home_pw = tmp.path().join("home_pw");
    let home_key = tmp.path().join("home_key");
    let home_kbd = tmp.path().join("home_kbd");
    let home_deploy = tmp.path().join("home_deploy");
    let home_deploy2 = tmp.path().join("home_deploy2");
    for d in [
        &src,
        &dst,
        &home_pw,
        &home_key,
        &home_kbd,
        &home_deploy,
        &home_deploy2,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }

    // 1) 旧目录 v10 凭据导入 -> 原生 RT01 凭据 -> 免输密码连接
    let raw_key = [0x33u8; 32];
    rus_term_vault::write_local_state_for_test(&src, &raw_key).unwrap();
    let Some(sshd_pw) = start_test_sshd(&home_pw, &[]).await else {
        eprintln!("rus-term-test-sshd binary missing; skip");
        return;
    };
    let enc_b64 = base64_std(&rus_term_vault::encrypt_v10_for_test_with_key(
        &raw_key,
        b"test-pass",
    ));
    std::fs::write(
        src.join("credentials.json"),
        serde_json::json!([
            { "id": "cred-legacy-pw", "name": "旧库密码", "kind": "password", "secretEnc": enc_b64 }
        ])
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        src.join("connections.json"),
        serde_json::json!([
            {
                "id": "p-imported", "name": "导入主机", "host": "127.0.0.1", "port": sshd_pw.port,
                "username": "tester", "authKind": "password", "secretId": "cred-legacy-pw"
            }
        ])
        .to_string(),
    )
    .unwrap();
    let src_snapshot = std::fs::read(src.join("credentials.json")).unwrap();
    let report = rus_term_vault::import_legacy_dir(&src, &dst).unwrap();
    assert_eq!(report.profiles_added, 1);
    assert_eq!(report.credentials_added, 1);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(
        src_snapshot,
        std::fs::read(src.join("credentials.json")).unwrap()
    );

    let stored = rus_term_view_logic::storage::load_connections(
        &rus_term_view_logic::storage::DataPaths::new(dst.clone()),
    )
    .unwrap();
    let imported_profile = &stored[0].profile;
    assert_eq!(imported_profile.port, Some(sshd_pw.port));
    let h1 = start_harness(vec![], vec![], true);
    let cid1 = open_with_profile(&h1.core, &dst, &stored, imported_profile)
        .await
        .expect("imported credential connects passwordless");
    assert!(exec_ok(&h1.core, &cid1, "echo imported-ok").await);
    h1.core.connection_close(&cid1).ok();

    // 2) 私钥库生成加密 Ed25519（带口令）+ 保存 passphraseId，连接时解密 PEM 免口令登录
    let (key_meta, pub_line) = rus_term_vault::generate_key_pair(
        &dst,
        GeneratedKeyKind::Ed25519,
        "it-enc-key",
        Some("test-key-pass"),
    )
    .unwrap();
    let pub_file = tmp.path().join("pubkeys.txt");
    std::fs::write(&pub_file, &pub_line).unwrap();
    let Some(sshd_key) =
        start_test_sshd(&home_key, &["--allow-pubkey", pub_file.to_str().unwrap()]).await
    else {
        return;
    };
    let pp_cred = rus_term_vault::upsert_credential(
        &dst,
        None,
        "it 私钥口令",
        CredentialKind::Passphrase,
        "test-key-pass",
    )
    .unwrap();
    let prof_key = base_profile(AuthKind::Key, sshd_key.port);
    let st_key = stored_with_fields(
        &prof_key,
        &[
            ("privateKeyId", &key_meta.id),
            ("passphraseId", &pp_cred.id),
        ],
    );
    let cid2 = open_with_profile(&h1.core, &dst, std::slice::from_ref(&st_key), &prof_key)
        .await
        .expect("encrypted key with vault passphrase connects");
    assert!(exec_ok(&h1.core, &cid2, "echo key-ok").await);
    h1.core.connection_close(&cid2).ok();

    // 3) 私钥口令错误重试：不传初始 passphrase，第一轮给错误口令，第二轮给正确口令
    let (core3, mut rx3) = CoreHandle::spawn().unwrap();
    let inner3 = core3.clone();
    let pump3 = tokio::spawn(async move {
        let mut tries = 0u32;
        while let Some(ev) = rx3.recv().await {
            if let CoreEvent::PassphrasePrompt { id, .. } = ev {
                tries += 1;
                let ans = if tries == 1 {
                    "wrong-pass"
                } else {
                    "test-key-pass"
                };
                inner3
                    .respond_auth(&id, AuthReply::Passphrase(Some(ans.into())))
                    .await
                    .ok();
            }
        }
    });
    let resolved_no_pp = rus_term_desktop::vault_bridge::ResolvedSecrets {
        key_pem: Some(rus_term_vault::read_key_pem(&dst, &key_meta.id, None).unwrap()),
        ..Default::default()
    };
    let auth3 = auth_params_with_vault(&prof_key, None, &resolved_no_pp);
    let cid3 = format!("retry-{}", new_uuid_v4());
    core3
        .connection_open(build_conn_open_params(&cid3, &prof_key, auth3))
        .await
        .expect("passphrase retry succeeds on second try");
    pump3.abort();
    core3.connection_close(&cid3).ok();

    // 4) 多轮 keyboard-interactive 2FA（OTP + PIN）
    let Some(sshd_kbd) = start_test_sshd(&home_kbd, &["--kbd-2fa"]).await else {
        return;
    };
    let mut prof_kbd = base_profile(AuthKind::KeyboardInteractive, sshd_kbd.port);
    prof_kbd.id = Some("prof-kbd".into());
    let cid4 = format!("kbd-{}", new_uuid_v4());
    let mut params4: ConnectionParams =
        build_conn_open_params(&cid4, &prof_kbd, AuthParams::KeyboardInteractive);
    params4.use_ssh_config = false;
    let (prompt_count_tx, mut prompt_count_rx) = tokio::sync::mpsc::unbounded_channel::<usize>();
    let (core4, mut rx4) = CoreHandle::spawn().unwrap();
    let inner4 = core4.clone();
    let pump4 = tokio::spawn(async move {
        let mut seen_prompts = 0usize;
        while let Some(ev) = rx4.recv().await {
            match ev {
                CoreEvent::HostKeyPrompt { id, .. } => {
                    inner4.respond_hostkey(&id, true, true).await.ok();
                }
                CoreEvent::KbdPrompt { id, prompts, .. } => {
                    seen_prompts += 1;
                    let n = seen_prompts;
                    let is_otp = prompts.iter().any(|(p, _)| p.contains("OTP"));
                    let ans = if is_otp { "654321" } else { "9876" };
                    inner4
                        .respond_auth(&id, AuthReply::Kbd(Some(vec![ans.into()])))
                        .await
                        .ok();
                    prompt_count_tx.send(n).ok();
                }
                _ => {}
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(15), core4.connection_open(params4))
        .await
        .expect("2FA connection timeout")
        .expect("2FA connection succeeds");
    let max_round = tokio::time::timeout(Duration::from_secs(2), async {
        let mut last = 0;
        while let Some(n) = prompt_count_rx.recv().await {
            last = last.max(n);
            if n >= 2 {
                break;
            }
        }
        last
    })
    .await
    .unwrap_or(0);
    assert!(
        max_round >= 2,
        "应至少经历两轮 KBD 弹窗（OTP + PIN），实际 {max_round}"
    );
    core4.connection_close(&cid4).ok();
    pump4.abort();

    // 5) 公钥部署：临时连接部署到 home_deploy，并在文件写入后去重
    let pubkey_plain =
        rus_term_vault::generate_key_pair(&dst, GeneratedKeyKind::Ed25519, "it-deploy-key", None)
            .unwrap()
            .1;
    let prof_dep = base_profile(AuthKind::Password, sshd_pw.port);
    let stored_dep: Vec<StoredConnection> = Vec::new();
    let msg1 = deploy_key_with_temp_conn(
        h1.core.clone(),
        &dst,
        &stored_dep,
        &prof_dep,
        Some("test-pass"),
        &pubkey_plain,
    )
    .await
    .expect("deploy via temp connection");
    assert!(msg1.contains("authorized_keys"));
    let msg2 = deploy_key_with_temp_conn(
        h1.core.clone(),
        &dst,
        &stored_dep,
        &prof_dep,
        Some("test-pass"),
        &pubkey_plain,
    )
    .await
    .expect("redeploy via temp connection");
    assert!(msg2.contains("authorized_keys"));
    drop(sshd_pw);

    // 复用已有连接部署到第二个 sshd，并验证 authorized_keys 内容去重
    let Some(sshd_dep) = start_test_sshd(&home_deploy2, &[]).await else {
        return;
    };
    let prof_dep2 = base_profile(AuthKind::Password, sshd_dep.port);
    let cid5 = format!("dep2-explicit-{}", new_uuid_v4());
    h1.core
        .connection_open(build_conn_open_params(
            &cid5,
            &prof_dep2,
            AuthParams::password {
                password: "test-pass".into(),
            },
        ))
        .await
        .unwrap();
    let msg3 = deploy_key_on_connection(h1.core.clone(), &cid5, &pubkey_plain)
        .await
        .expect("deploy on existing connection");
    assert!(msg3.contains("authorized_keys"));
    deploy_key_on_connection(h1.core.clone(), &cid5, &pubkey_plain)
        .await
        .expect("second deploy on existing connection");
    let ak = std::fs::read_to_string(home_deploy2.join(".ssh").join("authorized_keys")).unwrap();
    let want = pubkey_plain.trim();
    assert_eq!(
        ak.lines().filter(|l| l.trim() == want).count(),
        1,
        "公钥重复追加: {ak}"
    );
    h1.core.connection_close(&cid5).ok();
}
