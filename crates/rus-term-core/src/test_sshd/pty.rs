use std::time::Duration;

use russh::ChannelId;
use russh::server::Session;

use super::session::TestSession;
use super::shell::{PROMPT, run_shell_command};
use super::tmux::{MockTmuxSession, MockTmuxState};

pub async fn data_in_tmux(
    sess: &TestSession,
    channel: ChannelId,
    data: &[u8],
    session: &mut Session,
) -> Result<(), russh::Error> {
    let sess_name = sess
        .active_tmux
        .lock()
        .await
        .get(&channel)
        .cloned()
        .unwrap_or_default();
    let raw = String::from_utf8_lossy(data).to_string();
    if raw.contains("\x1b[<") || raw.contains("\x1b[M") {
        let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
        let _ = session.data(
            channel,
            bytes::Bytes::from(format!("\r\nTMUX_MOUSE_INPUT:{hex}\r\n")),
        );
        return Ok(());
    }
    let mut buf = sess.shell_bufs.lock().await;
    let entry = buf.entry(channel).or_default();
    for &b in data {
        if b == b'\r' || b == b'\n' {
            let line = String::from_utf8_lossy(entry).trim().to_string();
            entry.clear();
            if line == "exit" {
                sess.active_tmux.lock().await.remove(&channel);
                let mut st = sess.tmux.lock().await;
                if let Some(s) = st.sessions.get_mut(&sess_name) {
                    s.attached = s.attached.saturating_sub(1);
                }
                let out = format!("\r\n[detached from {sess_name}]\r\n{PROMPT}");
                let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
            } else {
                let out = format!("\r\nTMUX_IN_SESSION:{sess_name}:{line}\r\n[tmux:{sess_name}]$ ");
                let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
            }
        } else if b == 3 {
            entry.clear();
            let _ = session.data(
                channel,
                bytes::Bytes::from(format!("^C\r\n[tmux:{sess_name}]$ ").into_bytes()),
            );
        } else if b >= 32 {
            entry.push(b);
            let _ = session.data(channel, bytes::Bytes::from(vec![b]));
        }
    }
    Ok(())
}

fn try_enter_tmux(sess: &TestSession, channel: ChannelId, trimmed: &str) -> Option<String> {
    if !trimmed.starts_with("tmux attach-session") && !trimmed.starts_with("tmux new-session") {
        return None;
    }
    let mut st = sess.tmux.blocking_lock();
    if !st.installed {
        return None;
    }
    let is_attach = trimmed.starts_with("tmux attach-session");
    let rest = trimmed
        .trim_start_matches("tmux attach-session")
        .trim_start_matches("tmux new-session")
        .trim();
    let name = MockTmuxState::parse_session_arg(rest, "-t")
        .or_else(|| MockTmuxState::parse_session_arg(rest, "-s"))
        .unwrap_or_else(|| "rusterm".into());
    let had = st.sessions.contains_key(&name);
    let fail_mouse = st.fail_mouse;
    let entry = st.sessions.entry(name.clone()).or_insert(MockTmuxSession {
        windows: 1,
        attached: 0,
        mouse_on: false,
    });
    entry.attached += 1;
    if trimmed.contains("set-option") && trimmed.contains("mouse on") && !fail_mouse {
        entry.mouse_on = true;
    }
    sess.active_tmux
        .blocking_lock()
        .insert(channel, name.clone());
    drop(st);
    let tag = if is_attach {
        "ATTACHED"
    } else if had {
        "ATTACHED_EXISTING"
    } else {
        "CREATED"
    };
    Some(format!(
        "\r\n\x1b[?1049h\r\nTMUX_MOCK_{tag}:{name}\r\n[tmux:{name}]$ "
    ))
}

pub async fn run_line(
    sess: &TestSession,
    channel: ChannelId,
    line: String,
    session: &mut Session,
) -> Result<(), russh::Error> {
    let trimmed = line.trim().to_string();
    if let Some(out) = try_enter_tmux(sess, channel, &trimmed) {
        let _ = session.data(channel, bytes::Bytes::from(out.into_bytes()));
        return Ok(());
    }

    if trimmed.starts_with("sleep ") {
        let secs: f64 = trimmed
            .trim_start_matches("sleep ")
            .trim()
            .parse()
            .unwrap_or(1.0);
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        sess.sleepers.lock().await.insert(channel, tx);
        let sleepers = sess.sleepers.clone();
        let handle = session.handle();
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs_f64(secs.min(10.0))) => {
                    let _ = handle.data(channel, bytes::Bytes::from_static(b"\r\nslept done\r\ntest@localhost:/$ ")).await;
                }
                _ = rx.changed() => {}
            }
            sleepers.lock().await.remove(&channel);
        });
        return Ok(());
    }

    if trimmed == "altscreen" {
        sess.shell_bufs
            .lock()
            .await
            .insert(channel, b"\0ALT".to_vec());
        let payload = "\r\n\x1b[?1049h\x1b[H\x1b[2J\x1b[2;5H全屏程序 ALTSCREEN 第 1 行\x1b[4;5H中文宽字符第二行（按 q 退出）";
        let _ = session.data(channel, bytes::Bytes::from(payload.as_bytes().to_vec()));
        return Ok(());
    }

    let size = sess
        .pty_sizes
        .lock()
        .await
        .get(&channel)
        .copied()
        .unwrap_or((80, 24));
    let cwd = sess
        .cwds
        .lock()
        .await
        .get(&channel)
        .cloned()
        .unwrap_or_else(|| "/".into());
    let root = sess.root.clone();
    let sess_handle = session.handle();
    let cwds = sess.cwds.clone();
    let tmux = sess.tmux.clone();
    tokio::spawn(async move {
        let cwd_inner = cwd.clone();
        let (out, code, next_cwd, exit) = tokio::task::spawn_blocking(move || {
            run_shell_command(&line, &root, &cwd_inner, size, Some(&tmux))
        })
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
                format!(
                    "\x1b]7;file://localhost{}\x07",
                    next_cwd.as_deref().unwrap_or("/")
                )
            } else {
                String::new()
            };
            let next_path = next_cwd.as_deref().unwrap_or(&cwd).to_string();
            let prompt = format!("{osc7}{out}\rtest@localhost:{next_path}$ ");
            let _ = sess_handle
                .data(channel, bytes::Bytes::from(prompt.into_bytes()))
                .await;
        }
    });
    Ok(())
}
