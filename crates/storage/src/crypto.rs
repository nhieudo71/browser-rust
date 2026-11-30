//! Secret encryption at rest using Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`).

use crate::StorageError;

/// Encrypts a UTF-8 secret using the current Windows user's DPAPI key.
///
/// An empty string returns an empty `Vec<u8>` without invoking DPAPI so callers
/// can represent cleared/unset secrets uniformly.
#[cfg(target_os = "windows")]
pub fn encrypt_secret(plaintext: &str) -> Result<Vec<u8>, StorageError> {
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    if plaintext.is_empty() {
        return Ok(Vec::new());
    }

    let bytes = plaintext.as_bytes();
    let cb_data = u32::try_from(bytes.len())
        .map_err(|_| StorageError::Crypto("secret exceeds maximum DPAPI size".to_string()))?;

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    // SAFETY: `in_blob` points to valid immutable bytes for the duration of the call,
    // `out_blob` is initialized by `CryptProtectData`, and its `pbData` is freed via `LocalFree`.
    unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    }
    .map_err(|err| StorageError::Crypto(format!("CryptProtectData failed: {err}")))?;

    let _guard = LocalAllocGuard(out_blob.pbData);
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Err(StorageError::Crypto(
            "CryptProtectData returned an empty buffer".to_string(),
        ));
    }

    // SAFETY: `out_blob.pbData` is valid for `out_blob.cbData` bytes until `_guard` drops.
    let encrypted = unsafe {
        std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec()
    };
    Ok(encrypted)
}

/// Decrypts a Windows DPAPI ciphertext blob back into a UTF-8 secret string.
///
/// An empty slice returns an empty `String` without invoking DPAPI.
#[cfg(target_os = "windows")]
pub fn decrypt_secret(ciphertext: &[u8]) -> Result<String, StorageError> {
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    if ciphertext.is_empty() {
        return Ok(String::new());
    }

    let cb_data = u32::try_from(ciphertext.len())
        .map_err(|_| StorageError::Crypto("ciphertext exceeds maximum DPAPI size".to_string()))?;

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: ciphertext.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    // SAFETY: `in_blob` points to valid immutable bytes for the duration of the call,
    // `out_blob` is initialized by `CryptUnprotectData`, and its `pbData` is freed via `LocalFree`.
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    }
    .map_err(|err| StorageError::Crypto(format!("CryptUnprotectData failed: {err}")))?;

    let _guard = LocalAllocGuard(out_blob.pbData);
    if out_blob.pbData.is_null() {
        return Err(StorageError::Crypto(
            "CryptUnprotectData returned a null buffer".to_string(),
        ));
    }

    // SAFETY: `out_blob.pbData` is valid for `out_blob.cbData` bytes until `_guard` drops.
    let decrypted = unsafe {
        std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec()
    };

    String::from_utf8(decrypted)
        .map_err(|err| StorageError::Crypto(format!("decrypted secret is not valid UTF-8: {err}")))
}

#[cfg(target_os = "windows")]
struct LocalAllocGuard(*mut u8);

#[cfg(target_os = "windows")]
impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            use windows::Win32::Foundation::{HLOCAL, LocalFree};
            // SAFETY: `self.0` was allocated by `CryptProtectData`/`CryptUnprotectData` via `LocalAlloc`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.cast())));
            }
        }
    }
}

/// Non-Windows fallback stub for `encrypt_secret`.
#[cfg(not(target_os = "windows"))]
pub fn encrypt_secret(plaintext: &str) -> Result<Vec<u8>, StorageError> {
    if plaintext.is_empty() {
        return Ok(Vec::new());
    }
    Err(StorageError::Crypto(
        "DPAPI secret encryption is only supported on Windows".to_string(),
    ))
}

/// Non-Windows fallback stub for `decrypt_secret`.
#[cfg(not(target_os = "windows"))]
pub fn decrypt_secret(ciphertext: &[u8]) -> Result<String, StorageError> {
    if ciphertext.is_empty() {
        return Ok(String::new());
    }
    Err(StorageError::Crypto(
        "DPAPI secret decryption is only supported on Windows".to_string(),
    ))
}

/// Alias for [`encrypt_secret`]: encrypts a UTF-8 secret using Windows DPAPI.
pub fn protect_secret(plaintext: &str) -> Result<Vec<u8>, StorageError> {
    encrypt_secret(plaintext)
}

/// Alias for [`decrypt_secret`]: decrypts a Windows DPAPI ciphertext blob back into a UTF-8 secret.
pub fn unprotect_secret(ciphertext: &[u8]) -> Result<String, StorageError> {
    decrypt_secret(ciphertext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_secret_round_trip() {
        let enc = encrypt_secret("").expect("empty encrypt should succeed");
        assert!(enc.is_empty());

        let dec = decrypt_secret(&[]).expect("empty decrypt should succeed");
        assert!(dec.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn dpapi_round_trip_and_opaque_ciphertext() {
        let api_key = "sk-live-browserrust-secret-token-9876abcd";
        let encrypted = encrypt_secret(api_key).expect("DPAPI encrypt should succeed");
        assert!(!encrypted.is_empty());
        assert!(
            !encrypted
                .windows(api_key.len())
                .any(|window| window == api_key.as_bytes()),
            "DPAPI ciphertext must not contain plaintext API key bytes"
        );

        let decrypted = decrypt_secret(&encrypted).expect("DPAPI decrypt should succeed");
        assert_eq!(decrypted, api_key);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn dpapi_rejects_corrupted_and_tampered_ciphertext() {
        let api_key = "AIzaSyBrowserRustSampleKey123456";
        let mut encrypted = encrypt_secret(api_key).expect("DPAPI encrypt should succeed");

        // Flip a byte in the middle of the ciphertext.
        let mid = encrypted.len() / 2;
        encrypted[mid] ^= 0xFF;
        assert!(
            decrypt_secret(&encrypted).is_err(),
            "tampered ciphertext must fail DPAPI decryption"
        );

        // Arbitrary garbage bytes must fail.
        assert!(
            decrypt_secret(b"not-a-valid-dpapi-blob").is_err(),
            "corrupted garbage bytes must fail DPAPI decryption"
        );

        // Truncated blob must fail.
        assert!(
            decrypt_secret(&encrypted[..4]).is_err(),
            "truncated ciphertext must fail DPAPI decryption"
        );
    }
}
