//! 锁屏 PIN 哈希与校验：兼容旧版 `saltHex$hashHex`（scrypt N=16384, r=8, p=1，盐按 hex 字符串字节参与 KDF）。

use scrypt::Params;

const SALT_LEN: usize = 16;

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn derive(pin: &str, salt_bytes: &[u8]) -> Vec<u8> {
    let params = Params::new(14, 8, 1).expect("valid scrypt params");
    let mut out = vec![0u8; 32];
    let _ = scrypt::scrypt(pin.as_bytes(), salt_bytes, &params, &mut out);
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn valid_pin_format(pin: &str) -> bool {
    let count = pin.chars().count();
    (4..=16).contains(&count)
        && pin.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '!' | '@' | '#' | '$' | '%' | '^' | '&' | '*' | '-')
        })
}

pub fn hash_pin(pin: &str) -> Result<String, String> {
    if !valid_pin_format(pin) {
        return Err("PIN 需为 4–16 位字母、数字或常用符号（_!@#$%^&*-）".into());
    }
    let mut salt = [0u8; SALT_LEN];
    let _ = getrandom::fill(&mut salt);
    let salt_hex = hex_encode(&salt);
    let hash = derive(pin, salt_hex.as_bytes());
    Ok(format!("{salt_hex}${}", hex_encode(&hash)))
}

pub fn verify_pin(stored: &str, pin: &str) -> bool {
    let Some((salt_hex, hash_hex)) = stored.split_once('$') else {
        return false;
    };
    let Some(expected) = hex_decode(hash_hex) else {
        return false;
    };
    // 旧版 Node `scryptSync(pin, salt, 32)` 直接以字符串形式传入 hex 盐；
    // 同时兼容直接传原始字节的实现，避免旧数据无法解锁。
    constant_time_eq(&derive(pin, salt_hex.as_bytes()), &expected)
        || hex_decode(salt_hex)
            .is_some_and(|raw_salt| constant_time_eq(&derive(pin, &raw_salt), &expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_format_and_roundtrip() {
        assert!(!valid_pin_format("123"));
        assert!(valid_pin_format("aB3@"));
        assert!(hash_pin("123").is_err());
        let stored = hash_pin("pass-123").unwrap();
        assert!(stored.contains('$'));
        assert!(verify_pin(&stored, "pass-123"));
        assert!(!verify_pin(&stored, "wrong-pin"));
    }

    #[test]
    fn legacy_node_scrypt_salt_string_vector() {
        // 来自 Node: crypto.scryptSync('1234', 'c71723f53ea32c4d7f437e255c5e7768', 32)
        let stored = "c71723f53ea32c4d7f437e255c5e7768$a10bc57d35111f662af63499f72cc111d9c5c5729b85c313b5f9b090f395bb0f";
        assert!(verify_pin(stored, "1234"));
        assert!(!verify_pin(stored, "1235"));
    }
}
