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
