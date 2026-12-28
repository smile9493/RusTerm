//! 公钥部署脚本构建：去重追加到远端 `~/.ssh/authorized_keys`（`umask 077` + 权限收紧）。

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::VaultError;

pub const DEPLOY_OK_MARKER: &str = "RUS_TERM_DEPLOY_OK";

/// 生成安全的部署 shell 命令（公钥内容以 base64 传递，杜绝 shell 注入）。
pub fn build_deploy_command(public_key_line: &str) -> Result<String, VaultError> {
    let clean = public_key_line.trim();
    if crate::fingerprint_from_public_line(clean).is_none() {
        return Err(VaultError::Format("公钥格式校验失败".into()));
    }
    let b64 = STANDARD.encode(clean.as_bytes());
    Ok(format!(
        "umask 077; mkdir -p \"$HOME/.ssh\"; PUB=$(printf '%s' '{b64}' | base64 -d); \
         touch \"$HOME/.ssh/authorized_keys\"; chmod 600 \"$HOME/.ssh/authorized_keys\"; \
         (grep -qxF \"$PUB\" \"$HOME/.ssh/authorized_keys\" 2>/dev/null || printf '%s\\n' \"$PUB\" >> \"$HOME/.ssh/authorized_keys\"); \
         echo {DEPLOY_OK_MARKER}"
    ))
}
