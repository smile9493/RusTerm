//! RusTerm SSH / SFTP / 隧道核心库。
//!
//! M0 仅验证 `russh`（ring 后端）在 MSVC 下无需 CMake/NASM 即可编译；
//! M1 从 `engine/src` 抽取去 WS 化的连接与通道管理实现。

pub use russh;

/// 核心引擎句柄占位。M1 将承载后台 Tokio Runtime 与事件 channel。
#[derive(Debug, Default)]
pub struct CoreHandle;

impl CoreHandle {
    /// 创建核心句柄占位实例。
    pub fn new() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_handle_placeholder_constructs() {
        let _handle = CoreHandle::new();
        let _config = russh::client::Config::default();
    }
}
