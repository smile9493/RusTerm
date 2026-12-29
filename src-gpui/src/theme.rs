use gpui_kit::{Hsla, Rgba};
use rus_term_view_logic::{Palette, ThemeFile, parse_hex_color};

const THEME_JSON: &str = include_str!("../../resources/theme.json");

/// 将 `#RRGGBB` 或 `#RRGGBBAA` token 转为 GPUI 颜色。
pub fn color(hex: &str) -> Hsla {
    let [r, g, b, a] = parse_hex_color(hex).unwrap_or([0.0, 0.0, 0.0, 1.0]);
    Rgba { r, g, b, a }.into()
}

/// 将 `#RRGGBB` 转为终端快照使用的 `0xRRGGBB`。
pub fn rgb_u32(hex: &str) -> u32 {
    let s = hex.trim_start_matches('#');
    u32::from_str_radix(&s[..s.len().min(6)], 16).unwrap_or(0)
}

/// 已解析的浅/深主题调色板与字体配置。
#[derive(Clone)]
pub struct AppTheme {
    pub light: Palette,
    pub dark: Palette,
    pub sans_font: String,
    pub mono_font: String,
}

impl AppTheme {
    pub fn load() -> Self {
        let raw: serde_json::Value = serde_json::from_str(THEME_JSON).expect("theme.json 必须合法");
        let parsed = ThemeFile::from_json(THEME_JSON).expect("theme.json 颜色令牌缺失");
        let font_list = |key: &str| -> String {
            raw["fonts"][key]
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_str())
                .unwrap_or("Segoe UI")
                .to_string()
        };
        Self {
            light: parsed.light,
            dark: parsed.dark,
            sans_font: font_list("sans"),
            mono_font: font_list("mono"),
        }
    }

    pub fn palette(&self, dark: bool) -> &Palette {
        if dark { &self.dark } else { &self.light }
    }
}

/// 按 `themeName` + 明暗模式返回终端 16 色与前景/背景/光标色（与 `app/src/theme.ts` 对齐）。
pub fn terminal_palette(name: &str, dark: bool) -> rus_term_terminal::TerminalPalette {
    use rus_term_terminal::TerminalPalette;
    if !dark {
        return TerminalPalette {
            background: rgb_u32("#f3f3f3"),
            foreground: rgb_u32("#1b1c22"),
            cursor: rgb_u32("#0067c0"),
            ansi: [
                rgb_u32("#1b1c22"),
                rgb_u32("#c42b1c"),
                rgb_u32("#1f9d55"),
                rgb_u32("#c27a00"),
                rgb_u32("#0067c0"),
                rgb_u32("#6a52ec"),
                rgb_u32("#0a8bbd"),
                rgb_u32("#5b5f6d"),
                rgb_u32("#8e92a0"),
                rgb_u32("#d4655a"),
                rgb_u32("#3d9140"),
                rgb_u32("#a36b00"),
                rgb_u32("#1975c5"),
                rgb_u32("#7b68ee"),
                rgb_u32("#0a8bbd"),
                rgb_u32("#1b1c22"),
            ],
        };
    }
    match name {
        "onedark" => TerminalPalette {
            background: rgb_u32("#282c34"),
            foreground: rgb_u32("#abb2bf"),
            cursor: rgb_u32("#528bff"),
            ansi: [
                rgb_u32("#282c34"),
                rgb_u32("#e06c75"),
                rgb_u32("#98c379"),
                rgb_u32("#e5c07b"),
                rgb_u32("#61afef"),
                rgb_u32("#c678dd"),
                rgb_u32("#56b6c2"),
                rgb_u32("#abb2bf"),
                rgb_u32("#5c6370"),
                rgb_u32("#e06c75"),
                rgb_u32("#98c379"),
                rgb_u32("#e5c07b"),
                rgb_u32("#61afef"),
                rgb_u32("#c678dd"),
                rgb_u32("#56b6c2"),
                rgb_u32("#ffffff"),
            ],
        },
        "solarized" => TerminalPalette {
            background: rgb_u32("#002b36"),
            foreground: rgb_u32("#839496"),
            cursor: rgb_u32("#268bd2"),
            ansi: [
                rgb_u32("#073642"),
                rgb_u32("#dc322f"),
                rgb_u32("#859900"),
                rgb_u32("#b58900"),
                rgb_u32("#268bd2"),
                rgb_u32("#d33682"),
                rgb_u32("#2aa198"),
                rgb_u32("#eee8d5"),
                rgb_u32("#586e75"),
                rgb_u32("#cb4b16"),
                rgb_u32("#586e75"),
                rgb_u32("#657b83"),
                rgb_u32("#839496"),
                rgb_u32("#6c71c4"),
                rgb_u32("#93a1a1"),
                rgb_u32("#fdf6e3"),
            ],
        },
        _ => TerminalPalette {
            background: rgb_u32("#202020"),
            foreground: rgb_u32("#f1f2f6"),
            cursor: rgb_u32("#4cc2ff"),
            ansi: [
                rgb_u32("#2b2b2b"),
                rgb_u32("#ff6a5c"),
                rgb_u32("#4fd18b"),
                rgb_u32("#f4b446"),
                rgb_u32("#4cc2ff"),
                rgb_u32("#9b8cff"),
                rgb_u32("#46cff4"),
                rgb_u32("#a9adbb"),
                rgb_u32("#6f7384"),
                rgb_u32("#ff8b80"),
                rgb_u32("#93dd8f"),
                rgb_u32("#f4b446"),
                rgb_u32("#6ccdff"),
                rgb_u32("#b3a6ff"),
                rgb_u32("#46cff4"),
                rgb_u32("#f1f2f6"),
            ],
        },
    }
}
