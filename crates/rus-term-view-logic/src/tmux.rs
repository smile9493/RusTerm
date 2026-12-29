//! tmux 探测、会话名分配、接回命令与决策（对齐旧版 `tmux.ts` 与 `renderer.ts`）。

use std::collections::HashSet;

use crate::model::{ConnectionProfile, DEFAULT_TMUX_SESSION, TmuxMode, sanitize_tmux_session_name};

pub const TMUX_LIST_COMMAND: &str =
    "tmux list-sessions -F '#{session_name} #{session_windows} #{session_attached}'";
pub const TMUX_PROBE_COMMAND: &str = "command -v tmux";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TmuxSessionEntry {
    pub name: String,
    pub windows: u32,
    pub attached: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutcome {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

pub fn parse_tmux_sessions(stdout: &str) -> Vec<TmuxSessionEntry> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() == 3
            && is_valid_session_name(parts[0])
            && let (Ok(windows), Ok(attached)) = (parts[1].parse(), parts[2].parse())
        {
            out.push(TmuxSessionEntry {
                name: parts[0].to_string(),
                windows,
                attached,
            });
            continue;
        }
        // 兼容无 -F 默认输出：name: 2 windows (attached)
        if let Some((name, rest)) = trimmed.split_once(':')
            && is_valid_session_name(name)
        {
            let rest = rest.trim();
            if let Some((num_str, tail)) = rest.split_once(' ')
                && num_str.chars().all(|c| c.is_ascii_digit())
                && tail.starts_with("window")
            {
                out.push(TmuxSessionEntry {
                    name: name.to_string(),
                    windows: num_str.parse().unwrap_or(1),
                    attached: if tail.contains("(attached)") { 1 } else { 0 },
                });
            }
        }
    }
    out
}

fn is_valid_session_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub fn allocate_tmux_session_name(profile: &ConnectionProfile, used_names: &[String]) -> String {
    let base = sanitize_tmux_session_name(profile.tmux_session.as_deref());
    let used: HashSet<&str> = used_names.iter().map(String::as_str).collect();
    if !used.contains(base.as_str()) {
        return base;
    }
    for n in 2..100 {
        let suffix = format!("-{n}");
        let prefix_len = 64usize.saturating_sub(suffix.len());
        let prefix: String = base.chars().take(prefix_len).collect();
        let candidate = format!("{prefix}{suffix}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
    }
    base
}

pub fn build_new_tmux_session_command(session_name: &str, with_mouse: bool) -> String {
    let safe = sanitize_tmux_session_name(Some(session_name));
    if with_mouse {
        format!("tmux new-session -s {safe} \\; set-option mouse on")
    } else {
        format!("tmux new-session -s {safe}")
    }
}

pub fn build_attach_command(session_name: &str) -> String {
    let safe = sanitize_tmux_session_name(Some(session_name));
    format!("tmux attach-session -t {safe}")
}

pub fn build_create_attach_command(session_name: &str) -> String {
    let safe = sanitize_tmux_session_name(Some(session_name));
    format!("tmux new-session -A -s {safe}")
}

pub fn build_enable_mouse_command(session_name: &str) -> String {
    let safe = sanitize_tmux_session_name(Some(session_name));
    format!("tmux set-option -t {safe} mouse on")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TmuxAction {
    /// 直接发送某条 tmux 命令进入会话
    Enter {
        command: String,
        target_name: String,
    },
    /// 目标会话不存在且远端有其他会话时，主窗格需让用户选择
    AskPick {
        target_name: String,
        sessions: Vec<TmuxSessionEntry>,
    },
    /// 停留在普通 shell（远端未安装 tmux 或用户取消）
    Fallback { notice: String },
}

pub fn decide_tmux_action(
    mode: TmuxMode,
    profile: &ConnectionProfile,
    target_name: &str,
    is_primary_pane: bool,
    installed: bool,
    sessions: &[TmuxSessionEntry],
) -> TmuxAction {
    let safe = sanitize_tmux_session_name(Some(target_name));
    let want_mouse = profile.tmux_mouse;
    if !installed {
        return TmuxAction::Fallback {
            notice: "远端未安装 tmux，已回退普通 shell".into(),
        };
    }
    let exists = sessions.iter().any(|s| s.name == safe);
    match mode {
        TmuxMode::Off => TmuxAction::Fallback {
            notice: String::new(),
        },
        TmuxMode::Create => TmuxAction::Enter {
            command: build_create_attach_command(&safe),
            target_name: safe,
        },
        TmuxMode::Auto => {
            if exists {
                TmuxAction::Enter {
                    command: build_attach_command(&safe),
                    target_name: safe,
                }
            } else if sessions.is_empty() {
                TmuxAction::Enter {
                    command: build_new_tmux_session_command(&safe, want_mouse),
                    target_name: safe,
                }
            } else if is_primary_pane {
                TmuxAction::AskPick {
                    target_name: safe,
                    sessions: sessions.to_vec(),
                }
            } else {
                TmuxAction::Enter {
                    command: build_new_tmux_session_command(&safe, want_mouse),
                    target_name: safe,
                }
            }
        }
    }
}

pub fn resolve_picked_tmux(
    target_name: &str,
    choice: Option<&str>,
    profile: &ConnectionProfile,
) -> Option<(String, String)> {
    let target = sanitize_tmux_session_name(Some(target_name));
    match choice {
        None => None,
        Some("") => Some((
            build_new_tmux_session_command(&target, profile.tmux_mouse),
            target,
        )),
        Some(picked) => {
            let safe = sanitize_tmux_session_name(Some(picked));
            Some((build_attach_command(&safe), safe))
        }
    }
}

pub fn default_tmux_target(profile: &ConnectionProfile) -> String {
    let name = sanitize_tmux_session_name(profile.tmux_session.as_deref());
    if name.is_empty() {
        DEFAULT_TMUX_SESSION.to_string()
    } else {
        name
    }
}
