//! Credential protection.
//!
//! On Windows, secrets are encrypted with DPAPI (`CryptProtectData`, CurrentUser scope).
//! The resulting blob can only be decrypted by the same Windows user on the same PC
//! (unless roaming profiles are configured). A portable copy moved to another PC
//! will therefore fail to decrypt and the user is asked to type the password again.
//!
//! On non-Windows builds (development only) secrets are NOT stored at all: we refuse
//! rather than fall back to plaintext.

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[cfg(not(windows))]
    #[error("이 플랫폼에서는 인증정보 저장을 지원하지 않습니다 (Windows DPAPI 전용)")]
    Unsupported,
    #[error("저장된 인증정보를 복호화할 수 없습니다. 다른 PC나 다른 Windows 계정에서 저장된 값일 수 있습니다. 다시 입력해 주세요.")]
    DecryptFailed,
    #[error("인증정보 암호화 실패")]
    EncryptFailed,
}

pub fn is_supported() -> bool {
    cfg!(windows)
}

#[cfg(windows)]
mod imp {
    use super::SecretError;
    use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    const ENTROPY: &[u8] = b"HackNyang-TAC-v1";

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, SecretError> {
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(SecretError::EncryptFailed);
        }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe { LocalFree(out.pbData as HLOCAL) };
        Ok(v)
    }

    pub fn unprotect(enc: &[u8]) -> Result<Vec<u8>, SecretError> {
        let input = blob(enc);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(SecretError::DecryptFailed);
        }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe {
            std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
            LocalFree(out.pbData as HLOCAL);
        }
        Ok(v)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::SecretError;
    pub fn protect(_plain: &[u8]) -> Result<Vec<u8>, SecretError> {
        Err(SecretError::Unsupported)
    }
    pub fn unprotect(_enc: &[u8]) -> Result<Vec<u8>, SecretError> {
        Err(SecretError::Unsupported)
    }
}

pub fn protect_str(s: &str) -> Result<Vec<u8>, SecretError> {
    imp::protect(s.as_bytes())
}

pub fn unprotect_str(b: &[u8]) -> Result<String, SecretError> {
    let v = imp::unprotect(b)?;
    String::from_utf8(v).map_err(|_| SecretError::DecryptFailed)
}
