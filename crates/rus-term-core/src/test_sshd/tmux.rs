use std::collections::HashMap;

#[derive(Default, Clone)]
pub struct MockTmuxSession {
    pub windows: u32,
    pub attached: u32,
    pub mouse_on: bool,
}

#[derive(Default)]
pub struct MockTmuxState {
    pub installed: bool,
    pub sessions: HashMap<String, MockTmuxSession>,
    pub fail_mouse: bool,
}

impl MockTmuxState {
    pub fn parse_session_arg(rest: &str, flag: &str) -> Option<String> {
        let toks: Vec<&str> = rest.split_whitespace().collect();
        for (i, t) in toks.iter().enumerate() {
            if *t == flag && i + 1 < toks.len() {
                return Some(toks[i + 1].trim_matches('\'').trim_matches('"').to_string());
            }
        }
        None
    }

    pub fn exec_tmux(&mut self, cmd: &str) -> (String, i32) {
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
            if let Some(name) = Self::parse_session_arg(rest, "-t")
                && let Some(s) = self.sessions.get_mut(&name)
            {
                if rest.contains("mouse on") {
                    s.mouse_on = true;
                }
                return (String::new(), 0);
            }
            return ("no current target\n".into(), 1);
        }
        (String::new(), 0)
    }
}
