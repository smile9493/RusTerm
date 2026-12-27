use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::TermMode;

/// 鼠标按键编号（SGR 编码中的基础码）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

impl MouseButton {
    fn base_code(self) -> u16 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
            Self::WheelUp => 64,
            Self::WheelDown => 65,
        }
    }
}

/// 终端是否开启了鼠标上报模式。
pub fn mouse_reporting_enabled(mode: TermMode) -> bool {
    mode.intersects(TermMode::MOUSE_MODE)
}

/// 生成 SGR 1006 鼠标事件序列（1-based 行列坐标）。
pub fn sgr_mouse_seq(
    button: MouseButton,
    col: usize,
    row: usize,
    pressed: bool,
    mods: crate::input::Modifiers,
    motion: bool,
) -> Vec<u8> {
    let mut code = button.base_code();
    if motion {
        code += 32;
    }
    if mods.shift {
        code += 4;
    }
    if mods.alt {
        code += 8;
    }
    if mods.ctrl {
        code += 16;
    }
    let suffix = if pressed { 'M' } else { 'm' };
    format!("\x1b[<{code};{};{}{suffix}", col + 1, row + 1).into_bytes()
}
/// 处理滚轮滚动：优先本地回滚；alternate screen 下未开鼠标上报时转换方向键（ALTERNATE_SCROLL）。
pub fn handle_wheel<T: EventListener>(
    term: &mut Term<T>,
    button: MouseButton,
    shift: bool,
    alt_screen: bool,
) -> Option<Vec<u8>> {
    if shift || !mouse_reporting_enabled(*term.mode()) {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            let seq = match button {
                MouseButton::WheelUp => b"\x1b[A".as_slice(),
                MouseButton::WheelDown => b"\x1b[B".as_slice(),
                _ => return None,
            };
            return Some(seq.repeat(3).to_vec());
        }
        let delta = match button {
            MouseButton::WheelUp => 3,
            MouseButton::WheelDown => -3,
            _ => return None,
        };
        term.scroll_display(Scroll::Delta(delta));
        return None;
    }
    let _ = alt_screen;
    Some(sgr_mouse_seq(button, 0, 0, true, Default::default(), false))
}
