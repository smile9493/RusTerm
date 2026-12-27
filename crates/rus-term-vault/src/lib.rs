//! 凭据保管库（native-vault.json + DPAPI）与旧 Electron safeStorage 只读迁移。
//! M0 为占位骨架，M3 实现完整逻辑。

/// 凭据保管库占位句柄。
#[derive(Debug, Default)]
pub struct Vault;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_placeholder_constructs() {
        let _ = Vault;
    }
}
