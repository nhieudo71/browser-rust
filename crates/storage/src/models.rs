use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A persisted user bookmark.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Bookmark {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub created_at: i64,
}

/// A persisted browsing history entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

/// Bookmark row eligible for explicit browser-profile import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedBookmark {
    pub url: String,
    pub title: String,
}

/// History row eligible for explicit browser-profile import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedHistoryEntry {
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

/// Counts resulting from an idempotent profile-data import.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportCounts {
    pub bookmarks_added: usize,
    pub bookmarks_skipped: usize,
    pub history_added: usize,
    pub history_skipped: usize,
}

/// Maximum number of tabs persisted for session restore on startup.
pub const MAX_SESSION_TABS: usize = 50;

/// A persisted open tab snapshot used for restoring the previous non-incognito session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionTab {
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub is_active: bool,
}

/// Supported default search engines for omnibox fallback queries.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngineId {
    #[default]
    DuckDuckGo,
    Google,
    Bing,
    Brave,
}

impl SearchEngineId {
    /// Returns the canonical lowercase identifier stored in SQLite and IPC payloads.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Google => "google",
            Self::Bing => "bing",
            Self::Brave => "brave",
        }
    }
}

impl fmt::Display for SearchEngineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SearchEngineId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "duckduckgo" => Ok(Self::DuckDuckGo),
            "google" => Ok(Self::Google),
            "bing" => Ok(Self::Bing),
            "brave" => Ok(Self::Brave),
            other => Err(format!("unknown search engine: {other}")),
        }
    }
}

/// Default target language code for native context-menu translation.
pub const DEFAULT_TRANSLATE_TARGET_LANG: &str = "vi";

/// Default parallel download threads for multi-thread HTTP Range / HLS downloads.
pub const DEFAULT_DOWNLOAD_THREADS: u8 = 8;

/// Minimum and maximum allowed parallel download threads.
pub const MIN_DOWNLOAD_THREADS: u8 = 1;
pub const MAX_DOWNLOAD_THREADS: u8 = 16;

/// Default minimum image size in bytes for Media Drawer filtering (4 KiB).
pub const DEFAULT_MIN_IMAGE_BYTES: u64 = 4096;

/// Maximum configurable minimum image size filter in bytes (10 MiB = 10240 KiB).
pub const MAX_MIN_IMAGE_BYTES: u64 = 10_485_760;

/// Clamps `threads` to the safe inclusive range `1..=16`.
pub fn clamp_download_threads(threads: u8) -> u8 {
    threads.clamp(MIN_DOWNLOAD_THREADS, MAX_DOWNLOAD_THREADS)
}

/// Clamps `bytes` to the safe inclusive range `0..=10_485_760` (0 B – 10 MiB).
pub fn clamp_min_image_bytes(bytes: u64) -> u64 {
    bytes.min(MAX_MIN_IMAGE_BYTES)
}

/// Allowlist of supported target language codes for native context-menu translation.
pub const SUPPORTED_TRANSLATE_LANGS: &[&str] = &[
    "vi", "en", "ja", "ko", "zh-CN", "fr", "de", "es", "th", "ru", "pt", "id",
];

/// Returns `true` if `lang` is in the supported translation target language allowlist.
pub fn is_supported_translate_lang(lang: &str) -> bool {
    SUPPORTED_TRANSLATE_LANGS.contains(&lang)
}

/// Default BYOK AI provider identifier.
pub const DEFAULT_AI_PROVIDER: &str = "gemini";

/// Supported BYOK AI provider identifiers in display order.
pub const SUPPORTED_AI_PROVIDERS: &[&str] = &["gemini", "claude", "agnes", "openai"];

/// Returns `true` if `provider` is in the supported BYOK AI provider allowlist.
pub fn is_supported_ai_provider(provider: &str) -> bool {
    SUPPORTED_AI_PROVIDERS.contains(&provider)
}

/// Returns the default upstream API base URL for a supported BYOK AI provider.
pub fn default_ai_provider_base_url(provider: &str) -> &'static str {
    match provider {
        "gemini" => "https://generativelanguage.googleapis.com/v1beta",
        "claude" => "https://api.anthropic.com/v1",
        "agnes" => "https://apihub.agnes-ai.com/v1",
        "openai" => "https://api.openai.com/v1",
        _ => "",
    }
}

/// Masks a secret API key so raw secret material is never exposed to the UI.
///
/// Examples:
/// - `""` -> `""`
/// - `"abcd"` -> `"••••"`
/// - `"12345678"` -> `"••••5678"`
/// - `"sk-1234567890abcd"` -> `"sk-••••abcd"`
pub fn mask_secret_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let len = chars.len();
    if len <= 4 {
        return "••••".to_string();
    }

    let last4: String = chars[len - 4..].iter().collect();
    if len <= 8 {
        return format!("••••{last4}");
    }

    const KNOWN_PREFIXES: [&str; 5] = ["sk-ant-", "sk-proj-", "sk-", "AIza", "ag-"];
    let prefix = KNOWN_PREFIXES
        .iter()
        .find(|p| trimmed.starts_with(**p) && p.chars().count() + 4 < len)
        .map(|p| (*p).to_string())
        .unwrap_or_else(|| chars[..3].iter().collect());

    format!("{prefix}••••{last4}")
}

/// Default profile identifier for backwards-compatible single-profile data.
pub const DEFAULT_PROFILE_ID: &str = "default";

/// Default accent color for newly created profiles and profile groups.
pub const DEFAULT_PROFILE_COLOR: &str = "#6366f1";

/// Default tab bar layout (`vertical` or `horizontal`).
pub const DEFAULT_TAB_LAYOUT: &str = "vertical";

/// Supported tab bar layout identifiers.
pub const SUPPORTED_TAB_LAYOUTS: &[&str] = &["vertical", "horizontal"];

/// Returns `true` if `layout` is a supported tab layout (`vertical` or `horizontal`).
pub fn is_supported_tab_layout(layout: &str) -> bool {
    SUPPORTED_TAB_LAYOUTS.contains(&layout)
}

/// Default port for the optional localhost automation API.
pub const DEFAULT_LOCAL_API_PORT: u16 = 19845;

/// Minimum allowed port for the localhost automation API (unprivileged ports only).
pub const MIN_LOCAL_API_PORT: u16 = 1024;

/// Maximum allowed port for the localhost automation API.
pub const MAX_LOCAL_API_PORT: u16 = 65535;

/// Clamps `port` to the safe inclusive range `1024..=65535`.
pub fn clamp_local_api_port(port: u16) -> u16 {
    port.clamp(MIN_LOCAL_API_PORT, MAX_LOCAL_API_PORT)
}

/// Persisted browser settings loaded from the `settings` table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserSettings {
    pub adblock_enabled: bool,
    pub default_search_engine: SearchEngineId,
    pub filters_last_updated: Option<String>,
    pub filters_rule_count: usize,
    pub download_threads: u8,
    pub min_image_bytes: u64,
    pub unlock_copy_default: bool,
    pub floating_video_button: bool,
    pub translate_target_lang: String,
    pub active_ai_provider: String,
    pub restore_session_on_startup: bool,
    pub tab_layout: String,
    pub google_client_id: String,
    pub local_api_enabled: bool,
    pub local_api_port: u16,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            adblock_enabled: true,
            default_search_engine: SearchEngineId::DuckDuckGo,
            filters_last_updated: None,
            filters_rule_count: 0,
            download_threads: DEFAULT_DOWNLOAD_THREADS,
            min_image_bytes: DEFAULT_MIN_IMAGE_BYTES,
            unlock_copy_default: false,
            floating_video_button: true,
            translate_target_lang: DEFAULT_TRANSLATE_TARGET_LANG.to_string(),
            active_ai_provider: DEFAULT_AI_PROVIDER.to_string(),
            restore_session_on_startup: true,
            tab_layout: DEFAULT_TAB_LAYOUT.to_string(),
            google_client_id: String::new(),
            local_api_enabled: false,
            local_api_port: DEFAULT_LOCAL_API_PORT,
        }
    }
}

/// Lifecycle state of a tracked download.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    InProgress,
    Paused,
    Completed,
    Interrupted,
    Cancelled,
}

impl DownloadState {
    /// Returns the canonical lowercase identifier stored in SQLite and IPC payloads.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for DownloadState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DownloadState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "in_progress" => Ok(Self::InProgress),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            "interrupted" => Ok(Self::Interrupted),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown download state: {other}")),
        }
    }
}

/// A persisted file download entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadEntry {
    pub id: i64,
    pub url: String,
    pub filename: String,
    pub save_path: String,
    pub total_bytes: i64,
    pub received_bytes: i64,
    pub state: DownloadState,
    pub started_at: String,
}

/// Kind of installed browser extension.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    Mv3Unpacked,
    Userscript,
}

impl ExtensionKind {
    /// Returns the canonical lowercase identifier stored in SQLite and IPC payloads.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mv3Unpacked => "mv3_unpacked",
            Self::Userscript => "userscript",
        }
    }
}

impl fmt::Display for ExtensionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExtensionKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mv3_unpacked" => Ok(Self::Mv3Unpacked),
            "userscript" => Ok(Self::Userscript),
            other => Err(format!("unknown extension kind: {other}")),
        }
    }
}

/// A persisted MV3 unpacked extension or `.user.js` userscript record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExtensionRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub kind: ExtensionKind,
    pub source_path: String,
    pub enabled: bool,
    pub has_popup: bool,
    pub installed_at: i64,
}

/// UI-safe BYOK AI provider configuration (never contains plaintext or ciphertext API keys).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiProviderPublicConfig {
    pub provider: String,
    pub base_url: String,
    pub masked_key: String,
    pub has_key: bool,
    pub selected_model: String,
    pub updated_at: String,
}

/// Backend-only decrypted BYOK AI provider configuration.
///
/// Intentionally does NOT implement `serde::Serialize` and redacts `api_key` in `Debug`
/// so decrypted secret material cannot be accidentally serialized to IPC or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct AiProviderSecretConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub selected_model: String,
}

impl fmt::Debug for AiProviderSecretConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiProviderSecretConfig")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("selected_model", &self.selected_model)
            .finish()
    }
}

/// A persisted AI chat conversation record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiConversationRecord {
    pub id: i64,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub created_at: String,
    pub updated_at: String,
}

/// A persisted AI chat message record belonging to an `AiConversationRecord`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiMessageRecord {
    pub id: i64,
    pub conversation_id: i64,
    pub role: String,
    pub content: String,
    pub created_at: String,
}

/// A persisted group/folder used to organize browser profiles.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileGroup {
    pub id: String,
    pub name: String,
    pub color: String,
    pub created_at: i64,
}

/// UI-safe proxy configuration record (never contains plaintext or ciphertext passwords).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyPublicRecord {
    pub id: String,
    pub name: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub has_password: bool,
    pub last_ip: String,
    pub last_country: String,
    pub last_timezone: String,
    pub last_latency_ms: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Backend-only decrypted proxy configuration record.
///
/// Intentionally does NOT implement `serde::Serialize` and redacts `password` in `Debug`
/// so decrypted proxy credentials cannot be accidentally serialized to IPC or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxySecretRecord {
    pub id: String,
    pub name: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl fmt::Debug for ProxySecretRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxySecretRecord")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// A persisted isolated browser profile (antidetect / multi-profile workspace).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileRecord {
    pub id: String,
    pub name: String,
    pub group_id: Option<String>,
    pub tags: Vec<String>,
    pub color: String,
    pub notes: String,
    pub proxy_id: Option<String>,
    pub fingerprint_seed: i64,
    pub fingerprint_json: String,
    pub sync_enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_opened_at: Option<i64>,
}

/// Input payload for creating a new browser profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewProfileInput {
    pub name: String,
    pub group_id: Option<String>,
    pub tags: Vec<String>,
    pub color: Option<String>,
    pub notes: Option<String>,
    pub proxy_id: Option<String>,
    pub fingerprint_seed: Option<i64>,
    pub fingerprint_json: Option<String>,
    pub sync_enabled: bool,
}

/// Input payload for updating an existing browser profile.
///
/// Double-`Option` fields (`group_id`, `proxy_id`) distinguish between:
/// - `None`: leave existing value unchanged
/// - `Some(None)`: clear the foreign key to `NULL`
/// - `Some(Some(id))`: set the foreign key to `id`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateProfileInput {
    pub name: Option<String>,
    pub group_id: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    pub color: Option<String>,
    pub notes: Option<String>,
    pub proxy_id: Option<Option<String>>,
    pub fingerprint_seed: Option<i64>,
    pub fingerprint_json: Option<String>,
    pub sync_enabled: Option<bool>,
}

/// UI-safe cloud sync account status (never contains plaintext or ciphertext OAuth tokens).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncAccountPublic {
    pub provider: String,
    pub email: String,
    pub display_name: String,
    pub avatar_url: String,
    pub has_refresh_token: bool,
    pub has_access_token: bool,
    pub expires_at: i64,
    pub has_passphrase_salt: bool,
    pub last_sync_at: i64,
    pub updated_at: i64,
}

/// Backend-only decrypted cloud sync account credentials.
///
/// Intentionally does NOT implement `serde::Serialize` and redacts OAuth tokens in `Debug`
/// so decrypted credentials cannot be accidentally serialized to IPC or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct SyncAccountSecret {
    pub provider: String,
    pub email: String,
    pub display_name: String,
    pub avatar_url: String,
    pub refresh_token: String,
    pub access_token: String,
    pub expires_at: i64,
    pub passphrase_salt: Option<Vec<u8>>,
    pub last_sync_at: i64,
    pub updated_at: i64,
}

impl fmt::Debug for SyncAccountSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncAccountSecret")
            .field("provider", &self.provider)
            .field("email", &self.email)
            .field("display_name", &self.display_name)
            .field("avatar_url", &self.avatar_url)
            .field("refresh_token", &"[REDACTED]")
            .field("access_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("has_passphrase_salt", &self.passphrase_salt.is_some())
            .field("last_sync_at", &self.last_sync_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// Backend-only input payload for upserting a cloud sync account.
///
/// Secret fields (`refresh_token`, `access_token`) follow preserve-on-`None` semantics:
/// - `Some(non_empty)`: encrypt and store
/// - `Some("")`: clear to `NULL`
/// - `None`: preserve existing encrypted blob on conflict
#[derive(Clone, Default)]
pub struct UpsertSyncAccountInput {
    pub provider: String,
    pub email: String,
    pub display_name: String,
    pub avatar_url: String,
    pub refresh_token: Option<String>,
    pub access_token: Option<String>,
    pub expires_at: i64,
    pub passphrase_salt: Option<Vec<u8>>,
    pub last_sync_at: Option<i64>,
}

impl fmt::Debug for UpsertSyncAccountInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpsertSyncAccountInput")
            .field("provider", &self.provider)
            .field("email", &self.email)
            .field("display_name", &self.display_name)
            .field("avatar_url", &self.avatar_url)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at", &self.expires_at)
            .field("has_passphrase_salt", &self.passphrase_salt.is_some())
            .field("last_sync_at", &self.last_sync_at)
            .finish()
    }
}

/// A deletion tombstone tracked for conflict-free cloud sync replication.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncTombstone {
    pub entity_type: String,
    pub entity_key: String,
    pub profile_id: String,
    pub deleted_at: i64,
}
