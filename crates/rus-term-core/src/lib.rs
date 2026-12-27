//! RusTerm SSH / SFTP / 隧道核心库：进程内类型化 API，不依赖 WebSocket / tungstenite。

pub mod auth;
pub mod commands;
pub mod context;
pub mod handler;
pub mod hostkeys;
pub mod proxy_cmd;
pub mod session;
pub mod sftp;
pub mod ssh;
pub mod stats;
pub mod tunnels;
pub mod types;

mod handle;

pub use handle::CoreHandle;
pub use types::{AuthReply, CoreCommand, CoreEvent};
