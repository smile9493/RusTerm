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
