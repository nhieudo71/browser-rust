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
