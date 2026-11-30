use std::num::NonZeroU32;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};

use crate::SyncError;

/// PBKDF2-HMAC-SHA256 iteration count for key derivation.
pub const PBKDF2_ITERATIONS: u32 = 100_000;
/// Binary blob format version byte.
pub const BLOB_VERSION: u8 = 1;
/// ChaCha20-Poly1305 nonce length in bytes.
pub const NONCE_LEN: usize = 12;
/// Salt length in bytes.
pub const SALT_LEN: usize = 16;
/// Derived symmetric key length in bytes.
pub const KEY_LEN: usize = 32;
/// Magic header for encrypted `.brprofile` backups.
pub const PROFILE_BACKUP_MAGIC: &[u8; 8] = b"BRPROF01";

/// Generate a cryptographically random 16-byte salt.
pub fn generate_salt() -> Result<[u8; SALT_LEN], SyncError> {
    let rng = SystemRandom::new();
    let mut salt = [0u8; SALT_LEN];
    rng.fill(&mut salt)
        .map_err(|_| SyncError::Crypto("failed to generate random salt".into()))?;
    Ok(salt)
}

/// Derive a 32-byte encryption key from `passphrase` and a 16-byte `salt`
/// using PBKDF2-HMAC-SHA256 with 100,000 iterations.
pub fn derive_key(passphrase: &str, salt: &[u8; SALT_LEN]) -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    let iterations = NonZeroU32::new(PBKDF2_ITERATIONS).expect("PBKDF2_ITERATIONS is non-zero");
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        passphrase.as_bytes(),
        &mut key,
    );
    key
}

/// Encrypt `plaintext` using ChaCha20-Poly1305 with a random 12-byte nonce.
///
/// Wire format: `[version: 1 byte][nonce: 12 bytes][ciphertext + 16-byte Poly1305 tag]`.
/// The version byte is authenticated as AAD.
pub fn encrypt_blob(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>, SyncError> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| SyncError::Crypto("failed to generate random nonce".into()))?;

    let unbound = UnboundKey::new(&aead::CHACHA20_POLY1305, key)
        .map_err(|_| SyncError::Crypto("failed to initialize ChaCha20-Poly1305 key".into()))?;
    let sealing_key = LessSafeKey::new(unbound);

    let mut in_out = plaintext.to_vec();
    sealing_key
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(&[BLOB_VERSION]),
            &mut in_out,
        )
        .map_err(|_| SyncError::Crypto("encryption failed".into()))?;

    let mut output = Vec::with_capacity(1 + NONCE_LEN + in_out.len());
    output.push(BLOB_VERSION);
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&in_out);
    Ok(output)
}

/// Decrypt a blob produced by [`encrypt_blob`], verifying version byte and AEAD tag.
pub fn decrypt_blob(key: &[u8; KEY_LEN], data: &[u8]) -> Result<Vec<u8>, SyncError> {
    let min_len = 1 + NONCE_LEN + aead::CHACHA20_POLY1305.tag_len();
    if data.len() < min_len {
        return Err(SyncError::InvalidFormat(format!(
            "blob too short: {} bytes (minimum {})",
            data.len(),
            min_len
        )));
    }

    let version = data[0];
    if version != BLOB_VERSION {
        return Err(SyncError::InvalidFormat(format!(
            "unsupported blob version: {version}"
        )));
    }

    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&data[1..1 + NONCE_LEN]);

    let unbound = UnboundKey::new(&aead::CHACHA20_POLY1305, key)
        .map_err(|_| SyncError::Crypto("failed to initialize ChaCha20-Poly1305 key".into()))?;
    let opening_key = LessSafeKey::new(unbound);

    let mut in_out = data[1 + NONCE_LEN..].to_vec();
    let plaintext = opening_key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(&[version]),
            &mut in_out,
        )
        .map_err(|_| SyncError::Crypto("decryption failed: invalid key or tampered ciphertext".into()))?;

    Ok(plaintext.to_vec())
}

/// Encrypt a `.brprofile` backup with magic header `BRPROF01`, a random 16-byte salt,
/// PBKDF2-HMAC-SHA256 key derivation, and ChaCha20-Poly1305 AEAD.
///
/// Wire format: `[magic: 8 bytes "BRPROF01"][salt: 16 bytes][encrypted_blob]`.
pub fn encrypt_profile_backup(passphrase: &str, plaintext: &[u8]) -> Result<Vec<u8>, SyncError> {
    let salt = generate_salt()?;
    let key = derive_key(passphrase, &salt);
    let blob = encrypt_blob(&key, plaintext)?;

    let mut out = Vec::with_capacity(PROFILE_BACKUP_MAGIC.len() + SALT_LEN + blob.len());
    out.extend_from_slice(PROFILE_BACKUP_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&blob);
    Ok(out)
}

/// Decrypt a `.brprofile` backup created by [`encrypt_profile_backup`].
pub fn decrypt_profile_backup(passphrase: &str, data: &[u8]) -> Result<Vec<u8>, SyncError> {
    let header_len = PROFILE_BACKUP_MAGIC.len() + SALT_LEN;
    if data.len() < header_len {
        return Err(SyncError::InvalidFormat(format!(
            "profile backup too short: {} bytes",
            data.len()
        )));
    }

    if &data[..PROFILE_BACKUP_MAGIC.len()] != PROFILE_BACKUP_MAGIC {
        return Err(SyncError::InvalidFormat(
            "invalid profile backup magic header".into(),
        ));
    }

    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&data[PROFILE_BACKUP_MAGIC.len()..header_len]);

    let key = derive_key(passphrase, &salt);
    decrypt_blob(&key, &data[header_len..])
}

/// Encode raw bytes as standard Base64 (for JSON-wrapped ciphertext payloads).
pub fn encode_base64(bytes: &[u8]) -> String {
    BASE64_STANDARD.encode(bytes)
}

/// Decode standard Base64 into raw bytes.
pub fn decode_base64(encoded: &str) -> Result<Vec<u8>, SyncError> {
    BASE64_STANDARD
        .decode(encoded)
        .map_err(|e| SyncError::InvalidFormat(format!("invalid base64: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_encrypt_decrypt_roundtrip() {
        let salt = generate_salt().unwrap();
        let key = derive_key("correct horse battery staple", &salt);
        let plaintext = b"{\"bookmarks\":[{\"url\":\"https://example.com\"}]}";

        let encrypted = encrypt_blob(&key, plaintext).unwrap();
        assert_eq!(encrypted[0], BLOB_VERSION);
        assert_ne!(&encrypted[1 + NONCE_LEN..], plaintext);

        let decrypted = decrypt_blob(&key, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn blob_wrong_passphrase_fails() {
        let salt = generate_salt().unwrap();
        let key_a = derive_key("passphrase-a", &salt);
        let key_b = derive_key("passphrase-b", &salt);

        let encrypted = encrypt_blob(&key_a, b"secret sync payload").unwrap();
        let err = decrypt_blob(&key_b, &encrypted).unwrap_err();
        assert!(matches!(err, SyncError::Crypto(_)));
    }

    #[test]
    fn blob_tampered_ciphertext_rejected() {
        let salt = generate_salt().unwrap();
        let key = derive_key("strong-passphrase", &salt);

        let mut encrypted = encrypt_blob(&key, b"sensitive browser data").unwrap();
        let last = encrypted.len() - 1;
        encrypted[last] ^= 0xFF;

        let err = decrypt_blob(&key, &encrypted).unwrap_err();
        assert!(matches!(err, SyncError::Crypto(_)));
    }

    #[test]
    fn blob_tampered_version_rejected() {
        let salt = generate_salt().unwrap();
        let key = derive_key("strong-passphrase", &salt);

        let mut encrypted = encrypt_blob(&key, b"version check").unwrap();
        encrypted[0] = 99;

        let err = decrypt_blob(&key, &encrypted).unwrap_err();
        assert!(matches!(err, SyncError::InvalidFormat(_)));
    }

    #[test]
    fn profile_backup_roundtrip_wrong_passphrase_and_tamper() {
        let payload = b"serialized profile json payload";
        let backup = encrypt_profile_backup("my-backup-pass", payload).unwrap();
        assert_eq!(&backup[..8], PROFILE_BACKUP_MAGIC);

        let restored = decrypt_profile_backup("my-backup-pass", &backup).unwrap();
        assert_eq!(restored, payload);

        let wrong_pass = decrypt_profile_backup("wrong-pass", &backup).unwrap_err();
        assert!(matches!(wrong_pass, SyncError::Crypto(_)));

        let mut tampered = backup.clone();
        let idx = tampered.len() - 4;
        tampered[idx] ^= 0x01;
        let tamper_err = decrypt_profile_backup("my-backup-pass", &tampered).unwrap_err();
        assert!(matches!(tamper_err, SyncError::Crypto(_)));

        let mut bad_magic = backup;
        bad_magic[0] = b'X';
        let magic_err = decrypt_profile_backup("my-backup-pass", &bad_magic).unwrap_err();
        assert!(matches!(magic_err, SyncError::InvalidFormat(_)));
    }
}
