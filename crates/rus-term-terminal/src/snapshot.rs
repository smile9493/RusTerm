use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{TermMode, color};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

use crate::size::TermSize;

/// 将 RGB 打包为 `0xRRGGBB`。
pub fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// 终端默认调色板（来自 `resources/theme.json` 或固定终端配色）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalPalette {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

impl Default for TerminalPalette {
    fn default() -> Self {
        Self {
            foreground: 0xd8dee9,
            background: 0x1e1e24,
            cursor: 0x4cc2ff,
            ansi: [
                0x2e3440, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
                0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xeceff4,
            ],
        }
    }
}

/// 单个终端列的快照；宽字符后续列 `wide_spacer = true`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellSnapshot {
    pub col: usize,
    pub ch: char,
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    pub wide_spacer: bool,
    pub width_cols: u8,
    pub selected: bool,
}

/// 单帧可见网格快照（纯值类型，供 GPUI 绘制）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermSnapshot {
    pub size: TermSize,
    pub cells: Vec<CellSnapshot>,
    pub cursor: Option<(usize, usize)>,
    pub cursor_visible: bool,
    pub default_bg: u32,
    pub default_fg: u32,
    pub display_offset: usize,
    pub history_size: usize,
    pub alt_screen: bool,
}

impl TermSnapshot {
    pub fn cell(&self, row: usize, col: usize) -> Option<&CellSnapshot> {
        if row >= usize::from(self.size.rows) || col >= usize::from(self.size.cols) {
            return None;
        }
        self.cells.get(row * usize::from(self.size.cols) + col)
    }
}

pub(crate) fn build_snapshot<T: EventListener>(
    term: &Term<T>,
    palette: &TerminalPalette,
) -> TermSnapshot {
    let cols = term.columns();
    let rows = term.screen_lines();
    let content = term.renderable_content();
    let mut cells = vec![
        CellSnapshot {
            col: 0,
            ch: ' ',
            fg: palette.foreground,
            bg: palette.background,
            bold: false,
            italic: false,
            underline: false,
            strikeout: false,
            wide_spacer: false,
            width_cols: 1,
            selected: false,
        };
        cols * rows
    ];
    let offset = content.display_offset as i32;
    for indexed in content.display_iter {
        let col = indexed.point.column.0;
        let row = indexed.point.line.0 + offset;
        if row < 0 || col >= cols {
            continue;
        }
        let row = row as usize;
        if row >= rows {
            continue;
        }
        let flags = indexed.cell.flags;
        let selected = content
            .selection
            .as_ref()
            .is_some_and(|range| range.contains(indexed.point));
        let mut bg = resolve_color(indexed.cell.bg, false, palette, content.colors);
        if selected {
            bg = mix_highlight(bg);
        }
        let fg = resolve_color(
            indexed.cell.fg,
            flags.contains(Flags::BOLD),
            palette,
            content.colors,
        );
        let spacer = flags.contains(Flags::WIDE_CHAR_SPACER);
        let wide = flags.contains(Flags::WIDE_CHAR);
        cells[row * cols + col] = CellSnapshot {
            col,
            ch: if spacer { '\0' } else { indexed.cell.c },
            fg,
            bg,
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.intersects(Flags::ALL_UNDERLINES),
            strikeout: flags.contains(Flags::STRIKEOUT),
            wide_spacer: spacer,
            width_cols: if spacer {
                0
            } else if wide {
                2
            } else {
                1
            },
            selected,
        };
    }

    let show_cursor =
        content.mode.contains(TermMode::SHOW_CURSOR) && content.cursor.point.line.0 + offset >= 0;
    let cursor_row = content.cursor.point.line.0 + offset;
    let cursor = if cursor_row >= 0 && (cursor_row as usize) < rows {
        Some((cursor_row as usize, content.cursor.point.column.0))
    } else {
        None
    };

    TermSnapshot {
        size: TermSize::new(cols as u16, rows as u16),
        cells,
        cursor,
        cursor_visible: cursor.is_some() && show_cursor,
        default_bg: palette.background,
        default_fg: palette.foreground,
        display_offset: content.display_offset,
        history_size: term.grid().history_size(),
        alt_screen: content.mode.contains(TermMode::ALT_SCREEN),
    }
}

fn mix_highlight(bg: u32) -> u32 {
    let r = (((bg >> 16) & 0xff) * 2 + 0x2a) / 3;
    let g = (((bg >> 8) & 0xff) * 2 + 0x44) / 3;
    let b = ((bg & 0xff) * 2 + 0x6e) / 3;
    pack_rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8)
}

fn resolve_color(
    color: Color,
    bold: bool,
    palette: &TerminalPalette,
    overrides: &color::Colors,
) -> u32 {
    let _ = bold;
    match color {
        Color::Spec(Rgb { r, g, b }) => pack_rgb(r, g, b),
        Color::Indexed(idx) => {
            if let Some(Rgb { r, g, b }) = overrides[usize::from(idx)] {
                return pack_rgb(r, g, b);
            }
            match idx {
                0..=15 => palette.ansi[usize::from(idx)],
                16..=231 => {
                    let n = idx - 16;
                    let comp = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                    pack_rgb(comp(n / 36), comp((n / 6) % 6), comp(n % 6))
                }
                _ => {
                    let v = 8u8.saturating_add((idx.saturating_sub(232)).saturating_mul(10));
                    pack_rgb(v, v, v)
                }
            }
        }
        Color::Named(named) => {
            let idx = named as usize;
            if let Some(Rgb { r, g, b }) = overrides[idx] {
                return pack_rgb(r, g, b);
            }
            match named {
                NamedColor::Foreground | NamedColor::BrightForeground => palette.foreground,
                NamedColor::Background => palette.background,
                NamedColor::Cursor => palette.cursor,
                _ if idx < 16 => palette.ansi[idx],
                _ => palette.foreground,
            }
        }
    }
}
