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

/// Persisted browser settings loaded from the `settings` table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserSettings {
    pub adblock_enabled: bool,
    pub default_search_engine: SearchEngineId,
    pub filters_last_updated: Option<String>,
    pub filters_rule_count: usize,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            adblock_enabled: true,
            default_search_engine: SearchEngineId::DuckDuckGo,
            filters_last_updated: None,
            filters_rule_count: 0,
        }
    }
}

/// Lifecycle state of a tracked download.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    InProgress,
    Completed,
    Interrupted,
    Cancelled,
}

impl DownloadState {
    /// Returns the canonical lowercase identifier stored in SQLite and IPC payloads.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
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
