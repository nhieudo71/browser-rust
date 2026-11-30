//! Read-only discovery and preview of Chromium/CocCoc profile data and Google Takeout history.
//!
//! This crate never writes to a source profile. It deliberately imports only
//! bookmarks and HTTP(S) history; cookies, passwords, extensions, and secrets
//! are outside its data model.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

const CHROME_EPOCH_DELTA_MICROS: i64 = 11_644_473_600_000_000;

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("profile path is not a directory: {0}")]
    InvalidProfile(PathBuf),
    #[error("failed to read profile data: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON profile data: {0}")]
    Json(#[from] serde_json::Error),
    #[error("failed to read Chromium history database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    pub path: PathBuf,
    pub has_bookmarks: bool,
    pub has_history: bool,
    pub has_preferences: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BrowserKind {
    CocCoc,
    Chrome,
    Edge,
}

impl BrowserKind {
    /// All supported Chromium-based browsers in discovery order.
    pub const ALL: [BrowserKind; 3] = [BrowserKind::CocCoc, BrowserKind::Chrome, BrowserKind::Edge];

    /// Human-readable display name for UI and logging.
    pub const fn display_name(self) -> &'static str {
        match self {
            BrowserKind::CocCoc => "CocCoc",
            BrowserKind::Chrome => "Google Chrome",
            BrowserKind::Edge => "Microsoft Edge",
        }
    }

    /// Relative path segments under Windows `%LOCALAPPDATA%` for the browser's User Data directory.
    pub const fn relative_user_data_segments(self) -> &'static [&'static str] {
        match self {
            BrowserKind::CocCoc => &["CocCoc", "Browser", "User Data"],
            BrowserKind::Chrome => &["Google", "Chrome", "User Data"],
            BrowserKind::Edge => &["Microsoft", "Edge", "User Data"],
        }
    }

    /// Resolve the expected User Data directory under a given `%LOCALAPPDATA%` base path.
    pub fn user_data_dir_under(self, local_app_data: impl AsRef<Path>) -> PathBuf {
        let mut path = local_app_data.as_ref().to_path_buf();
        for segment in self.relative_user_data_segments() {
            path.push(segment);
        }
        path
    }

    /// Return the standard Windows `%LOCALAPPDATA%` User Data directory for this browser when it exists.
    pub fn default_user_data_dir(self) -> Option<PathBuf> {
        local_app_data_dir()
            .map(|base| self.user_data_dir_under(base))
            .filter(|p| p.is_dir())
    }
}

impl fmt::Display for BrowserKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredProfile {
    pub browser: BrowserKind,
    pub profile: ProfileSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedBookmark {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedHistoryEntry {
    pub url: String,
    pub title: String,
    /// Unix timestamp in seconds.
    pub visited_at: i64,
}

/// Alias for imported history records (used by both Chromium SQLite and Google Takeout imports).
pub type HistoryRecord = ImportedHistoryEntry;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ImportedSettings {
    pub default_search_engine: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ImportPreview {
    pub profile_name: String,
    pub bookmarks: Vec<ImportedBookmark>,
    pub history: Vec<ImportedHistoryEntry>,
    pub settings: ImportedSettings,
    pub skipped_bookmarks: usize,
    pub skipped_history: usize,
}

fn local_app_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Return the standard CocCoc User Data directory when it exists.
pub fn default_coccoc_user_data_dir() -> Option<PathBuf> {
    local_app_data_dir()
        .map(|p| BrowserKind::CocCoc.user_data_dir_under(p))
        .filter(|p| p.join("Local State").is_file())
}

/// Discover profiles for a specific browser under a given `%LOCALAPPDATA%` directory (read-only).
pub fn discover_browser_profiles_under(
    kind: BrowserKind,
    local_app_data: impl AsRef<Path>,
) -> Vec<DiscoveredProfile> {
    let user_data_dir = kind.user_data_dir_under(local_app_data);
    if !user_data_dir.is_dir() {
        return Vec::new();
    }
    discover_profiles(&user_data_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|profile| DiscoveredProfile {
            browser: kind,
            profile,
        })
        .collect()
}

/// Discover profiles across all supported browsers under a given `%LOCALAPPDATA%` directory (read-only).
pub fn discover_all_browser_profiles_under(
    local_app_data: impl AsRef<Path>,
) -> Vec<DiscoveredProfile> {
    let base = local_app_data.as_ref();
    let mut results = Vec::new();
    for kind in BrowserKind::ALL {
        results.extend(discover_browser_profiles_under(kind, base));
    }
    results
}

/// Discover local profiles for a specific browser under Windows `%LOCALAPPDATA%` (read-only).
pub fn discover_browser_profiles(kind: BrowserKind) -> Vec<DiscoveredProfile> {
    match local_app_data_dir() {
        Some(base) => discover_browser_profiles_under(kind, base),
        None => Vec::new(),
    }
}

/// Discover local profiles for CocCoc under Windows `%LOCALAPPDATA%` (read-only).
pub fn discover_coccoc_profiles() -> Vec<DiscoveredProfile> {
    discover_browser_profiles(BrowserKind::CocCoc)
}

/// Discover local profiles across CocCoc, Chrome, and Edge under Windows `%LOCALAPPDATA%` (read-only).
pub fn discover_all_browser_profiles() -> Vec<DiscoveredProfile> {
    match local_app_data_dir() {
        Some(base) => discover_all_browser_profiles_under(base),
        None => Vec::new(),
    }
}

/// Discover Chromium profiles by their known profile-directory names.
pub fn discover_profiles(
    user_data_dir: impl AsRef<Path>,
) -> Result<Vec<ProfileSummary>, ImportError> {
    let root = user_data_dir.as_ref();
    if !root.is_dir() {
        return Err(ImportError::InvalidProfile(root.to_path_buf()));
    }

    let mut profiles = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_profile = name == "Default"
            || name == "Guest Profile"
            || name == "System Profile"
            || name
                .strip_prefix("Profile ")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if !is_profile {
            continue;
        }
        let path = entry.path();
        let summary = ProfileSummary {
            name,
            has_bookmarks: path.join("Bookmarks").is_file(),
            has_history: path.join("History").is_file(),
            has_preferences: path.join("Preferences").is_file(),
            path,
        };
        profiles.push(summary);
    }
    profiles.sort_by(|a, b| profile_sort_key(&a.name).cmp(&profile_sort_key(&b.name)));
    Ok(profiles)
}

/// Read a profile and build a preview. History is opened with SQLite's
/// read-only flag, including while the browser may be running.
pub fn preview_profile(profile: &ProfileSummary) -> Result<ImportPreview, ImportError> {
    if !profile.path.is_dir() {
        return Err(ImportError::InvalidProfile(profile.path.clone()));
    }
    let mut preview = ImportPreview {
        profile_name: profile.name.clone(),
        ..ImportPreview::default()
    };

    let bookmarks_path = profile.path.join("Bookmarks");
    if bookmarks_path.is_file() {
        let data: serde_json::Value = serde_json::from_slice(&fs::read(bookmarks_path)?)?;
        collect_bookmarks(
            data.get("roots"),
            &mut preview.bookmarks,
            &mut preview.skipped_bookmarks,
        );
    }

    let history_path = profile.path.join("History");
    if history_path.is_file() {
        let connection = Connection::open_with_flags(
            history_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let mut statement = connection
            .prepare("SELECT url, title, last_visit_time FROM urls ORDER BY last_visit_time ASC")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (url, title, chrome_time) = row?;
            if is_http_url(&url) {
                preview.history.push(ImportedHistoryEntry {
                    url,
                    title,
                    visited_at: chrome_time
                        .saturating_sub(CHROME_EPOCH_DELTA_MICROS)
                        .div_euclid(1_000_000),
                });
            } else {
                preview.skipped_history += 1;
            }
        }
    }

    let preferences_path = profile.path.join("Preferences");
    if preferences_path.is_file() {
        let prefs: serde_json::Value = serde_json::from_slice(&fs::read(preferences_path)?)?;
        let search_name = prefs
            .pointer("/default_search_provider_data/template_url_data/short_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        preview.settings.default_search_engine = match search_name.as_str() {
            "google" => Some("google".to_owned()),
            "bing" => Some("bing".to_owned()),
            "brave" => Some("brave".to_owned()),
            "duckduckgo" => Some("duckduckgo".to_owned()),
            _ => None,
        };
    }
    Ok(preview)
}

fn collect_bookmarks(
    roots: Option<&serde_json::Value>,
    output: &mut Vec<ImportedBookmark>,
    skipped: &mut usize,
) {
    fn visit(node: &serde_json::Value, output: &mut Vec<ImportedBookmark>, skipped: &mut usize) {
        if node.get("type").and_then(serde_json::Value::as_str) == Some("url") {
            let url = node
                .get("url")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if is_http_url(url) {
                output.push(ImportedBookmark {
                    url: url.to_owned(),
                    title: node
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                });
            } else {
                *skipped += 1;
            }
            return;
        }
        if let Some(children) = node.as_array() {
            for child in children {
                visit(child, output, skipped);
            }
        } else if let Some(object) = node.as_object() {
            for child in object.values() {
                visit(child, output, skipped);
            }
        }
    }
    if let Some(roots) = roots {
        visit(roots, output, skipped);
    }
}

/// Parse Google Takeout `BrowserHistory.json` content into deduplicated HTTP(S) history records.
///
/// Expected top-level format:
/// `{ "Browser History": [ { "title": "...", "url": "...", "time_usec": 1700000000000000 }, ... ] }`
///
/// - Accepts `time_usec` as either an integer or a numeric string (microseconds since Unix epoch).
/// - Filters strictly to `http://` and `https://` URLs with a valid host.
/// - Converts `time_usec` to Unix seconds (`visited_at`).
/// - Deduplicates by `(url, visited_at)` keeping the latest title (highest `time_usec`, or later
///   entry on exact tie).
/// - Tolerates malformed or missing fields inside individual entries without failing the import,
///   while still returning `ImportError::Json` for syntactically invalid JSON.
pub fn parse_google_takeout_history(json_str: &str) -> Result<Vec<HistoryRecord>, ImportError> {
    let parsed: TakeoutDocument = serde_json::from_str(json_str)?;
    Ok(parsed.records)
}

/// Read and parse a Google Takeout `BrowserHistory.json` file from disk (read-only).
pub fn parse_google_takeout_history_file(path: &Path) -> Result<Vec<HistoryRecord>, ImportError> {
    let contents = fs::read_to_string(path)?;
    parse_google_takeout_history(&contents)
}

struct TakeoutDocument {
    records: Vec<HistoryRecord>,
}

impl<'de> Deserialize<'de> for TakeoutDocument {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct DocVisitor;

        impl<'de> Visitor<'de> for DocVisitor {
            type Value = TakeoutDocument;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a Google Takeout BrowserHistory.json document")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut records = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "Browser History" {
                        let parsed = map.next_value::<TakeoutHistoryArray>()?;
                        records = parsed.0;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(TakeoutDocument { records })
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }

            fn visit_i64<E: de::Error>(self, _v: i64) -> Result<Self::Value, E> {
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }

            fn visit_u64<E: de::Error>(self, _v: u64) -> Result<Self::Value, E> {
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }

            fn visit_str<E: de::Error>(self, _v: &str) -> Result<Self::Value, E> {
                Ok(TakeoutDocument {
                    records: Vec::new(),
                })
            }
        }

        deserializer.deserialize_any(DocVisitor)
    }
}

struct TakeoutHistoryArray(Vec<HistoryRecord>);

impl<'de> Deserialize<'de> for TakeoutHistoryArray {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ArrayVisitor;

        impl<'de> Visitor<'de> for ArrayVisitor {
            type Value = TakeoutHistoryArray;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON array of Google Takeout browser history entries")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let initial_cap = seq.size_hint().unwrap_or(0).min(16_384);
                let mut records: Vec<HistoryRecord> = Vec::with_capacity(initial_cap);
                let mut seen: HashMap<(String, i64), (usize, i64)> =
                    HashMap::with_capacity(initial_cap);

                while let Some(raw) = seq.next_element::<RawTakeoutEntry>()? {
                    let Some(entry) = raw.0 else {
                        continue;
                    };
                    if !is_http_url(&entry.url) {
                        continue;
                    }
                    let visited_at = entry.time_usec.div_euclid(1_000_000);
                    let key = (entry.url.clone(), visited_at);
                    if let Some((idx, prev_usec)) = seen.get_mut(&key) {
                        if entry.time_usec >= *prev_usec {
                            records[*idx].title = entry.title;
                            *prev_usec = entry.time_usec;
                        }
                    } else {
                        let idx = records.len();
                        seen.insert(key, (idx, entry.time_usec));
                        records.push(HistoryRecord {
                            url: entry.url,
                            title: entry.title,
                            visited_at,
                        });
                    }
                }

                Ok(TakeoutHistoryArray(records))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(TakeoutHistoryArray(Vec::new()))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(TakeoutHistoryArray(Vec::new()))
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(TakeoutHistoryArray(Vec::new()))
            }

            fn visit_i64<E: de::Error>(self, _v: i64) -> Result<Self::Value, E> {
                Ok(TakeoutHistoryArray(Vec::new()))
            }

            fn visit_u64<E: de::Error>(self, _v: u64) -> Result<Self::Value, E> {
                Ok(TakeoutHistoryArray(Vec::new()))
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(TakeoutHistoryArray(Vec::new()))
            }

            fn visit_str<E: de::Error>(self, _v: &str) -> Result<Self::Value, E> {
                Ok(TakeoutHistoryArray(Vec::new()))
            }
        }

        deserializer.deserialize_any(ArrayVisitor)
    }
}

struct ParsedTakeoutEntry {
    url: String,
    title: String,
    time_usec: i64,
}

struct RawTakeoutEntry(Option<ParsedTakeoutEntry>);

impl<'de> Deserialize<'de> for RawTakeoutEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct EntryVisitor;

        impl<'de> Visitor<'de> for EntryVisitor {
            type Value = RawTakeoutEntry;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a Google Takeout history entry object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut url: Option<String> = None;
                let mut title: Option<String> = None;
                let mut time_usec: Option<i64> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "url" => {
                            url = map.next_value::<LossyOptionalString>()?.0;
                        }
                        "title" => {
                            title = map.next_value::<LossyOptionalString>()?.0;
                        }
                        "time_usec" => {
                            time_usec = map.next_value::<LossyOptionalI64>()?.0;
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }

                match (url, time_usec) {
                    (Some(url), Some(time_usec)) => Ok(RawTakeoutEntry(Some(ParsedTakeoutEntry {
                        url,
                        title: title.unwrap_or_default(),
                        time_usec,
                    }))),
                    _ => Ok(RawTakeoutEntry(None)),
                }
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(RawTakeoutEntry(None))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawTakeoutEntry(None))
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(RawTakeoutEntry(None))
            }

            fn visit_i64<E: de::Error>(self, _v: i64) -> Result<Self::Value, E> {
                Ok(RawTakeoutEntry(None))
            }

            fn visit_u64<E: de::Error>(self, _v: u64) -> Result<Self::Value, E> {
                Ok(RawTakeoutEntry(None))
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(RawTakeoutEntry(None))
            }

            fn visit_str<E: de::Error>(self, _v: &str) -> Result<Self::Value, E> {
                Ok(RawTakeoutEntry(None))
            }
        }

        deserializer.deserialize_any(EntryVisitor)
    }
}

struct LossyOptionalString(Option<String>);

impl<'de> Deserialize<'de> for LossyOptionalString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct StrVisitor;

        impl<'de> Visitor<'de> for StrVisitor {
            type Value = LossyOptionalString;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an optional string")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(Some(v.to_owned())))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(Some(v)))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(None))
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(None))
            }

            fn visit_i64<E: de::Error>(self, _v: i64) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(None))
            }

            fn visit_u64<E: de::Error>(self, _v: u64) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(None))
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(LossyOptionalString(None))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(LossyOptionalString(None))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(LossyOptionalString(None))
            }
        }

        deserializer.deserialize_any(StrVisitor)
    }
}

struct LossyOptionalI64(Option<i64>);

impl<'de> Deserialize<'de> for LossyOptionalI64 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct I64Visitor;

        impl<'de> Visitor<'de> for I64Visitor {
            type Value = LossyOptionalI64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an optional integer or numeric string")
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(LossyOptionalI64(Some(v)))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(LossyOptionalI64(i64::try_from(v).ok()))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(LossyOptionalI64(v.trim().parse::<i64>().ok()))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(LossyOptionalI64(None))
            }

            fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(LossyOptionalI64(None))
            }

            fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(LossyOptionalI64(None))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(LossyOptionalI64(None))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(LossyOptionalI64(None))
            }
        }

        deserializer.deserialize_any(I64Visitor)
    }
}

fn is_http_url(raw: &str) -> bool {
    Url::parse(raw)
        .map(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .unwrap_or(false)
}

fn profile_sort_key(name: &str) -> (u8, u32, String) {
    match name {
        "Default" => (0, 0, String::new()),
        "Guest Profile" => (2, 0, String::new()),
        "System Profile" => (3, 0, String::new()),
        _ => (
            1,
            name.strip_prefix("Profile ")
                .and_then(|n| n.parse().ok())
                .unwrap_or(u32::MAX),
            name.to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "coccoc-import-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn discovers_only_profile_directories_in_stable_order() {
        let root = temp_dir("profiles");
        for name in [
            "Profile 11",
            "Default",
            "Profile 3",
            "Cache",
            "Guest Profile",
        ] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let profiles = discover_profiles(&root).unwrap();
        assert_eq!(
            profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["Default", "Profile 3", "Profile 11", "Guest Profile"]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preview_reads_bookmarks_and_allowlisted_settings_without_touching_source() {
        let root = temp_dir("preview");
        fs::write(
            root.join("Bookmarks"),
            r#"{"roots":{"bookmark_bar":{"children":[{"type":"url","name":"Rust","url":"https://rust-lang.org"},{"type":"url","name":"Unsafe","url":"javascript:alert(1)"}]}}}"#,
        )
        .unwrap();
        fs::write(
            root.join("Preferences"),
            r#"{"default_search_provider_data":{"template_url_data":{"short_name":"Google","url":"{google:baseURL}search?q={searchTerms}"}}}"#,
        )
        .unwrap();
        let profile = ProfileSummary {
            name: "Default".into(),
            path: root.clone(),
            has_bookmarks: true,
            has_history: false,
            has_preferences: true,
        };
        let before = fs::read(root.join("Bookmarks")).unwrap();
        let preview = preview_profile(&profile).unwrap();
        assert_eq!(preview.bookmarks.len(), 1);
        assert_eq!(preview.skipped_bookmarks, 1);
        assert_eq!(
            preview.settings.default_search_engine.as_deref(),
            Some("google")
        );
        assert_eq!(fs::read(root.join("Bookmarks")).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn imports_chromium_history_read_only_and_converts_chrome_epoch() {
        let root = temp_dir("history");
        let db = root.join("History");
        let connection = Connection::open(&db).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE urls (url TEXT, title TEXT, last_visit_time INTEGER);
             INSERT INTO urls VALUES
             ('https://example.com/', 'Example', 11644473600000000),
             ('file:///secret', 'Local', 11644473600000000);",
            )
            .unwrap();
        drop(connection);
        let profile = ProfileSummary {
            name: "Default".into(),
            path: root.clone(),
            has_bookmarks: false,
            has_history: true,
            has_preferences: false,
        };
        let preview = preview_profile(&profile).unwrap();
        assert_eq!(preview.history.len(), 1);
        assert_eq!(preview.history[0].visited_at, 0);
        assert_eq!(preview.skipped_history, 1);
        let verify = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(
            verify
                .query_row("SELECT COUNT(*) FROM urls", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        drop(verify);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_non_http_bookmark_urls() {
        assert!(!is_http_url("javascript:alert(1)"));
        assert!(!is_http_url("file:///C:/secret"));
        assert!(is_http_url("https://example.com"));
    }

    #[test]
    fn browser_kind_display_names_and_windows_paths() {
        assert_eq!(BrowserKind::CocCoc.display_name(), "CocCoc");
        assert_eq!(BrowserKind::Chrome.display_name(), "Google Chrome");
        assert_eq!(BrowserKind::Edge.display_name(), "Microsoft Edge");
        assert_eq!(BrowserKind::CocCoc.to_string(), "CocCoc");
        assert_eq!(BrowserKind::Chrome.to_string(), "Google Chrome");
        assert_eq!(BrowserKind::Edge.to_string(), "Microsoft Edge");

        let base = Path::new("C:/Users/Test/AppData/Local");
        assert_eq!(
            BrowserKind::CocCoc.user_data_dir_under(base),
            base.join("CocCoc").join("Browser").join("User Data")
        );
        assert_eq!(
            BrowserKind::Chrome.user_data_dir_under(base),
            base.join("Google").join("Chrome").join("User Data")
        );
        assert_eq!(
            BrowserKind::Edge.user_data_dir_under(base),
            base.join("Microsoft").join("Edge").join("User Data")
        );
    }

    #[test]
    fn discovers_profiles_across_coccoc_chrome_and_edge() {
        let local_app_data = temp_dir("multi-browser");

        let coccoc_default = BrowserKind::CocCoc
            .user_data_dir_under(&local_app_data)
            .join("Default");
        let coccoc_p2 = BrowserKind::CocCoc
            .user_data_dir_under(&local_app_data)
            .join("Profile 2");
        let chrome_default = BrowserKind::Chrome
            .user_data_dir_under(&local_app_data)
            .join("Default");
        let chrome_cache = BrowserKind::Chrome
            .user_data_dir_under(&local_app_data)
            .join("ShaderCache");
        let edge_p1 = BrowserKind::Edge
            .user_data_dir_under(&local_app_data)
            .join("Profile 1");

        for dir in [
            &coccoc_default,
            &coccoc_p2,
            &chrome_default,
            &chrome_cache,
            &edge_p1,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(coccoc_default.join("Bookmarks"), "{}").unwrap();
        fs::write(chrome_default.join("History"), b"").unwrap();
        fs::write(edge_p1.join("Preferences"), "{}").unwrap();

        let coccoc = discover_browser_profiles_under(BrowserKind::CocCoc, &local_app_data);
        assert_eq!(coccoc.len(), 2);
        assert_eq!(coccoc[0].browser, BrowserKind::CocCoc);
        assert_eq!(coccoc[0].profile.name, "Default");
        assert!(coccoc[0].profile.has_bookmarks);
        assert_eq!(coccoc[1].profile.name, "Profile 2");

        let chrome = discover_browser_profiles_under(BrowserKind::Chrome, &local_app_data);
        assert_eq!(chrome.len(), 1);
        assert_eq!(chrome[0].browser, BrowserKind::Chrome);
        assert_eq!(chrome[0].profile.name, "Default");
        assert!(chrome[0].profile.has_history);

        let edge = discover_browser_profiles_under(BrowserKind::Edge, &local_app_data);
        assert_eq!(edge.len(), 1);
        assert_eq!(edge[0].browser, BrowserKind::Edge);
        assert_eq!(edge[0].profile.name, "Profile 1");
        assert!(edge[0].profile.has_preferences);

        let all = discover_all_browser_profiles_under(&local_app_data);
        assert_eq!(all.len(), 4);
        assert_eq!(
            all.iter()
                .map(|p| (p.browser, p.profile.name.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (BrowserKind::CocCoc, "Default"),
                (BrowserKind::CocCoc, "Profile 2"),
                (BrowserKind::Chrome, "Default"),
                (BrowserKind::Edge, "Profile 1"),
            ]
        );

        fs::remove_dir_all(local_app_data).unwrap();
    }

    #[test]
    fn parses_google_takeout_history_int_and_string_time_usec() {
        let json = r#"{
            "Browser History": [
                {
                    "favicon_url": "https://rust-lang.org/favicon.ico",
                    "page_transition": "LINK",
                    "title": "Rust Programming Language",
                    "url": "https://www.rust-lang.org/",
                    "client_id": "abc123",
                    "time_usec": 1700000000123456
                },
                {
                    "title": "Example HTTP",
                    "url": "http://example.com/path?q=1",
                    "time_usec": "1700000005999999"
                },
                {
                    "url": "https://untitled.example.org/",
                    "time_usec": 1700000010000000
                }
            ]
        }"#;

        let records = parse_google_takeout_history(json).unwrap();
        assert_eq!(
            records,
            vec![
                HistoryRecord {
                    url: "https://www.rust-lang.org/".into(),
                    title: "Rust Programming Language".into(),
                    visited_at: 1_700_000_000,
                },
                HistoryRecord {
                    url: "http://example.com/path?q=1".into(),
                    title: "Example HTTP".into(),
                    visited_at: 1_700_000_005,
                },
                HistoryRecord {
                    url: "https://untitled.example.org/".into(),
                    title: String::new(),
                    visited_at: 1_700_000_010,
                },
            ]
        );
    }

    #[test]
    fn filters_invalid_schemes_and_malformed_takeout_entries_gracefully() {
        let json = r#"{
            "Browser History": [
                null,
                42,
                "not-an-object",
                {"title": "Missing URL", "time_usec": 1700000000000000},
                {"title": "Missing Time", "url": "https://example.com/no-time"},
                {"title": "Bad Time", "url": "https://example.com/bad-time", "time_usec": "not-a-number"},
                {"title": "Chrome Internal", "url": "chrome://settings", "time_usec": 1700000000000000},
                {"title": "JS Scheme", "url": "javascript:alert(1)", "time_usec": 1700000000000000},
                {"title": "File Scheme", "url": "file:///C:/Users/secret.txt", "time_usec": 1700000000000000},
                {"title": "Data URI", "url": "data:text/html,hi", "time_usec": 1700000000000000},
                {"title": 12345, "url": "https://valid.example.com/", "time_usec": 1700000002000000}
            ]
        }"#;

        let records = parse_google_takeout_history(json).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].url, "https://valid.example.com/");
        assert_eq!(records[0].title, "");
        assert_eq!(records[0].visited_at, 1_700_000_002);
    }

    #[test]
    fn deduplicates_takeout_by_url_and_second_keeping_latest_title() {
        let json = r#"{
            "Browser History": [
                {
                    "title": "Later Subsecond Title",
                    "url": "https://news.example.com/story",
                    "time_usec": 1700000000900000
                },
                {
                    "title": "Earlier Subsecond Title",
                    "url": "https://news.example.com/story",
                    "time_usec": 1700000000100000
                },
                {
                    "title": "First Exact Tie",
                    "url": "https://docs.example.com/",
                    "time_usec": 1700000005000000
                },
                {
                    "title": "Second Exact Tie",
                    "url": "https://docs.example.com/",
                    "time_usec": 1700000005000000
                },
                {
                    "title": "Different Second",
                    "url": "https://docs.example.com/",
                    "time_usec": 1700000006000000
                }
            ]
        }"#;

        let records = parse_google_takeout_history(json).unwrap();
        assert_eq!(
            records,
            vec![
                HistoryRecord {
                    url: "https://news.example.com/story".into(),
                    title: "Later Subsecond Title".into(),
                    visited_at: 1_700_000_000,
                },
                HistoryRecord {
                    url: "https://docs.example.com/".into(),
                    title: "Second Exact Tie".into(),
                    visited_at: 1_700_000_005,
                },
                HistoryRecord {
                    url: "https://docs.example.com/".into(),
                    title: "Different Second".into(),
                    visited_at: 1_700_000_006,
                },
            ]
        );
    }

    #[test]
    fn rejects_malformed_takeout_json() {
        let err = parse_google_takeout_history(r#"{"Browser History": [broken"#).unwrap_err();
        assert!(matches!(err, ImportError::Json(_)));
    }

    #[test]
    fn parses_google_takeout_history_file_from_disk() {
        let root = temp_dir("takeout-file");
        let file = root.join("BrowserHistory.json");
        fs::write(
            &file,
            r#"{"Browser History":[{"title":"Saved","url":"https://example.org/","time_usec":1700000100000000}]}"#,
        )
        .unwrap();

        let records = parse_google_takeout_history_file(&file).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].url, "https://example.org/");
        assert_eq!(records[0].visited_at, 1_700_000_100);

        let missing = root.join("missing.json");
        assert!(matches!(
            parse_google_takeout_history_file(&missing),
            Err(ImportError::Io(_))
        ));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parses_ten_thousand_plus_takeout_entries_fast() {
        use std::fmt::Write as _;
        use std::time::Instant;

        const UNIQUE_ENTRIES: usize = 10_000;
        const DUPLICATE_ENTRIES: usize = 2_000;
        let mut payload = String::with_capacity(1_800_000);
        payload.push_str(r#"{"Browser History":["#);
        for i in 0..UNIQUE_ENTRIES {
            if i > 0 {
                payload.push(',');
            }
            let _ = write!(
                payload,
                r#"{{"title":"Page {i}","url":"https://site{}.example.com/p/{i}","time_usec":{}}}"#,
                i % 100,
                1_700_000_000_000_000_i64 + (i as i64) * 1_000_000
            );
        }
        for i in 0..DUPLICATE_ENTRIES {
            let _ = write!(
                payload,
                r#",{{"title":"Updated Page {i}","url":"https://site{}.example.com/p/{i}","time_usec":{}}}"#,
                i % 100,
                1_700_000_000_000_000_i64 + (i as i64) * 1_000_000 + 500_000
            );
        }
        payload.push_str("]}");

        let start = Instant::now();
        let records = parse_google_takeout_history(&payload).unwrap();
        let elapsed = start.elapsed();

        assert_eq!(records.len(), UNIQUE_ENTRIES);
        assert_eq!(records[0].title, "Updated Page 0");
        assert_eq!(records[DUPLICATE_ENTRIES - 1].title, "Updated Page 1999");
        assert_eq!(records[DUPLICATE_ENTRIES].title, "Page 2000");
        assert!(
            elapsed.as_millis() < 1_000,
            "expected 12,000 Takeout entries to parse in milliseconds, took {elapsed:?}"
        );
    }
}
