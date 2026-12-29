//! Windows DPAPI（当前用户作用域 + 应用专属 entropy）与 `RT01` 字符串封装。

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use zeroize::Zeroizing;

use crate::VaultError;

const RT01_PREFIX: &str = "RT01:";
const ENTROPY: &[u8] = b"RusTerm.NativeVault.v1";

fn dpapi_call(input: &[u8], encrypt: bool) -> Result<Vec<u8>, VaultError> {
    dpapi_call_with_entropy(input, encrypt, Some(ENTROPY))
}

fn dpapi_call_with_entropy(
    input: &[u8],
    encrypt: bool,
    entropy_bytes: Option<&[u8]>,
) -> Result<Vec<u8>, VaultError> {
    dpapi_call_inner(input, encrypt, entropy_bytes)
}

#[cfg(windows)]
fn dpapi_call_inner(
    input: &[u8],
    encrypt: bool,
    entropy_bytes: Option<&[u8]>,
) -> Result<Vec<u8>, VaultError> {
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    if input.len() > u32::MAX as usize {
        return Err(VaultError::Crypto("数据过大".into()));
    }
    let entropy = entropy_bytes.map(|bytes| CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    });
    let entropy_ptr = entropy
        .as_ref()
        .map(|e| e as *const CRYPT_INTEGER_BLOB)
        .unwrap_or(std::ptr::null());
    let src = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: src/entropy 指向调用期间有效的缓冲区，out 为合法输出结构体。
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &src,
                std::ptr::null(),
                entropy_ptr,
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &src,
                std::ptr::null_mut(),
                entropy_ptr,
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        // SAFETY: 紧接失败调用读取线程错误码。
        let code = unsafe { GetLastError() };
        return Err(VaultError::Crypto(format!("DPAPI 返回错误码 {code}")));
    }
    // SAFETY: CryptProtectData/CryptUnprotectData 用 LocalAlloc 分配 out.pbData，长度为 cbData。
    let result = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe { LocalFree(out.pbData as *mut _) };
    Ok(result)
}

#[cfg(not(windows))]
fn dpapi_call_inner(
    _input: &[u8],
    _encrypt: bool,
    _entropy_bytes: Option<&[u8]>,
) -> Result<Vec<u8>, VaultError> {
    Err(VaultError::UnsupportedPlatform)
}

pub fn protect_user_blob(bytes: &[u8]) -> Result<Vec<u8>, VaultError> {
    dpapi_call(bytes, true)
}

pub fn unprotect_user_blob(bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    Ok(Zeroizing::new(dpapi_call(bytes, false)?))
}

/// Electron `safeStorage` 加密 `Local State` 主密钥时使用不带 entropy 的标准当前用户 DPAPI。
pub(crate) fn unprotect_electron_dpapi(bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    Ok(Zeroizing::new(dpapi_call_with_entropy(bytes, false, None)?))
}

pub(crate) fn protect_electron_dpapi_for_test(bytes: &[u8]) -> Result<Vec<u8>, VaultError> {
    dpapi_call_with_entropy(bytes, true, None)
}

pub fn encrypt_rt01(plaintext: &str) -> Result<String, VaultError> {
    let blob = dpapi_call(plaintext.as_bytes(), true)?;
    Ok(format!("{RT01_PREFIX}{}", STANDARD.encode(blob)))
}

pub fn decrypt_rt01(encoded: &str) -> Result<String, VaultError> {
    let b64 = encoded
        .strip_prefix(RT01_PREFIX)
        .ok_or_else(|| VaultError::Format("密文不是 RT01: 前缀".into()))?;
    let bytes = STANDARD
        .decode(b64)
        .map_err(|e| VaultError::Format(format!("RT01 base64 损坏: {e}")))?;
    let plain = unprotect_user_blob(&bytes)?;
    String::from_utf8(plain.to_vec()).map_err(|_| VaultError::Format("RT01 明文非 UTF-8".into()))
}
