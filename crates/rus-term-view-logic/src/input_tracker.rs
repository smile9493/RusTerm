//! 用户输入行跟踪与生产护栏（纯逻辑，供键盘、IME、粘贴、片段与历史插入共用）。

use regex::RegexBuilder;

/// 一段可发送给 PTY 的连续输入。所有片段的 `text` 按序拼接等于原始发送文本，不丢字也不重发。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSegment {
    /// 原样写入 PTY 的字节流文本（含该段末尾回车符，若有）。
    pub text: String,
    /// 若本段包含回车提交的命令行，则为去空白后的命令；纯未回车文本为 `None`。
    pub command: Option<String>,
    /// 该行是否含 Tab 补全、方向键或其它转义控制序列（命令内容不完全确定）。
    pub uncertain: bool,
}

/// 跟踪当前远端命令行缓冲，并把输入流切分为「普通文本」与「回车提交行」片段。
#[derive(Debug, Default)]
pub struct LineInputTracker {
    buf: String,
    uncertain: bool,
}

impl LineInputTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.uncertain = false;
    }

    /// 清空当前行缓冲但返回被清掉的行内容（用于锁屏/回滚恢复）。
    pub fn reset_line(&mut self) {
        self.buf.clear();
        self.uncertain = false;
    }

    /// 把一段输入切分为连续片段：每个回车提交的行独占一个片段，剩余未回车尾部作为普通片段。
    pub fn feed(&mut self, data: &str) -> Vec<InputSegment> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut chars = data.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                text.push(ch);
                // 吞并 CSI 序列参数（`ESC [ ... final`），避免把方向键拆进普通字符缓冲。
                let mut is_bracketed_marker = false;
                if chars.peek() == Some(&'[') {
                    let mut seq = String::from("[");
                    chars.next();
                    for c in chars.by_ref() {
                        seq.push(c);
                        text.push(c);
                        if c.is_ascii_alphabetic() || c == '~' {
                            break;
                        }
                    }
                    is_bracketed_marker = matches!(seq.as_str(), "[200~" | "[201~");
                }
                if !is_bracketed_marker {
                    self.uncertain = true;
                }
                continue;
            }
            text.push(ch);
            match ch {
                '\r' | '\n' => {
                    let line = self.buf.trim().to_string();
                    let unc = self.uncertain;
                    self.buf.clear();
                    self.uncertain = false;
                    out.push(InputSegment {
                        text: std::mem::take(&mut text),
                        command: (!line.is_empty()).then_some(line),
                        uncertain: unc,
                    });
                }
                '\x03' | '\x15' => {
                    self.buf.clear();
                    self.uncertain = false;
                }
                '\x7f' | '\x08' => {
                    self.buf.pop();
                }
                '\t' => {
                    self.uncertain = true;
                    self.buf.push(ch);
                }
                c if (c as u32) >= 0x20 => {
                    if self.buf.chars().count() >= 500 {
                        self.buf.remove(0);
                    }
                    self.buf.push(c);
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            out.push(InputSegment {
                text,
                command: None,
                uncertain: self.uncertain,
            });
        }
        out
    }
}

/// 在护栏正则列表中查找命中的模式（大小写不敏感，忽略非法正则）。
pub fn match_guard_pattern(command: &str, patterns: &[String]) -> Option<String> {
    for p in patterns {
        if p.trim().is_empty() {
            continue;
        }
        if let Ok(re) = RegexBuilder::new(p).case_insensitive(true).build()
            && re.is_match(command)
        {
            return Some(p.clone());
        }
    }
    None
}

/// 判断单个提交命令是否触发生产护栏：命中危险正则，或行内容因补全/历史键而不确定。
pub fn command_triggers_guard(command: &str, uncertain: bool, patterns: &[String]) -> bool {
    uncertain || match_guard_pattern(command, patterns).is_some()
}

/// 保存前校验所有护栏正则合法；返回第一个非法表达式的说明。
pub fn validate_guard_patterns(patterns: &[String]) -> Result<(), String> {
    for p in patterns {
        if p.trim().is_empty() {
            return Err("护栏正则不能为空行".into());
        }
        if let Err(e) = RegexBuilder::new(p).case_insensitive(true).build() {
            return Err(format!("非法护栏正则「{p}」：{e}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::default_guard_patterns;

    #[test]
    fn tracker_preserves_order_and_marks_tab_and_arrow_uncertain() {
        let mut t = LineInputTracker::new();
        let segs = t.feed("ls -la\rpwd");
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].command.as_deref(), Some("ls -la"));
        assert_eq!(segs[0].text, "ls -la\r");
        assert_eq!(segs[1].text, "pwd");
        assert_eq!(segs[1].command, None);
        t.feed("\x15");

        let segs = t.feed("git che\t");
        assert!(segs[0].uncertain);
        assert!(!command_triggers_guard(
            "git che",
            false,
            &default_guard_patterns()
        ));
        assert!(command_triggers_guard(
            "git che",
            true,
            &default_guard_patterns()
        ));

        let segs = t.feed("\r");
        assert_eq!(segs[0].command.as_deref(), Some("git che"));
        assert!(segs[0].uncertain);
    }

    #[test]
    fn backspace_and_ctrl_u_edit_buffer() {
        let mut t = LineInputTracker::new();
        t.feed("rm -rf\x7f\x7f\x7f\x7f");
        let segs = t.feed("\r");
        assert_eq!(segs[0].command.as_deref(), Some("rm"));
        t.feed("echo abc\x15rm -rf /");
        let segs = t.feed("\r");
        assert_eq!(segs[0].command.as_deref(), Some("rm -rf /"));
    }

    #[test]
    fn multiline_paste_splits_each_line_and_guard_checks_all() {
        let mut t = LineInputTracker::new();
        let segs = t.feed("echo ok\nsudo rm -rf /tmp/x\nls\n");
        assert_eq!(segs.len(), 3);
        let patterns = default_guard_patterns();
        let hits: Vec<_> = segs
            .iter()
            .filter_map(|s| {
                let cmd = s.command.as_deref()?;
                command_triggers_guard(cmd, s.uncertain, &patterns).then_some(cmd)
            })
            .collect();
        assert_eq!(hits, vec!["sudo rm -rf /tmp/x"]);
    }

    #[test]
    fn guard_regex_validation_rejects_invalid() {
        assert!(validate_guard_patterns(&["[unclosed".into()]).is_err());
        assert!(validate_guard_patterns(&default_guard_patterns()).is_ok());
    }
}
