mod common;

use std::time::Duration;

use common::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn keyboard_interactive_multiround_and_keepalive_disconnect() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _task) = start_ssh_server(AuthMode::KbdTwoStep).await;
    let eng = spawn_engine(home.path(), &[]).await;
    let mut ws = WsTest::connect(eng.port, &eng.token).await;

    ws.kbd_script
        .push_back((vec!["OTP".into()], vec!["654321".into()]));
    ws.kbd_script
        .push_back((vec!["PIN".into()], vec!["9876".into()]));

    let r = ws
        .request(
            "session.open",
            json!({
                "id": "kbd1", "host": "127.0.0.1", "port": addr.port(), "username": "alice",
                "auth": {"type": "keyboard-interactive"},
                "useSshConfig": false, "keepaliveSecs": 1, "cols": 80, "rows": 24
            }),
        )
        .await;
    assert!(r.get("error").is_none(), "session.open 失败: {r}");

    // 校验两轮提示内容、echo=false 均透传给前端
    assert_eq!(
        ws.kbd_seen.len(),
        2,
        "应有 2 轮表单，实际: {}",
        ws.kbd_seen.len()
    );
    assert_eq!(ws.kbd_seen[0]["prompts"][0]["prompt"], json!("OTP code: "));
    assert_eq!(ws.kbd_seen[0]["prompts"][0]["echo"], json!(false));
    assert_eq!(ws.kbd_seen[1]["prompts"][0]["prompt"], json!("PIN: "));
    println!("OK 2FA 两轮表单弹窗+自动应答通过");

    let ch = r["result"]["channel"].as_u64().unwrap() as u32;
    ws.pump_for(300).await;
    ws.bins.clear();
    ws.request("session.write", json!({"id": "kbd1", "data": "hello-tty"}))
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !ws.output_text(ch).contains("hello-tty") {
        ws.pump_once(100).await;
    }
    assert!(
        ws.output_text(ch).contains("hello-tty"),
        "PTY 回显未收到: {}",
        ws.output_text(ch)
    );

    ws.request(
        "session.resize",
        json!({"id": "kbd1", "cols": 123, "rows": 45}),
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !ws.output_text(ch).contains("WINSIZE:123x45") {
        ws.pump_once(100).await;
    }
    assert!(
        ws.output_text(ch).contains("WINSIZE:123x45"),
        "window_change 未生效: {}",
        ws.output_text(ch)
    );
    println!("OK PTY 回显与 window_change 生效");

    // keepalive RTT 上报
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline
        && !ws.events.iter().any(|e| e["event"] == "session.latency")
    {
        ws.pump_once(200).await;
    }
    assert!(
        ws.events
            .iter()
            .any(|e| e["event"] == "session.latency" && e["data"]["rttMs"].is_u64())
    );
    println!("OK keepalive 延迟事件 session.latency 收到");

    // 服务端关闭连接 → session.disconnected 事件（前端据此弹重连提示）
    ws.request("session.write", json!({"id": "kbd1", "data": "kill-conn"}))
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline
        && !ws
            .events
            .iter()
            .any(|e| e["event"] == "session.disconnected")
    {
        ws.pump_once(200).await;
    }
    assert!(
        ws.events
            .iter()
            .any(|e| e["event"] == "session.disconnected"),
        "应有断线事件"
    );
    println!("OK 异常断开发 session.disconnected 事件");

    ws.close().await;
    eng.shutdown_on_stdin_eof().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_config_alias_and_two_hop_proxy_jump() {
    let home = tempfile::tempdir().unwrap();
    let ssh_dir = home.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let (key_path, pub_key) = write_key_pair(&ssh_dir, "id_jump", None);

    let (h1_addr, _t1) = start_ssh_server(AuthMode::Jump).await;
    let (h2_addr, _t2) = start_ssh_server(AuthMode::Jump).await;
    let (tgt_addr, _tt) = start_ssh_server(AuthMode::PublicKeyOnly(vec![pub_key])).await;

    let config_text = format!(
        "Host hop1\n    HostName 127.0.0.1\n    Port {}\n    User jump1\n    IdentityFile {}\n\n\
         Host hop2\n    HostName 127.0.0.1\n    Port {}\n    User jump2\n    IdentityFile {}\n\n\
         Host inner\n    HostName 127.0.0.1\n    Port {}\n    User targetuser\n    IdentityFile {}\n    ProxyJump hop1,hop2\n",
        h1_addr.port(),
        key_path.display(),
        h2_addr.port(),
        key_path.display(),
        tgt_addr.port(),
        key_path.display(),
    );
    std::fs::write(ssh_dir.join("config"), config_text).unwrap();

    let eng = spawn_engine(home.path(), &[]).await;
    let mut ws = WsTest::connect(eng.port, &eng.token).await;

    let r = ws
        .request(
            "session.open",
            json!({
                "id": "jump1", "host": "inner", "auth": {"type": "auto"},
                "cols": 80, "rows": 24, "keepaliveSecs": 10
            }),
        )
        .await;
    assert!(r.get("error").is_none(), "ProxyJump+config 打开失败: {r}");
    assert_eq!(
        r["result"]["target"],
        json!(format!("targetuser@127.0.0.1:{}", tgt_addr.port()))
    );
    println!(
        "OK ssh_config 别名解析 + 两跳 ProxyJump(含 hop2 走 direct-tcpip) + IdentityFile 自动认证通过"
    );

    ws.pump_for(300).await;
    assert!(
        ws.output_text(r["result"]["channel"].as_u64().unwrap() as u32)
            .contains("SHELL_READY")
    );
    ws.request("session.close", json!({"id": "jump1"})).await;
    ws.close().await;
    eng.shutdown_on_stdin_eof().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agent_auth_via_ssh_auth_sock() {
    use russh::keys::agent::client::AgentClient;
    use tokio::net::UnixStream;

    #[derive(Clone)]
    struct TestAgent;
    impl russh::keys::agent::server::Agent for TestAgent {}

    let home = tempfile::tempdir().unwrap();
    let sock = home.path().join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let _srv = tokio::spawn(russh::keys::agent::server::serve(
        tokio_stream::wrappers::UnixListenerStream::new(listener),
        TestAgent,
    ));

    let (key_path, pub_key) = write_key_pair(home.path(), "agentkey", None);
    let private_key = russh::keys::load_secret_key(&key_path, None).unwrap();
    let stream = UnixStream::connect(&sock).await.unwrap();
    let mut agent = AgentClient::connect(stream);
    agent.add_identity(&private_key, &[]).await.unwrap();

    let (addr, _t) = start_ssh_server(AuthMode::PublicKeyOnly(vec![pub_key])).await;
    let eng = spawn_engine(home.path(), &[("SSH_AUTH_SOCK", sock.to_str().unwrap())]).await;
    let mut ws = WsTest::connect(eng.port, &eng.token).await;

    let r = ws
        .request(
            "session.open",
            json!({
                "id": "ag1", "host": "127.0.0.1", "port": addr.port(), "username": "agentuser",
                "auth": {"type": "agent"}, "useSshConfig": false
            }),
        )
        .await;
    assert!(r.get("error").is_none(), "Agent 认证失败: {r}");
    println!("OK Agent 认证（SSH_AUTH_SOCK）通过");

    let r2 = ws.request("session.open", json!({
        "id": "ag2", "host": "127.0.0.1", "port": addr.port(), "username": "agentuser",
        "auth": {"type": "agent", "fingerprint": "SHA256:nonexistentfingerprint00000000000000000000000"},
        "useSshConfig": false
    })).await;
    assert!(r2.get("error").is_some(), "无匹配指纹应报错");
    println!("OK Agent 指定不存在指纹时返回错误");

    ws.request("session.close", json!({"id": "ag1"})).await;
    ws.close().await;
    eng.shutdown_on_stdin_eof().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn encrypted_key_passphrase_prompt_retry() {
    let home = tempfile::tempdir().unwrap();
    let (key_path, pub_key) = write_key_pair(home.path(), "enc_key", Some("right-pass-123"));
    let (addr, _t) = start_ssh_server(AuthMode::PublicKeyOnly(vec![pub_key])).await;
    let eng = spawn_engine(home.path(), &[]).await;
    let mut ws = WsTest::connect(eng.port, &eng.token).await;

    // 先给错口令，再补对口令（验证重试机制）
    ws.pass_script.push_back("wrong-pass".into());
    ws.pass_script.push_back("right-pass-123".into());

    let r = ws
        .request(
            "session.open",
            json!({
                "id": "enc1", "host": "127.0.0.1", "port": addr.port(), "username": "keyuser",
                "auth": {"type": "key", "privateKeyPath": key_path.to_string_lossy()},
                "useSshConfig": false
            }),
        )
        .await;
    assert!(r.get("error").is_none(), "加密私钥口令回调失败: {r}");
    assert_eq!(
        ws.events
            .iter()
            .filter(|e| e["event"] == "auth.passphrase")
            .count(),
        2,
        "错口令后应再弹一次"
    );
    println!("OK 加密私钥弹窗要口令 + 错口令重试通过");

    ws.request("session.close", json!({"id": "enc1"})).await;
    ws.close().await;
    eng.shutdown_on_stdin_eof().await;
}
