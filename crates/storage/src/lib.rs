//! SQLite persistence layer for BrowserRust (bookmarks, history, settings).

pub mod models;

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Row, params};
use thiserror::Error;

pub use models::{
    Bookmark, BrowserSettings, DEFAULT_DOWNLOAD_THREADS, DEFAULT_MIN_IMAGE_BYTES,
    DEFAULT_TRANSLATE_TARGET_LANG, DownloadEntry, DownloadState, ExtensionKind, ExtensionRecord,
    HistoryEntry, MAX_DOWNLOAD_THREADS, MAX_MIN_IMAGE_BYTES, MIN_DOWNLOAD_THREADS,
    SUPPORTED_TRANSLATE_LANGS, SearchEngineId, clamp_download_threads, clamp_min_image_bytes,
    is_supported_translate_lang,
};

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS bookmarks (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    url        TEXT NOT NULL UNIQUE,
    title      TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS history (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    url        TEXT NOT NULL,
    title      TEXT NOT NULL,
    visited_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_visited_at
    ON history (visited_at DESC);

CREATE TABLE IF NOT EXISTS downloads (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    url            TEXT NOT NULL,
    filename       TEXT NOT NULL,
    save_path      TEXT NOT NULL,
    total_bytes    INTEGER NOT NULL DEFAULT 0,
    received_bytes INTEGER NOT NULL DEFAULT 0,
    state          TEXT NOT NULL,
    started_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_downloads_started_at
    ON downloads (id DESC);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT OR IGNORE INTO settings (key, value) VALUES ('adblock_enabled', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('default_search_engine', 'duckduckgo');
INSERT OR IGNORE INTO settings (key, value) VALUES ('filters_last_updated', '');
INSERT OR IGNORE INTO settings (key, value) VALUES ('filters_rule_count', '0');
INSERT OR IGNORE INTO settings (key, value) VALUES ('download_threads', '8');
INSERT OR IGNORE INTO settings (key, value) VALUES ('min_image_bytes', '4096');
INSERT OR IGNORE INTO settings (key, value) VALUES ('unlock_copy_default', 'false');
INSERT OR IGNORE INTO settings (key, value) VALUES ('floating_video_button', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('translate_target_lang', 'vi');

CREATE TABLE IF NOT EXISTS extensions (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    version      TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL,
    source_path  TEXT NOT NULL,
    enabled      INTEGER NOT NULL DEFAULT 1,
    has_popup    INTEGER NOT NULL DEFAULT 0,
    installed_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS extension_storage (
    extension_id TEXT NOT NULL,
    key          TEXT NOT NULL,
    value_json   TEXT NOT NULL,
    PRIMARY KEY (extension_id, key),
    FOREIGN KEY (extension_id) REFERENCES extensions(id) ON DELETE CASCADE
);
"#;

/// Errors returned by the `storage` crate.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Storage mutex poisoned")]
    LockPoisoned,
    #[error("Invalid setting value for `{key}`: {value}")]
    InvalidSetting { key: String, value: String },
}

/// Thread-safe SQLite persistence store for bookmarks, history, and settings.
pub struct Storage {
    conn: Mutex<Connection>,
}

impl Storage {
    /// Returns the default database path (`%LOCALAPPDATA%\BrowserRust\browser.db`,
    /// falling back to `./browser.db` if `LOCALAPPDATA` is unset).
    pub fn default_db_path() -> PathBuf {
        match std::env::var_os("LOCALAPPDATA") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("BrowserRust").join("browser.db"),
            _ => PathBuf::from("browser.db"),
        }
    }

    /// Opens (or creates) a SQLite database at `path`, creating parent directories
    /// if needed, enabling WAL mode, and initializing the schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Opens an in-memory SQLite database with the schema initialized.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, StorageError> {
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.conn.lock().map_err(|_| StorageError::LockPoisoned)
    }

    fn now_unix_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn map_bookmark(row: &Row<'_>) -> rusqlite::Result<Bookmark> {
        Ok(Bookmark {
            id: row.get(0)?,
            url: row.get(1)?,
            title: row.get(2)?,
            created_at: row.get(3)?,
        })
    }

    fn map_history_entry(row: &Row<'_>) -> rusqlite::Result<HistoryEntry> {
        Ok(HistoryEntry {
            id: row.get(0)?,
            url: row.get(1)?,
            title: row.get(2)?,
            visited_at: row.get(3)?,
        })
    }

    fn map_download_entry(row: &Row<'_>) -> rusqlite::Result<DownloadEntry> {
        let state_raw: String = row.get(6)?;
        let state = DownloadState::from_str(&state_raw).unwrap_or(DownloadState::Interrupted);
        Ok(DownloadEntry {
            id: row.get(0)?,
            url: row.get(1)?,
            filename: row.get(2)?,
            save_path: row.get(3)?,
            total_bytes: row.get(4)?,
            received_bytes: row.get(5)?,
            state,
            started_at: row.get(7)?,
        })
    }

    /// Adds a bookmark for `url` and `title`, updating `title` if `url` already exists.
    pub fn add_bookmark(&self, url: &str, title: &str) -> Result<Bookmark, StorageError> {
        let conn = self.lock_conn()?;
        let now = Self::now_unix_secs();
        let bookmark = conn.query_row(
            "INSERT INTO bookmarks (url, title, created_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(url) DO UPDATE SET title = excluded.title
             RETURNING id, url, title, created_at",
            params![url, title, now],
            Self::map_bookmark,
        )?;
        Ok(bookmark)
    }

    /// Removes a bookmark by URL, returning `true` if a row was deleted.
    pub fn remove_bookmark(&self, url: &str) -> Result<bool, StorageError> {
        self.remove_bookmark_by_url(url)
    }

    /// Removes a bookmark by URL, returning `true` if a row was deleted.
    pub fn remove_bookmark_by_url(&self, url: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM bookmarks WHERE url = ?1", params![url])?;
        Ok(affected > 0)
    }

    /// Removes a bookmark by row ID, returning `true` if a row was deleted.
    pub fn remove_bookmark_by_id(&self, id: i64) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM bookmarks WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Lists all bookmarks ordered newest first.
    pub fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, url, title, created_at
             FROM bookmarks
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], Self::map_bookmark)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Returns `true` if `url` is currently bookmarked.
    pub fn is_bookmarked(&self, url: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bookmarks WHERE url = ?1)",
            params![url],
            |row| row.get(0),
        )?;
        Ok(exists)
    }

    /// Records a page visit in browsing history.
    pub fn record_visit(&self, url: &str, title: &str) -> Result<(), StorageError> {
        self.record_history(url, title)
    }

    /// Records a page visit in browsing history.
    pub fn record_history(&self, url: &str, title: &str) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        let now = Self::now_unix_secs();
        conn.execute(
            "INSERT INTO history (url, title, visited_at) VALUES (?1, ?2, ?3)",
            params![url, title, now],
        )?;
        Ok(())
    }

    /// Lists the most recent history entries up to `limit`.
    pub fn list_recent_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StorageError> {
        self.list_history(None, limit)
    }

    /// Searches history entries whose URL or title contains `query` (case-insensitive).
    pub fn search_history(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        self.list_history(Some(query), limit)
    }

    /// Lists history entries ordered newest first, optionally filtered by `query`.
    pub fn list_history(
        &self,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock_conn()?;

        match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(q) => {
                let pattern = format!("%{}%", escape_like_pattern(q));
                let mut stmt = conn.prepare(
                    "SELECT id, url, title, visited_at
                     FROM history
                     WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
                     ORDER BY visited_at DESC, id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![pattern, limit_i64], Self::map_history_entry)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, url, title, visited_at
                     FROM history
                     ORDER BY visited_at DESC, id DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![limit_i64], Self::map_history_entry)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
            }
        }
    }

    /// Deletes all browsing history entries.
    pub fn clear_history(&self) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM history", [])?;
        Ok(())
    }

    /// Inserts a new download record in `InProgress` state and returns it.
    pub fn create_download(
        &self,
        url: &str,
        filename: &str,
        save_path: &str,
        total_bytes: i64,
    ) -> Result<DownloadEntry, StorageError> {
        let conn = self.lock_conn()?;
        let started_at = Self::now_unix_secs().to_string();
        let entry = conn.query_row(
            "INSERT INTO downloads (url, filename, save_path, total_bytes, received_bytes, state, started_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)
             RETURNING id, url, filename, save_path, total_bytes, received_bytes, state, started_at",
            params![
                url,
                filename,
                save_path,
                total_bytes,
                DownloadState::InProgress.as_str(),
                started_at
            ],
            Self::map_download_entry,
        )?;
        Ok(entry)
    }

    /// Updates progress, total bytes, and state for an existing download record.
    pub fn update_download_progress(
        &self,
        id: i64,
        received_bytes: i64,
        total_bytes: i64,
        state: DownloadState,
    ) -> Result<DownloadEntry, StorageError> {
        let conn = self.lock_conn()?;
        let entry = conn.query_row(
            "UPDATE downloads
             SET received_bytes = ?2, total_bytes = ?3, state = ?4
             WHERE id = ?1
             RETURNING id, url, filename, save_path, total_bytes, received_bytes, state, started_at",
            params![id, received_bytes, total_bytes, state.as_str()],
            Self::map_download_entry,
        )?;
        Ok(entry)
    }

    /// Updates `filename` and `save_path` for an existing download record (e.g. after HLS remux).
    pub fn update_download_path(
        &self,
        id: i64,
        filename: &str,
        save_path: &str,
    ) -> Result<DownloadEntry, StorageError> {
        let conn = self.lock_conn()?;
        let entry = conn.query_row(
            "UPDATE downloads
             SET filename = ?2, save_path = ?3
             WHERE id = ?1
             RETURNING id, url, filename, save_path, total_bytes, received_bytes, state, started_at",
            params![id, filename, save_path],
            Self::map_download_entry,
        )?;
        Ok(entry)
    }

    /// Lists download entries ordered newest first up to `limit`.
    pub fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadEntry>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, url, filename, save_path, total_bytes, received_bytes, state, started_at
             FROM downloads
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit_i64], Self::map_download_entry)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Fetches a single download entry by `id`.
    pub fn get_download(&self, id: i64) -> Result<Option<DownloadEntry>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, url, filename, save_path, total_bytes, received_bytes, state, started_at
             FROM downloads
             WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map(params![id], Self::map_download_entry)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Deletes all finished/interrupted/cancelled download records, keeping active and paused ones.
    pub fn clear_downloads(&self) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM downloads WHERE state NOT IN (?1, ?2)",
            params![
                DownloadState::InProgress.as_str(),
                DownloadState::Paused.as_str()
            ],
        )?;
        Ok(())
    }

    /// Reads the current browser settings from the `settings` table.
    pub fn get_settings(&self) -> Result<BrowserSettings, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT key, value FROM settings WHERE key IN (
                'adblock_enabled',
                'default_search_engine',
                'filters_last_updated',
                'filters_rule_count',
                'download_threads',
                'min_image_bytes',
                'unlock_copy_default',
                'floating_video_button',
                'translate_target_lang'
            )",
        )?;
        let mut settings = BrowserSettings::default();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            match key.as_str() {
                "adblock_enabled" => {
                    settings.adblock_enabled = parse_bool_setting(&key, &value)?;
                }
                "default_search_engine" => {
                    settings.default_search_engine = SearchEngineId::from_str(&value)
                        .map_err(|_| StorageError::InvalidSetting { key, value })?;
                }
                "filters_last_updated" => {
                    let trimmed = value.trim();
                    settings.filters_last_updated = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_string())
                    };
                }
                "filters_rule_count" => {
                    settings.filters_rule_count = value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| StorageError::InvalidSetting { key, value })?;
                }
                "download_threads" => {
                    let parsed = value
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| StorageError::InvalidSetting { key, value })?;
                    let clamped_u8 = parsed.min(u8::MAX as u64) as u8;
                    settings.download_threads = clamp_download_threads(clamped_u8);
                }
                "min_image_bytes" => {
                    let parsed = value
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| StorageError::InvalidSetting { key, value })?;
                    settings.min_image_bytes = clamp_min_image_bytes(parsed);
                }
                "unlock_copy_default" => {
                    settings.unlock_copy_default = parse_bool_setting(&key, &value)?;
                }
                "floating_video_button" => {
                    settings.floating_video_button = parse_bool_setting(&key, &value)?;
                }
                "translate_target_lang" => {
                    let trimmed = value.trim();
                    if is_supported_translate_lang(trimmed) {
                        settings.translate_target_lang = trimmed.to_string();
                    } else {
                        return Err(StorageError::InvalidSetting { key, value });
                    }
                }
                _ => {}
            }
        }
        Ok(settings)
    }

    /// Persists the global adblock enabled flag.
    pub fn set_adblock_enabled(&self, enabled: bool) -> Result<(), StorageError> {
        let value = if enabled { "true" } else { "false" };
        self.upsert_setting("adblock_enabled", value)
    }

    /// Persists the default search engine.
    pub fn set_default_search_engine(&self, engine: SearchEngineId) -> Result<(), StorageError> {
        self.upsert_setting("default_search_engine", engine.as_str())
    }

    /// Persists the default multi-thread download concurrency, clamped to `1..=16`.
    pub fn set_download_threads(&self, threads: u8) -> Result<(), StorageError> {
        let clamped = clamp_download_threads(threads);
        self.upsert_setting("download_threads", &clamped.to_string())
    }

    /// Persists the minimum image size filter in bytes, clamped to `0..=10_485_760`.
    pub fn set_min_image_bytes(&self, bytes: u64) -> Result<(), StorageError> {
        let clamped = clamp_min_image_bytes(bytes);
        self.upsert_setting("min_image_bytes", &clamped.to_string())
    }

    /// Persists whether new tabs enable Unlock Copy by default.
    pub fn set_unlock_copy_default(&self, enabled: bool) -> Result<(), StorageError> {
        let value = if enabled { "true" } else { "false" };
        self.upsert_setting("unlock_copy_default", value)
    }

    /// Persists whether hovering `<video>` shows the Floating Video Download Button.
    pub fn set_floating_video_button(&self, enabled: bool) -> Result<(), StorageError> {
        let value = if enabled { "true" } else { "false" };
        self.upsert_setting("floating_video_button", value)
    }

    /// Persists the target language for native context-menu translation after allowlist validation.
    pub fn set_translate_target_lang(&self, lang: &str) -> Result<(), StorageError> {
        let trimmed = lang.trim();
        if !is_supported_translate_lang(trimmed) {
            return Err(StorageError::InvalidSetting {
                key: "translate_target_lang".to_string(),
                value: lang.to_string(),
            });
        }
        self.upsert_setting("translate_target_lang", trimmed)
    }

    /// Persists filter list metadata (`filters_last_updated` and `filters_rule_count`).
    pub fn set_filter_metadata(
        &self,
        last_updated: Option<&str>,
        rule_count: usize,
    ) -> Result<(), StorageError> {
        self.upsert_setting("filters_last_updated", last_updated.unwrap_or(""))?;
        self.upsert_setting("filters_rule_count", &rule_count.to_string())
    }

    fn upsert_setting(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO settings (key, value)
             VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    fn map_extension_record(row: &Row<'_>) -> rusqlite::Result<ExtensionRecord> {
        let kind_raw: String = row.get(4)?;
        let kind = ExtensionKind::from_str(&kind_raw).unwrap_or(ExtensionKind::Mv3Unpacked);
        let enabled_int: i64 = row.get(6)?;
        let has_popup_int: i64 = row.get(7)?;
        Ok(ExtensionRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            version: row.get(2)?,
            description: row.get(3)?,
            kind,
            source_path: row.get(5)?,
            enabled: enabled_int != 0,
            has_popup: has_popup_int != 0,
            installed_at: row.get(8)?,
        })
    }

    /// Inserts or updates an extension record in SQLite and returns the stored row.
    pub fn upsert_extension(&self, record: &ExtensionRecord) -> Result<ExtensionRecord, StorageError> {
        let conn = self.lock_conn()?;
        let installed_at = if record.installed_at > 0 {
            record.installed_at
        } else {
            Self::now_unix_secs()
        };
        let stored = conn.query_row(
            "INSERT INTO extensions (id, name, version, description, kind, source_path, enabled, has_popup, installed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                version = excluded.version,
                description = excluded.description,
                kind = excluded.kind,
                source_path = excluded.source_path,
                enabled = excluded.enabled,
                has_popup = excluded.has_popup
             RETURNING id, name, version, description, kind, source_path, enabled, has_popup, installed_at",
            params![
                record.id,
                record.name,
                record.version,
                record.description,
                record.kind.as_str(),
                record.source_path,
                i64::from(record.enabled),
                i64::from(record.has_popup),
                installed_at,
            ],
            Self::map_extension_record,
        )?;
        Ok(stored)
    }

    /// Lists all installed extensions ordered newest first.
    pub fn list_extensions(&self) -> Result<Vec<ExtensionRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, version, description, kind, source_path, enabled, has_popup, installed_at
             FROM extensions
             ORDER BY installed_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], Self::map_extension_record)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Updates the enabled flag for an extension. Returns `true` if a row was updated.
    pub fn set_extension_enabled(&self, id: &str, enabled: bool) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE extensions SET enabled = ?2 WHERE id = ?1",
            params![id, i64::from(enabled)],
        )?;
        Ok(affected > 0)
    }

    /// Removes an extension and its cascaded `extension_storage` rows.
    pub fn remove_extension(&self, id: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM extensions WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Reads keys from `extension_storage` for `extension_id`. If `keys` is `None`, returns all keys.
    pub fn get_extension_storage(
        &self,
        extension_id: &str,
        keys: Option<&[String]>,
    ) -> Result<serde_json::Map<String, serde_json::Value>, StorageError> {
        let conn = self.lock_conn()?;
        let mut out = serde_json::Map::new();
        match keys {
            Some(filter_keys) => {
                let mut stmt = conn.prepare(
                    "SELECT value_json FROM extension_storage WHERE extension_id = ?1 AND key = ?2",
                )?;
                for key in filter_keys {
                    let mut rows = stmt.query(params![extension_id, key])?;
                    if let Some(row) = rows.next()? {
                        let raw: String = row.get(0)?;
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                            out.insert(key.clone(), val);
                        }
                    }
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT key, value_json FROM extension_storage WHERE extension_id = ?1",
                )?;
                let mut rows = stmt.query(params![extension_id])?;
                while let Some(row) = rows.next()? {
                    let key: String = row.get(0)?;
                    let raw: String = row.get(1)?;
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                        out.insert(key, val);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Upserts key-value pairs into `extension_storage` for `extension_id`.
    pub fn set_extension_storage(
        &self,
        extension_id: &str,
        items: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), StorageError> {
        if items.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO extension_storage (extension_id, key, value_json)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(extension_id, key) DO UPDATE SET value_json = excluded.value_json",
            )?;
            for (key, value) in items {
                let raw = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
                stmt.execute(params![extension_id, key, raw])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

fn parse_bool_setting(key: &str, value: &str) -> Result<bool, StorageError> {
    match value.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(StorageError::InvalidSetting {
            key: key.to_string(),
            value: value.to_string(),
        }),
    }
}

fn escape_like_pattern(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDb {
        dir: PathBuf,
        db_path: PathBuf,
    }

    impl TempDb {
        fn new(name: &str) -> Self {
            let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "browser_rust_storage_test_{}_{}_{}",
                std::process::id(),
                n,
                name
            ));
            let db_path = dir.join("nested").join("browser.db");
            Self { dir, db_path }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn schema_auto_creation_and_wal_mode() {
        let temp = TempDb::new("schema_wal");
        let storage = Storage::open(&temp.db_path).expect("open temp db");

        let conn = storage.lock_conn().expect("lock conn");
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("query journal_mode");
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        let table_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name IN ('bookmarks', 'history', 'downloads', 'settings')",
                [],
                |row| row.get(0),
            )
            .expect("query tables");
        assert_eq!(table_count, 4);

        let index_exists: bool = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM sqlite_master
                    WHERE type = 'index' AND name = 'idx_history_visited_at'
                )",
                [],
                |row| row.get(0),
            )
            .expect("query index");
        assert!(index_exists);
    }

    #[test]
    fn bookmark_crud_and_uniqueness() {
        let storage = Storage::open_in_memory().expect("in-memory db");

        assert!(!storage.is_bookmarked("https://example.com").unwrap());
        assert!(storage.list_bookmarks().unwrap().is_empty());

        let b1 = storage
            .add_bookmark("https://example.com", "Example")
            .expect("add b1");
        assert_eq!(b1.url, "https://example.com");
        assert_eq!(b1.title, "Example");
        assert!(storage.is_bookmarked("https://example.com").unwrap());

        // Re-adding the same URL updates title rather than duplicating.
        let b1_updated = storage
            .add_bookmark("https://example.com", "Example Updated")
            .expect("update b1");
        assert_eq!(b1_updated.id, b1.id);
        assert_eq!(b1_updated.title, "Example Updated");

        let b2 = storage
            .add_bookmark("https://rust-lang.org", "Rust")
            .expect("add b2");

        let list = storage.list_bookmarks().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, b2.id);
        assert_eq!(list[1].id, b1.id);

        assert!(storage.remove_bookmark("https://example.com").unwrap());
        assert!(!storage.remove_bookmark("https://example.com").unwrap());
        assert!(!storage.is_bookmarked("https://example.com").unwrap());

        assert!(storage.remove_bookmark_by_id(b2.id).unwrap());
        assert!(!storage.remove_bookmark_by_id(b2.id).unwrap());
        assert!(storage.list_bookmarks().unwrap().is_empty());
    }

    #[test]
    fn history_record_order_search_and_clear() {
        let storage = Storage::open_in_memory().expect("in-memory db");

        storage
            .record_visit("https://duckduckgo.com", "DuckDuckGo")
            .unwrap();
        storage
            .record_visit("https://doc.rust-lang.org/book/", "The Rust Book")
            .unwrap();
        storage
            .record_visit("https://example.com/100%_test", "100% Real_Test")
            .unwrap();

        let recent = storage.list_recent_history(2).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].url, "https://example.com/100%_test");
        assert_eq!(recent[1].url, "https://doc.rust-lang.org/book/");

        let rust_hits = storage.search_history("rust", 10).unwrap();
        assert_eq!(rust_hits.len(), 1);
        assert_eq!(rust_hits[0].title, "The Rust Book");

        // Verify LIKE wildcards `%` and `_` are escaped properly.
        let wildcard_hits = storage.search_history("100%_test", 10).unwrap();
        assert_eq!(wildcard_hits.len(), 1);
        assert_eq!(wildcard_hits[0].url, "https://example.com/100%_test");

        let empty_query = storage.list_history(Some("   "), 10).unwrap();
        assert_eq!(empty_query.len(), 3);

        assert!(storage.list_recent_history(0).unwrap().is_empty());

        storage.clear_history().unwrap();
        assert!(storage.list_recent_history(10).unwrap().is_empty());
    }

    #[test]
    fn settings_defaults_and_updates() {
        let storage = Storage::open_in_memory().expect("in-memory db");

        let defaults = storage.get_settings().unwrap();
        assert_eq!(
            defaults,
            BrowserSettings {
                adblock_enabled: true,
                default_search_engine: SearchEngineId::DuckDuckGo,
                filters_last_updated: None,
                filters_rule_count: 0,
                download_threads: 8,
                min_image_bytes: 4096,
                unlock_copy_default: false,
                floating_video_button: true,
                translate_target_lang: "vi".to_string(),
            }
        );

        storage.set_adblock_enabled(false).unwrap();
        storage
            .set_default_search_engine(SearchEngineId::Brave)
            .unwrap();
        storage.set_download_threads(12).unwrap();
        storage.set_min_image_bytes(32_768).unwrap();
        storage.set_unlock_copy_default(true).unwrap();
        storage.set_floating_video_button(false).unwrap();
        storage.set_translate_target_lang("ja").unwrap();

        let updated = storage.get_settings().unwrap();
        assert_eq!(
            updated,
            BrowserSettings {
                adblock_enabled: false,
                default_search_engine: SearchEngineId::Brave,
                filters_last_updated: None,
                filters_rule_count: 0,
                download_threads: 12,
                min_image_bytes: 32_768,
                unlock_copy_default: true,
                floating_video_button: false,
                translate_target_lang: "ja".to_string(),
            }
        );
    }

    #[test]
    fn v3_settings_persistence_and_bounds_clamping() {
        let temp = TempDb::new("v3_settings_clamp");
        {
            let storage = Storage::open(&temp.db_path).expect("open db");

            // Out-of-range low download_threads: 0 -> 1
            storage.set_download_threads(0).unwrap();
            assert_eq!(storage.get_settings().unwrap().download_threads, 1);

            // Out-of-range high download_threads: 99 -> 16
            storage.set_download_threads(99).unwrap();
            assert_eq!(storage.get_settings().unwrap().download_threads, 16);

            // Out-of-range high min_image_bytes (> 10 MiB): clamped to 10_485_760
            storage.set_min_image_bytes(99_999_999).unwrap();
            assert_eq!(storage.get_settings().unwrap().min_image_bytes, 10_485_760);

            // Zero min_image_bytes allowed (disables filtering)
            storage.set_min_image_bytes(0).unwrap();
            assert_eq!(storage.get_settings().unwrap().min_image_bytes, 0);

            // Persist all 5 v3 settings
            storage.set_download_threads(6).unwrap();
            storage.set_min_image_bytes(16 * 1024).unwrap();
            storage.set_unlock_copy_default(true).unwrap();
            storage.set_floating_video_button(false).unwrap();
            storage.set_translate_target_lang("ko").unwrap();
        }

        // Reopen DB and verify all 5 v3 settings persist
        let reopened = Storage::open(&temp.db_path).expect("reopen db");
        let loaded = reopened.get_settings().unwrap();
        assert_eq!(loaded.download_threads, 6);
        assert_eq!(loaded.min_image_bytes, 16_384);
        assert!(loaded.unlock_copy_default);
        assert!(!loaded.floating_video_button);
        assert_eq!(loaded.translate_target_lang, "ko");
    }

    #[test]
    fn translate_target_lang_allowlist_and_persistence() {
        assert!(is_supported_translate_lang("vi"));
        assert!(is_supported_translate_lang("en"));
        assert!(is_supported_translate_lang("zh-CN"));
        assert!(!is_supported_translate_lang("xx"));
        assert!(!is_supported_translate_lang(""));
        assert!(!is_supported_translate_lang("vi; DROP TABLE settings;"));

        let temp = TempDb::new("translate_lang");
        {
            let storage = Storage::open(&temp.db_path).expect("open db");
            assert_eq!(storage.get_settings().unwrap().translate_target_lang, "vi");

            assert!(storage.set_translate_target_lang("invalid").is_err());
            assert!(storage.set_translate_target_lang("zh-CN").is_ok());
        }

        let reopened = Storage::open(&temp.db_path).expect("reopen db");
        assert_eq!(
            reopened.get_settings().unwrap().translate_target_lang,
            "zh-CN"
        );
    }

    #[test]
    fn persistence_across_reopen() {
        let temp = TempDb::new("reopen");

        {
            let storage = Storage::open(&temp.db_path).expect("initial open");
            storage
                .add_bookmark("https://example.com", "Example")
                .unwrap();
            storage
                .record_visit("https://rust-lang.org", "Rust")
                .unwrap();
            storage.set_adblock_enabled(false).unwrap();
            storage
                .set_default_search_engine(SearchEngineId::Google)
                .unwrap();
        }

        let reopened = Storage::open(&temp.db_path).expect("reopen");
        let bookmarks = reopened.list_bookmarks().unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].url, "https://example.com");
        assert_eq!(bookmarks[0].title, "Example");

        let history = reopened.list_recent_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].url, "https://rust-lang.org");

        let settings = reopened.get_settings().unwrap();
        assert!(!settings.adblock_enabled);
        assert_eq!(settings.default_search_engine, SearchEngineId::Google);
    }

    #[test]
    fn downloads_crud_progress_and_clear_completed_only() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        assert!(storage.list_downloads(10).unwrap().is_empty());

        let d1 = storage
            .create_download(
                "https://example.com/archive.zip",
                "archive.zip",
                "C:\\Users\\Test\\Downloads\\archive.zip",
                1000,
            )
            .expect("create d1");
        assert_eq!(d1.state, DownloadState::InProgress);
        assert_eq!(d1.received_bytes, 0);
        assert_eq!(d1.total_bytes, 1000);

        let d1_prog = storage
            .update_download_progress(d1.id, 500, 1000, DownloadState::InProgress)
            .expect("update d1 progress");
        assert_eq!(d1_prog.received_bytes, 500);

        let d1_done = storage
            .update_download_progress(d1.id, 1000, 1000, DownloadState::Completed)
            .expect("complete d1");
        assert_eq!(d1_done.state, DownloadState::Completed);

        let d2 = storage
            .create_download(
                "https://example.com/active.iso",
                "active.iso",
                "C:\\Users\\Test\\Downloads\\active.iso",
                2048,
            )
            .expect("create d2");

        let fetched = storage.get_download(d1.id).unwrap().expect("get d1");
        assert_eq!(fetched.filename, "archive.zip");
        assert_eq!(fetched.state, DownloadState::Completed);
        assert!(storage.get_download(99999).unwrap().is_none());

        let list = storage.list_downloads(10).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, d2.id);
        assert_eq!(list[1].id, d1.id);
        assert!(storage.list_downloads(0).unwrap().is_empty());

        // Clear removes non-in-progress/paused entries, keeping active & paused downloads.
        let d3 = storage
            .create_download(
                "https://example.com/paused.mp4",
                "paused.mp4",
                "C:\\Users\\Test\\Downloads\\paused.mp4",
                4096,
            )
            .expect("create d3");
        let d3_paused = storage
            .update_download_progress(d3.id, 1024, 4096, DownloadState::Paused)
            .expect("pause d3");
        assert_eq!(d3_paused.state, DownloadState::Paused);

        storage.clear_downloads().unwrap();
        let remaining = storage.list_downloads(10).unwrap();
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].id, d3.id);
        assert_eq!(remaining[0].state, DownloadState::Paused);
        assert_eq!(remaining[1].id, d2.id);
    }

    #[test]
    fn filter_metadata_persists_in_settings() {
        let temp = TempDb::new("filter_metadata");
        {
            let storage = Storage::open(&temp.db_path).expect("open db");
            let initial = storage.get_settings().expect("get initial settings");
            assert_eq!(initial.filters_last_updated, None);
            assert_eq!(initial.filters_rule_count, 0);

            storage
                .set_filter_metadata(Some("2026-11-29 12:00:00 UTC"), 75432)
                .expect("set filter metadata");
        }

        let reopened = Storage::open(&temp.db_path).expect("reopen db");
        let reloaded = reopened.get_settings().expect("get reloaded settings");
        assert_eq!(
            reloaded.filters_last_updated.as_deref(),
            Some("2026-11-29 12:00:00 UTC")
        );
        assert_eq!(reloaded.filters_rule_count, 75432);
    }

    #[test]
    fn extensions_and_extension_storage_crud() {
        let temp = TempDb::new("extensions_crud");
        let storage = Storage::open(&temp.db_path).expect("open db");

        let rec = ExtensionRecord {
            id: "mv3_abc".to_string(),
            name: "Sample Ext".to_string(),
            version: "1.0.0".to_string(),
            description: "Test ext".to_string(),
            kind: ExtensionKind::Mv3Unpacked,
            source_path: "C:\\ext\\sample".to_string(),
            enabled: true,
            has_popup: true,
            installed_at: 0,
        };
        let stored = storage.upsert_extension(&rec).expect("upsert ext");
        assert!(stored.installed_at > 0);
        assert!(stored.enabled);

        let list = storage.list_extensions().expect("list ext");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "mv3_abc");

        assert!(storage.set_extension_enabled("mv3_abc", false).unwrap());
        let list_after = storage.list_extensions().unwrap();
        assert!(!list_after[0].enabled);

        let mut items = serde_json::Map::new();
        items.insert("theme".to_string(), serde_json::json!("dark"));
        items.insert("count".to_string(), serde_json::json!(42));
        storage.set_extension_storage("mv3_abc", &items).unwrap();

        let all = storage.get_extension_storage("mv3_abc", None).unwrap();
        assert_eq!(all.get("theme"), Some(&serde_json::json!("dark")));
        assert_eq!(all.get("count"), Some(&serde_json::json!(42)));

        let subset = storage
            .get_extension_storage("mv3_abc", Some(&["count".to_string()]))
            .unwrap();
        assert_eq!(subset.len(), 1);
        assert_eq!(subset.get("count"), Some(&serde_json::json!(42)));

        assert!(storage.remove_extension("mv3_abc").unwrap());
        assert!(storage.list_extensions().unwrap().is_empty());
        assert!(storage.get_extension_storage("mv3_abc", None).unwrap().is_empty());
    }
}
