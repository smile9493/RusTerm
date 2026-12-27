//! 终端网格、选区、OSC 与高亮模型封装。
//! M0 为占位骨架，M1 接入 `alacritty_terminal` 与 GPUI `TerminalElement`。

/// 终端尺寸（列 × 行）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermSize {
    pub cols: u16,
    pub rows: u16,
}

impl TermSize {
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_size_holds_dimensions() {
        assert_eq!(TermSize::new(80, 24), TermSize { cols: 80, rows: 24 });
    }
}
