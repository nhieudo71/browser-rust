pub mod crypto;
pub mod drive;
pub mod merge;
pub mod oauth;

use thiserror::Error;

/// Unified error type for `sync-core` operations.
#[derive(Debug, Error)]
pub enum SyncError {
    #[error("cryptographic error: {0}")]
    Crypto(String),

    #[error("invalid encrypted payload format: {0}")]
    InvalidFormat(String),

    #[error("oauth error: {0}")]
    Auth(String),

    #[error("oauth state mismatch: expected {expected}, got {actual}")]
    InvalidState { expected: String, actual: String },

    #[error("operation timed out")]
    Timeout,

    #[error("invalid url: {0}")]
    InvalidUrl(String),

    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("url parse error: {0}")]
    UrlParse(#[from] url::ParseError),

    #[error("remote api error (status {status}): {message}")]
    Api { status: u16, message: String },
}

pub use crypto::{
    BLOB_VERSION, KEY_LEN, NONCE_LEN, PBKDF2_ITERATIONS, PROFILE_BACKUP_MAGIC, SALT_LEN,
    decrypt_blob, decrypt_profile_backup, derive_key, encrypt_blob, encrypt_profile_backup,
    generate_salt,
};
pub use drive::DriveSyncClient;
pub use merge::{
    SyncBookmark, SyncHistoryItem, SyncProfileMeta, SyncSnapshot, SyncTombstoneKind,
    SyncTombstoneRecord, merge_snapshots,
};
pub use oauth::{
    GoogleUserInfo, LoopbackCallbackServer, OAuthTokenResponse, PkceChallenge, build_auth_url,
    exchange_code, fetch_userinfo, open_in_system_browser, refresh_access_token, revoke_token,
};
