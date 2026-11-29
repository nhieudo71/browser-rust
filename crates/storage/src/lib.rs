//! SQLite persistence layer for BrowserRust (bookmarks, history, settings).

pub mod models;

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Row, params};
use thiserror::Error;

pub use models::{Bookmark, BrowserSettings, HistoryEntry, SearchEngineId};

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

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT OR IGNORE INTO settings (key, value) VALUES ('adblock_enabled', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('default_search_engine', 'duckduckgo');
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

    /// Reads the current browser settings from the `settings` table.
    pub fn get_settings(&self) -> Result<BrowserSettings, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT key, value FROM settings WHERE key IN ('adblock_enabled', 'default_search_engine')",
        )?;
        let mut settings = BrowserSettings::default();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            match key.as_str() {
                "adblock_enabled" => {
                    settings.adblock_enabled = match value.as_str() {
                        "true" => true,
                        "false" => false,
                        _ => return Err(StorageError::InvalidSetting { key, value }),
                    };
                }
                "default_search_engine" => {
                    settings.default_search_engine = SearchEngineId::from_str(&value)
                        .map_err(|_| StorageError::InvalidSetting { key, value })?;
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
                 WHERE type = 'table' AND name IN ('bookmarks', 'history', 'settings')",
                [],
                |row| row.get(0),
            )
            .expect("query tables");
        assert_eq!(table_count, 3);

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
            }
        );

        storage.set_adblock_enabled(false).unwrap();
        storage
            .set_default_search_engine(SearchEngineId::Brave)
            .unwrap();

        let updated = storage.get_settings().unwrap();
        assert_eq!(
            updated,
            BrowserSettings {
                adblock_enabled: false,
                default_search_engine: SearchEngineId::Brave,
            }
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
}
