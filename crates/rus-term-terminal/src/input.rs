use alacritty_terminal::term::TermMode;

/// 键盘修饰键状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// 终端逻辑按键。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermKey {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

/// 把按键编码为发往 PTY 的字节序列；纯修饰键返回 `None`。
pub fn encode_key(key: TermKey, mods: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let mut seq = match key {
        TermKey::Char(c) => encode_char(c, mods.ctrl),
        TermKey::Enter => vec![if mods.alt { 0x1b } else { b'\r' }],
        TermKey::Backspace => {
            let code = if mods.ctrl { 0x08 } else { 0x7f };
            prefixed(vec![code], mods.alt)
        }
        TermKey::Tab => {
            if mods.shift {
                b"\x1b[Z".to_vec()
            } else {
                prefixed(vec![b'\t'], mods.alt)
            }
        }
        TermKey::Escape => prefixed(vec![0x1b], mods.alt),
        TermKey::Up => arrow_seq(b'A', mods, mode),
        TermKey::Down => arrow_seq(b'B', mods, mode),
        TermKey::Right => arrow_seq(b'C', mods, mode),
        TermKey::Left => arrow_seq(b'D', mods, mode),
        TermKey::Home => nav_seq('H', 1, mods),
        TermKey::End => nav_seq('F', 4, mods),
        TermKey::PageUp => nav_seq('~', 5, mods),
        TermKey::PageDown => nav_seq('~', 6, mods),
        TermKey::Insert => nav_seq('~', 2, mods),
        TermKey::Delete => nav_seq('~', 3, mods),
        TermKey::F(n) => fkey_seq(n, mods)?,
    };
    if key == TermKey::Enter {
        seq = prefixed(seq, mods.alt);
    }
    Some(seq)
}

fn prefixed(mut seq: Vec<u8>, alt: bool) -> Vec<u8> {
    if alt {
        let mut out = vec![0x1b];
        out.append(&mut seq);
        out
    } else {
        seq
    }
}

fn encode_char(c: char, ctrl: bool) -> Vec<u8> {
    if ctrl {
        let ctrl_byte = match c {
            'a'..='z' => Some((c as u8) - b'a' + 1),
            'A'..='Z' => Some((c as u8) - b'A' + 1),
            '@' | ' ' => Some(0),
            '[' => Some(0x1b),
            '\\' => Some(0x1c),
            ']' => Some(0x1d),
            '^' | '6' => Some(0x1e),
            '_' | '-' => Some(0x1f),
            '?' | '/' => Some(0x7f),
            _ => None,
        };
        if let Some(byte) = ctrl_byte {
            return vec![byte];
        }
    }
    let mut buf = [0u8; 4];
    c.encode_utf8(&mut buf).as_bytes().to_vec()
}

fn param_mods(mods: Modifiers) -> u8 {
    1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl)
}

fn arrow_seq(code: u8, mods: Modifiers, mode: TermMode) -> Vec<u8> {
    if mods.ctrl || mods.alt || mods.shift {
        format!("\x1b[1;{}{}", param_mods(mods), code as char).into_bytes()
    } else if mode.contains(TermMode::APP_CURSOR) {
        format!("\x1bO{}", code as char).into_bytes()
    } else {
        format!("\x1b[{}", code as char).into_bytes()
    }
}

fn nav_seq(end: char, tilde_num: u8, mods: Modifiers) -> Vec<u8> {
    let has_mod = mods.ctrl || mods.alt || mods.shift;
    if end == '~' {
        if has_mod {
            format!("\x1b[{tilde_num};{}~", param_mods(mods)).into_bytes()
        } else {
            format!("\x1b[{tilde_num}~").into_bytes()
        }
    } else if has_mod {
        format!("\x1b[1;{}{end}", param_mods(mods)).into_bytes()
    } else {
        format!("\x1b[{end}").into_bytes()
    }
}

fn fkey_seq(n: u8, mods: Modifiers) -> Option<Vec<u8>> {
    let has_mod = mods.ctrl || mods.alt || mods.shift;
    let (ss3, tilde_num) = match n {
        1 => ('P', 11),
        2 => ('Q', 12),
        3 => ('R', 13),
        4 => ('S', 14),
        5 => ('A', 15),
        6 => ('B', 17),
        7 => ('C', 18),
        8 => ('D', 19),
        9 => ('~', 20),
        10 => ('~', 21),
        11 => ('~', 23),
        12 => ('~', 24),
        _ => return None,
    };
    if n <= 4 && !has_mod {
        return Some(format!("\x1bO{ss3}").into_bytes());
    }
    if tilde_num == 11 || tilde_num == 12 || tilde_num == 13 || tilde_num == 14 {
        if has_mod {
            let code = match n {
                1 => 'P',
                2 => 'Q',
                3 => 'R',
                _ => 'S',
            };
            return Some(format!("\x1b[1;{}{code}", param_mods(mods)).into_bytes());
        }
        return Some(format!("\x1b[{tilde_num}~").into_bytes());
    }
    if has_mod {
        Some(format!("\x1b[{tilde_num};{}~", param_mods(mods)).into_bytes())
    } else {
        Some(format!("\x1b[{tilde_num}~").into_bytes())
    }
}

/// 把剪贴板文本编码为终端粘贴序列（支持 bracketed paste）。
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    let cleaned: String = text
        .chars()
        .filter(|c| *c != '\r' && *c != '\x00')
        .collect();
    let normalized = cleaned.replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{normalized}\x1b[201~").into_bytes()
    } else {
        normalized.into_bytes()
    }
}
