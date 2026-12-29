//! 不依赖 GPUI 的纯视图逻辑：主题 token 解析、连接模型、分屏树、工作区与 tmux 决策。
//! 该 crate 保证可以脱离窗口独立运行单测。

pub mod history;
pub mod input_tracker;
pub mod model;
pub mod pin;
pub mod snippet_packs;
pub mod snippets;
pub mod split_layout;
pub mod storage;
pub mod tabs_model;
pub mod tmux;
pub mod workspace;

use serde::Deserialize;

/// `resources/theme.json` 中单个主题的颜色令牌集合（值为 `#RRGGBB` 或 `#RRGGBBAA`）。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Palette {
    pub accent: String,
    pub on_accent: String,
    pub ink: String,
    pub ink2: String,
    pub ink3: String,
    pub window_bg: String,
    pub layer: String,
    pub layer_strong: String,
    pub hover: String,
    pub stroke: String,
    pub stroke_strong: String,
    pub control: String,
    pub control_hover: String,
    pub dialog: String,
    pub danger: String,
    pub success: String,
}

/// `resources/theme.json` 根结构。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ThemeFile {
    pub light: Palette,
    pub dark: Palette,
}

impl ThemeFile {
    /// 从 JSON 字符串解析主题配置。
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}

/// 将 `#RRGGBB` 或 `#RRGGBBAA` 字符串解析为 `[r, g, b, a]`（0.0–1.0）。
pub fn parse_hex_color(hex: &str) -> Option<[f32; 4]> {
    let s = hex.strip_prefix('#')?;
    if s.len() != 6 && s.len() != 8 {
        return None;
    }
    if !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |start: usize| {
        u8::from_str_radix(&s[start..start + 2], 16)
            .ok()
            .map(|v| v as f32 / 255.0)
    };
    let r = channel(0)?;
    let g = channel(2)?;
    let b = channel(4)?;
    let a = if s.len() == 8 { channel(6)? } else { 1.0 };
    Some([r, g, b, a])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_theme_json_parses_and_has_valid_colors() {
        let theme = ThemeFile::from_json(include_str!("../../../resources/theme.json"))
            .expect("resources/theme.json 必须是合法主题 JSON");
        assert_ne!(theme.light.window_bg, theme.dark.window_bg);
        for palette in [&theme.light, &theme.dark] {
            for hex in [
                &palette.accent,
                &palette.ink,
                &palette.window_bg,
                &palette.layer,
                &palette.stroke,
            ] {
                assert!(parse_hex_color(hex).is_some(), "非法颜色值: {hex}");
            }
        }
    }
}
