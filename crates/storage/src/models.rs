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
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            adblock_enabled: true,
            default_search_engine: SearchEngineId::DuckDuckGo,
        }
    }
}
