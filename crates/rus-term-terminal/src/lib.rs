//! RusTerm 终端网格、输入编码、鼠标上报与快照模型（基于 `alacritty_terminal`）。

pub mod input;
pub mod mouse;
pub mod session;
pub mod size;
pub mod snapshot;

pub use input::{Modifiers, TermKey, encode_key, encode_paste};
pub use mouse::{MouseButton, mouse_reporting_enabled, sgr_mouse_seq};
pub use session::{FeedOutcome, TermHandle, TermOptions};
pub use size::TermSize;
pub use snapshot::{CellSnapshot, TermSnapshot, TerminalPalette};
