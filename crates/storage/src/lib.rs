//! SQLite persistence layer for BrowserRust (bookmarks, history, settings, DPAPI BYOK AI).

pub mod crypto;
pub mod models;

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};
use thiserror::Error;

pub use models::{
    AiConversationRecord, AiMessageRecord, AiProviderPublicConfig, AiProviderSecretConfig,
    Bookmark, BrowserSettings, DEFAULT_AI_PROVIDER, DEFAULT_DOWNLOAD_THREADS,
    DEFAULT_LOCAL_API_PORT, DEFAULT_MIN_IMAGE_BYTES, DEFAULT_PROFILE_COLOR, DEFAULT_PROFILE_ID,
    DEFAULT_TAB_LAYOUT, DEFAULT_TRANSLATE_TARGET_LANG, DownloadEntry, DownloadState,
    ExtensionKind, ExtensionRecord, HistoryEntry, ImportCounts, ImportedBookmark,
    ImportedHistoryEntry, MAX_DOWNLOAD_THREADS, MAX_LOCAL_API_PORT, MAX_MIN_IMAGE_BYTES,
    MAX_SESSION_TABS, MIN_DOWNLOAD_THREADS, MIN_LOCAL_API_PORT, NewProfileInput, ProfileGroup,
    ProfileRecord, ProxyPublicRecord, ProxySecretRecord, SUPPORTED_AI_PROVIDERS,
    SUPPORTED_TAB_LAYOUTS, SUPPORTED_TRANSLATE_LANGS, SearchEngineId, SessionTab,
    SyncAccountPublic, SyncAccountSecret, SyncTombstone, UpdateProfileInput,
    UpsertSyncAccountInput, clamp_download_threads, clamp_local_api_port, clamp_min_image_bytes,
    default_ai_provider_base_url, is_supported_ai_provider, is_supported_tab_layout,
    is_supported_translate_lang, mask_secret_key,
};

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS bookmarks (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    url        TEXT NOT NULL,
    title      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    profile_id TEXT NOT NULL DEFAULT 'default',
    UNIQUE(profile_id, url)
);

CREATE TABLE IF NOT EXISTS history (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    url        TEXT NOT NULL,
    title      TEXT NOT NULL,
    visited_at INTEGER NOT NULL,
    profile_id TEXT NOT NULL DEFAULT 'default'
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
INSERT OR IGNORE INTO settings (key, value) VALUES ('active_ai_provider', 'gemini');
INSERT OR IGNORE INTO settings (key, value) VALUES ('restore_session_on_startup', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('tab_layout', 'vertical');
INSERT OR IGNORE INTO settings (key, value) VALUES ('google_client_id', '');
INSERT OR IGNORE INTO settings (key, value) VALUES ('local_api_enabled', 'false');
INSERT OR IGNORE INTO settings (key, value) VALUES ('local_api_port', '19845');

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

CREATE TABLE IF NOT EXISTS ai_providers (
    provider       TEXT PRIMARY KEY,
    base_url       TEXT NOT NULL,
    api_key_enc    BLOB,
    selected_model TEXT NOT NULL DEFAULT '',
    updated_at     TEXT NOT NULL
);

UPDATE ai_providers
SET base_url = 'https://apihub.agnes-ai.com/v1'
WHERE provider = 'agnes' AND base_url = 'https://api.agnes.ai/v1';

CREATE TABLE IF NOT EXISTS ai_conversations (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL,
    provider   TEXT NOT NULL,
    model      TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ai_conversations_updated_at
    ON ai_conversations (updated_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS ai_messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id INTEGER NOT NULL,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    FOREIGN KEY (conversation_id) REFERENCES ai_conversations(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_ai_messages_conversation_id
    ON ai_messages (conversation_id, id ASC);

CREATE TABLE IF NOT EXISTS session_tabs (
    profile_id TEXT NOT NULL DEFAULT 'default',
    position   INTEGER NOT NULL,
    url        TEXT NOT NULL,
    title      TEXT NOT NULL DEFAULT '',
    pinned     INTEGER NOT NULL DEFAULT 0,
    is_active  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_id, position)
);

CREATE TABLE IF NOT EXISTS profile_groups (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    color      TEXT NOT NULL DEFAULT '#6366f1',
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS proxies (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    scheme          TEXT NOT NULL,
    host            TEXT NOT NULL,
    port            INTEGER NOT NULL,
    username        TEXT NOT NULL DEFAULT '',
    password_enc    BLOB,
    last_ip         TEXT NOT NULL DEFAULT '',
    last_country    TEXT NOT NULL DEFAULT '',
    last_timezone   TEXT NOT NULL DEFAULT '',
    last_latency_ms INTEGER,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS profiles (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    group_id         TEXT,
    tags_json        TEXT NOT NULL DEFAULT '[]',
    color            TEXT NOT NULL DEFAULT '#6366f1',
    notes            TEXT NOT NULL DEFAULT '',
    proxy_id         TEXT,
    fingerprint_seed INTEGER NOT NULL,
    fingerprint_json TEXT NOT NULL DEFAULT '{}',
    sync_enabled     INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL,
    last_opened_at   INTEGER,
    FOREIGN KEY (group_id) REFERENCES profile_groups(id) ON DELETE SET NULL,
    FOREIGN KEY (proxy_id) REFERENCES proxies(id) ON DELETE SET NULL
);

INSERT OR IGNORE INTO profiles (
    id, name, color, fingerprint_seed, created_at, updated_at
) VALUES (
    'default', 'Default', '#3b82f6', 0,
    CAST(strftime('%s', 'now') AS INTEGER),
    CAST(strftime('%s', 'now') AS INTEGER)
);

CREATE TABLE IF NOT EXISTS sync_accounts (
    provider          TEXT PRIMARY KEY,
    email             TEXT NOT NULL,
    display_name      TEXT NOT NULL DEFAULT '',
    avatar_url        TEXT NOT NULL DEFAULT '',
    refresh_token_enc BLOB,
    access_token_enc  BLOB,
    expires_at        INTEGER NOT NULL DEFAULT 0,
    passphrase_salt   BLOB,
    last_sync_at      INTEGER NOT NULL DEFAULT 0,
    updated_at        INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_tombstones (
    entity_type TEXT NOT NULL,
    entity_key  TEXT NOT NULL,
    profile_id  TEXT NOT NULL DEFAULT 'default',
    deleted_at  INTEGER NOT NULL,
    PRIMARY KEY (entity_type, entity_key, profile_id)
);

CREATE TABLE IF NOT EXISTS api_tokens (
    id         TEXT PRIMARY KEY,
    token_enc  BLOB NOT NULL,
    created_at INTEGER NOT NULL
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
    #[error("Invalid profile import URL: {0}")]
    InvalidImportUrl(String),
    #[error("DPAPI crypto error: {0}")]
    Crypto(String),
    #[error("Cannot delete the default profile")]
    CannotDeleteDefaultProfile,
    #[error("Record not found: {0}")]
    NotFound(String),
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

    fn init(mut conn: Connection) -> Result<Self, StorageError> {
        conn.execute_batch(SCHEMA_SQL)?;
        Self::run_migrations(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn table_has_column(
        conn: &Connection,
        table: &str,
        column: &str,
    ) -> Result<bool, StorageError> {
        let pragma = format!("PRAGMA table_info({table})");
        let mut stmt = conn.prepare(&pragma)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name.eq_ignore_ascii_case(column) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn run_migrations(conn: &mut Connection) -> Result<(), StorageError> {
        if !Self::table_has_column(conn, "history", "profile_id")? {
            conn.execute(
                "ALTER TABLE history ADD COLUMN profile_id TEXT NOT NULL DEFAULT 'default'",
                [],
            )?;
        }

        if !Self::table_has_column(conn, "bookmarks", "profile_id")? {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "CREATE TABLE bookmarks_v5_mig (
                    id         INTEGER PRIMARY KEY AUTOINCREMENT,
                    url        TEXT NOT NULL,
                    title      TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    profile_id TEXT NOT NULL DEFAULT 'default',
                    UNIQUE(profile_id, url)
                );
                INSERT INTO bookmarks_v5_mig (id, url, title, created_at, profile_id)
                SELECT id, url, title, created_at, 'default' FROM bookmarks;
                DROP TABLE bookmarks;
                ALTER TABLE bookmarks_v5_mig RENAME TO bookmarks;",
            )?;
            tx.commit()?;
        }

        if !Self::table_has_column(conn, "session_tabs", "profile_id")? {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "CREATE TABLE session_tabs_v5_mig (
                    profile_id TEXT NOT NULL DEFAULT 'default',
                    position   INTEGER NOT NULL,
                    url        TEXT NOT NULL,
                    title      TEXT NOT NULL DEFAULT '',
                    pinned     INTEGER NOT NULL DEFAULT 0,
                    is_active  INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (profile_id, position)
                );
                INSERT INTO session_tabs_v5_mig (profile_id, position, url, title, pinned, is_active)
                SELECT 'default', position, url, title, pinned, is_active FROM session_tabs;
                DROP TABLE session_tabs;
                ALTER TABLE session_tabs_v5_mig RENAME TO session_tabs;",
            )?;
            tx.commit()?;
        }

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_history_profile_visited
                ON history (profile_id, visited_at DESC);
             CREATE INDEX IF NOT EXISTS idx_bookmarks_profile
                ON bookmarks (profile_id, created_at DESC);",
        )?;
        Ok(())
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

    /// Adds a bookmark for `url` and `title` in the default profile, updating `title` if `url` already exists.
    pub fn add_bookmark(&self, url: &str, title: &str) -> Result<Bookmark, StorageError> {
        self.add_bookmark_for_profile(DEFAULT_PROFILE_ID, url, title)
    }

    /// Adds a bookmark for `url` and `title` scoped to `profile_id`, updating `title` if `url` already exists for that profile.
    pub fn add_bookmark_for_profile(
        &self,
        profile_id: &str,
        url: &str,
        title: &str,
    ) -> Result<Bookmark, StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        let now = Self::now_unix_secs();
        let bookmark = conn.query_row(
            "INSERT INTO bookmarks (profile_id, url, title, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(profile_id, url) DO UPDATE SET title = excluded.title
             RETURNING id, url, title, created_at",
            params![profile_id, url, title, now],
            Self::map_bookmark,
        )?;
        Ok(bookmark)
    }

    /// Removes a bookmark by URL in the default profile, returning `true` if a row was deleted.
    pub fn remove_bookmark(&self, url: &str) -> Result<bool, StorageError> {
        self.remove_bookmark_by_url(url)
    }

    /// Removes a bookmark by URL in the default profile, returning `true` if a row was deleted.
    pub fn remove_bookmark_by_url(&self, url: &str) -> Result<bool, StorageError> {
        self.remove_bookmark_for_profile(DEFAULT_PROFILE_ID, url)
    }

    /// Removes a bookmark by URL scoped to `profile_id`, returning `true` if a row was deleted.
    pub fn remove_bookmark_for_profile(
        &self,
        profile_id: &str,
        url: &str,
    ) -> Result<bool, StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "DELETE FROM bookmarks WHERE profile_id = ?1 AND url = ?2",
            params![profile_id, url],
        )?;
        Ok(affected > 0)
    }

    /// Removes a bookmark by row ID, returning `true` if a row was deleted.
    pub fn remove_bookmark_by_id(&self, id: i64) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM bookmarks WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Lists all bookmarks in the default profile ordered newest first.
    pub fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        self.list_bookmarks_for_profile(DEFAULT_PROFILE_ID)
    }

    /// Lists all bookmarks scoped to `profile_id` ordered newest first.
    pub fn list_bookmarks_for_profile(&self, profile_id: &str) -> Result<Vec<Bookmark>, StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, url, title, created_at
             FROM bookmarks
             WHERE profile_id = ?1
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![profile_id], Self::map_bookmark)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Returns `true` if `url` is currently bookmarked in the default profile.
    pub fn is_bookmarked(&self, url: &str) -> Result<bool, StorageError> {
        self.is_bookmarked_for_profile(DEFAULT_PROFILE_ID, url)
    }

    /// Returns `true` if `url` is currently bookmarked in `profile_id`.
    pub fn is_bookmarked_for_profile(
        &self,
        profile_id: &str,
        url: &str,
    ) -> Result<bool, StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bookmarks WHERE profile_id = ?1 AND url = ?2)",
            params![profile_id, url],
            |row| row.get(0),
        )?;
        Ok(exists)
    }

    /// Records a page visit in browsing history for the default profile.
    pub fn record_visit(&self, url: &str, title: &str) -> Result<(), StorageError> {
        self.record_visit_for_profile(DEFAULT_PROFILE_ID, url, title)
    }

    /// Records a page visit in browsing history for the default profile.
    pub fn record_history(&self, url: &str, title: &str) -> Result<(), StorageError> {
        self.record_visit_for_profile(DEFAULT_PROFILE_ID, url, title)
    }

    /// Records a page visit in browsing history scoped to `profile_id`.
    pub fn record_visit_for_profile(
        &self,
        profile_id: &str,
        url: &str,
        title: &str,
    ) -> Result<(), StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        let now = Self::now_unix_secs();
        conn.execute(
            "INSERT INTO history (profile_id, url, title, visited_at) VALUES (?1, ?2, ?3, ?4)",
            params![profile_id, url, title, now],
        )?;
        Ok(())
    }

    /// Lists the most recent history entries in the default profile up to `limit`.
    pub fn list_recent_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StorageError> {
        self.list_history(None, limit)
    }

    /// Searches history entries in the default profile whose URL or title contains `query` (case-insensitive).
    pub fn search_history(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        self.search_history_for_profile(DEFAULT_PROFILE_ID, query, limit)
    }

    /// Searches history entries scoped to `profile_id` whose URL or title contains `query` (case-insensitive).
    pub fn search_history_for_profile(
        &self,
        profile_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        self.list_history_for_profile(profile_id, Some(query), limit)
    }

    /// Lists history entries in the default profile ordered newest first, optionally filtered by `query`.
    pub fn list_history(
        &self,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        self.list_history_for_profile(DEFAULT_PROFILE_ID, query, limit)
    }

    /// Lists history entries scoped to `profile_id` ordered newest first, optionally filtered by `query`.
    pub fn list_history_for_profile(
        &self,
        profile_id: &str,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let profile_id = normalize_profile_id(profile_id);
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock_conn()?;

        match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(q) => {
                let pattern = format!("%{}%", escape_like_pattern(q));
                let mut stmt = conn.prepare(
                    "SELECT id, url, title, visited_at
                     FROM history
                     WHERE profile_id = ?1
                       AND (url LIKE ?2 ESCAPE '\\' OR title LIKE ?2 ESCAPE '\\')
                     ORDER BY visited_at DESC, id DESC
                     LIMIT ?3",
                )?;
                let rows =
                    stmt.query_map(params![profile_id, pattern, limit_i64], Self::map_history_entry)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, url, title, visited_at
                     FROM history
                     WHERE profile_id = ?1
                     ORDER BY visited_at DESC, id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![profile_id, limit_i64], Self::map_history_entry)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
            }
        }
    }

    /// Deletes all browsing history entries for the default profile.
    pub fn clear_history(&self) -> Result<(), StorageError> {
        self.clear_history_for_profile(DEFAULT_PROFILE_ID)
    }

    /// Deletes all browsing history entries scoped to `profile_id`.
    pub fn clear_history_for_profile(&self, profile_id: &str) -> Result<(), StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM history WHERE profile_id = ?1", params![profile_id])?;
        Ok(())
    }

    /// Imports bookmarks and history into the default profile in one transaction, preserving visit times
    /// and skipping existing URLs/visits. This only writes to BrowserRust's
    /// database; callers must obtain explicit user confirmation first.
    pub fn import_profile_records(
        &self,
        bookmarks: &[ImportedBookmark],
        history: &[ImportedHistoryEntry],
    ) -> Result<ImportCounts, StorageError> {
        self.import_profile_data_for_profile(DEFAULT_PROFILE_ID, bookmarks, history)
    }

    /// Imports bookmarks and history into `profile_id` in one transaction, preserving visit times
    /// and skipping existing URLs/visits.
    pub fn import_profile_data_for_profile(
        &self,
        profile_id: &str,
        bookmarks: &[ImportedBookmark],
        history: &[ImportedHistoryEntry],
    ) -> Result<ImportCounts, StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        for url in bookmarks.iter().map(|entry| entry.url.as_str()).chain(
            history.iter().map(|entry| entry.url.as_str()),
        ) {
            if !url::Url::parse(url)
                .map(|parsed| {
                    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
                })
                .unwrap_or(false)
            {
                return Err(StorageError::InvalidImportUrl(url.to_owned()));
            }
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut counts = ImportCounts::default();

        for bookmark in bookmarks {
            let changed = tx.execute(
                "INSERT INTO bookmarks (profile_id, url, title, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(profile_id, url) DO NOTHING",
                params![profile_id, bookmark.url, bookmark.title, Self::now_unix_secs()],
            )?;
            if changed == 1 {
                counts.bookmarks_added += 1;
            } else {
                counts.bookmarks_skipped += 1;
            }
        }

        for entry in history {
            let changed = tx.execute(
                "INSERT INTO history (profile_id, url, title, visited_at)
                 SELECT ?1, ?2, ?3, ?4
                 WHERE NOT EXISTS (
                     SELECT 1 FROM history WHERE profile_id = ?1 AND url = ?2 AND visited_at = ?4
                 )",
                params![profile_id, entry.url, entry.title, entry.visited_at],
            )?;
            if changed == 1 {
                counts.history_added += 1;
            } else {
                counts.history_skipped += 1;
            }
        }

        tx.commit()?;
        Ok(counts)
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
                'translate_target_lang',
                'active_ai_provider',
                'restore_session_on_startup',
                'tab_layout',
                'google_client_id',
                'local_api_enabled',
                'local_api_port'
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
                "active_ai_provider" => {
                    let normalized = value.trim().to_ascii_lowercase();
                    if is_supported_ai_provider(&normalized) {
                        settings.active_ai_provider = normalized;
                    } else {
                        return Err(StorageError::InvalidSetting { key, value });
                    }
                }
                "restore_session_on_startup" => {
                    settings.restore_session_on_startup = parse_bool_setting(&key, &value)?;
                }
                "tab_layout" => {
                    let normalized = value.trim().to_ascii_lowercase();
                    if is_supported_tab_layout(&normalized) {
                        settings.tab_layout = normalized;
                    } else {
                        return Err(StorageError::InvalidSetting { key, value });
                    }
                }
                "google_client_id" => {
                    settings.google_client_id = value.trim().to_string();
                }
                "local_api_enabled" => {
                    settings.local_api_enabled = parse_bool_setting(&key, &value)?;
                }
                "local_api_port" => {
                    let parsed = value
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| StorageError::InvalidSetting { key, value })?;
                    let clamped_u16 = parsed.min(u16::MAX as u64) as u16;
                    settings.local_api_port = clamp_local_api_port(clamped_u16);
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

    /// Persists the active BYOK AI provider after allowlist validation (`gemini | claude | agnes | openai`).
    pub fn set_active_ai_provider(&self, provider: &str) -> Result<(), StorageError> {
        let normalized = normalize_ai_provider(provider)?;
        self.upsert_setting("active_ai_provider", &normalized)
    }

    /// Persists whether the browser restores tabs from the previous session on startup.
    pub fn set_restore_session_on_startup(&self, enabled: bool) -> Result<(), StorageError> {
        let value = if enabled { "true" } else { "false" };
        self.upsert_setting("restore_session_on_startup", value)
    }

    /// Reads the persisted tab layout (`vertical` or `horizontal`).
    pub fn get_tab_layout(&self) -> Result<String, StorageError> {
        Ok(self.get_settings()?.tab_layout)
    }

    /// Persists the tab layout (`vertical` or `horizontal`) after allowlist validation.
    pub fn set_tab_layout(&self, layout: &str) -> Result<(), StorageError> {
        let normalized = layout.trim().to_ascii_lowercase();
        if !is_supported_tab_layout(&normalized) {
            return Err(StorageError::InvalidSetting {
                key: "tab_layout".to_string(),
                value: layout.to_string(),
            });
        }
        self.upsert_setting("tab_layout", &normalized)
    }

    /// Reads the configured Google OAuth Client ID (empty string if unset).
    pub fn get_google_client_id(&self) -> Result<String, StorageError> {
        Ok(self.get_settings()?.google_client_id)
    }

    /// Persists the user-configured Google OAuth Client ID.
    pub fn set_google_client_id(&self, client_id: &str) -> Result<(), StorageError> {
        self.upsert_setting("google_client_id", client_id.trim())
    }

    /// Reads whether the localhost automation API is enabled.
    pub fn get_local_api_enabled(&self) -> Result<bool, StorageError> {
        Ok(self.get_settings()?.local_api_enabled)
    }

    /// Persists whether the localhost automation API is enabled.
    pub fn set_local_api_enabled(&self, enabled: bool) -> Result<(), StorageError> {
        let value = if enabled { "true" } else { "false" };
        self.upsert_setting("local_api_enabled", value)
    }

    /// Reads the localhost automation API port (`1024..=65535`).
    pub fn get_local_api_port(&self) -> Result<u16, StorageError> {
        Ok(self.get_settings()?.local_api_port)
    }

    /// Persists the localhost automation API port, clamped to `1024..=65535`.
    pub fn set_local_api_port(&self, port: u16) -> Result<(), StorageError> {
        let clamped = clamp_local_api_port(port);
        self.upsert_setting("local_api_port", &clamped.to_string())
    }

    /// Replaces all saved session tabs for the default profile atomically, capped at `MAX_SESSION_TABS`.
    pub fn save_session_tabs(&self, tabs: &[SessionTab]) -> Result<(), StorageError> {
        self.save_session_tabs_for_profile(DEFAULT_PROFILE_ID, tabs)
    }

    /// Replaces all saved session tabs for `profile_id` atomically, capped at `MAX_SESSION_TABS`.
    pub fn save_session_tabs_for_profile(
        &self,
        profile_id: &str,
        tabs: &[SessionTab],
    ) -> Result<(), StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM session_tabs WHERE profile_id = ?1",
            params![profile_id],
        )?;

        let mut saw_active = false;
        let mut position = 0i64;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO session_tabs (profile_id, position, url, title, pinned, is_active)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for tab in tabs {
                if (position as usize) >= MAX_SESSION_TABS {
                    break;
                }
                let url = tab.url.trim();
                if url.is_empty() {
                    continue;
                }
                let is_active = if tab.is_active && !saw_active {
                    saw_active = true;
                    1i64
                } else {
                    0i64
                };
                let pinned = if tab.pinned { 1i64 } else { 0i64 };
                stmt.execute(params![
                    profile_id,
                    position,
                    url,
                    tab.title.trim(),
                    pinned,
                    is_active
                ])?;
                position += 1;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Loads saved session tabs for the default profile ordered by `position` ascending.
    pub fn load_session_tabs(&self) -> Result<Vec<SessionTab>, StorageError> {
        self.load_session_tabs_for_profile(DEFAULT_PROFILE_ID)
    }

    /// Loads saved session tabs for `profile_id` ordered by `position` ascending.
    pub fn load_session_tabs_for_profile(
        &self,
        profile_id: &str,
    ) -> Result<Vec<SessionTab>, StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT url, title, pinned, is_active
             FROM session_tabs
             WHERE profile_id = ?1
             ORDER BY position ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![profile_id, MAX_SESSION_TABS as i64], |row| {
            let pinned_int: i64 = row.get(2)?;
            let active_int: i64 = row.get(3)?;
            Ok(SessionTab {
                url: row.get(0)?,
                title: row.get(1)?,
                pinned: pinned_int != 0,
                is_active: active_int != 0,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Clears all persisted session tabs for the default profile.
    pub fn clear_session_tabs(&self) -> Result<(), StorageError> {
        self.clear_session_tabs_for_profile(DEFAULT_PROFILE_ID)
    }

    /// Clears all persisted session tabs for `profile_id`.
    pub fn clear_session_tabs_for_profile(&self, profile_id: &str) -> Result<(), StorageError> {
        let profile_id = normalize_profile_id(profile_id);
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM session_tabs WHERE profile_id = ?1",
            params![profile_id],
        )?;
        Ok(())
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

    // -------------------------------------------------------------------------
    // BYOK AI Provider Config (Windows DPAPI at rest, masked-only UI DTOs)
    // -------------------------------------------------------------------------

    fn default_ai_provider_public(provider: &str) -> AiProviderPublicConfig {
        AiProviderPublicConfig {
            provider: provider.to_string(),
            base_url: default_ai_provider_base_url(provider).to_string(),
            masked_key: String::new(),
            has_key: false,
            selected_model: String::new(),
            updated_at: String::new(),
        }
    }

    fn build_public_provider_config(
        provider: String,
        base_url: String,
        api_key_enc: Option<&[u8]>,
        selected_model: String,
        updated_at: String,
    ) -> Result<AiProviderPublicConfig, StorageError> {
        let (masked_key, has_key) = match api_key_enc {
            Some(blob) if !blob.is_empty() => {
                let plain = crypto::decrypt_secret(blob)?;
                let masked = mask_secret_key(&plain);
                let has = !masked.is_empty();
                (masked, has)
            }
            _ => (String::new(), false),
        };
        Ok(AiProviderPublicConfig {
            provider,
            base_url,
            masked_key,
            has_key,
            selected_model,
            updated_at,
        })
    }

    /// Saves a BYOK AI provider configuration, encrypting non-empty API keys with Windows DPAPI.
    ///
    /// - `new_api_key == Some(k)` (non-empty): encrypts `k` via `crypto::encrypt_secret` into `api_key_enc`.
    /// - `new_api_key == Some("")` (empty/whitespace): clears `api_key_enc` to `NULL`.
    /// - `new_api_key == None`: preserves any existing `api_key_enc` blob while updating `base_url` and `selected_model`.
    pub fn save_ai_provider_config(
        &self,
        provider: &str,
        base_url: &str,
        new_api_key: Option<&str>,
        selected_model: &str,
    ) -> Result<AiProviderPublicConfig, StorageError> {
        let provider = normalize_ai_provider(provider)?;
        let trimmed_url = base_url.trim();
        let final_url = if trimmed_url.is_empty() {
            default_ai_provider_base_url(&provider).to_string()
        } else {
            trimmed_url.trim_end_matches('/').to_string()
        };
        let final_model = selected_model.trim().to_string();
        let updated_at = Self::now_unix_secs().to_string();

        let conn = self.lock_conn()?;
        match new_api_key {
            Some(raw_key) if !raw_key.trim().is_empty() => {
                let key = raw_key.trim();
                let encrypted = crypto::encrypt_secret(key)?;
                conn.execute(
                    "INSERT INTO ai_providers (provider, base_url, api_key_enc, selected_model, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(provider) DO UPDATE SET
                         base_url = excluded.base_url,
                         api_key_enc = excluded.api_key_enc,
                         selected_model = excluded.selected_model,
                         updated_at = excluded.updated_at",
                    params![provider, final_url, encrypted, final_model, updated_at],
                )?;
                let masked = mask_secret_key(key);
                Ok(AiProviderPublicConfig {
                    provider,
                    base_url: final_url,
                    has_key: !masked.is_empty(),
                    masked_key: masked,
                    selected_model: final_model,
                    updated_at,
                })
            }
            Some(_) => {
                conn.execute(
                    "INSERT INTO ai_providers (provider, base_url, api_key_enc, selected_model, updated_at)
                     VALUES (?1, ?2, NULL, ?3, ?4)
                     ON CONFLICT(provider) DO UPDATE SET
                         base_url = excluded.base_url,
                         api_key_enc = NULL,
                         selected_model = excluded.selected_model,
                         updated_at = excluded.updated_at",
                    params![provider, final_url, final_model, updated_at],
                )?;
                Ok(AiProviderPublicConfig {
                    provider,
                    base_url: final_url,
                    masked_key: String::new(),
                    has_key: false,
                    selected_model: final_model,
                    updated_at,
                })
            }
            None => {
                conn.execute(
                    "INSERT INTO ai_providers (provider, base_url, api_key_enc, selected_model, updated_at)
                     VALUES (?1, ?2, NULL, ?3, ?4)
                     ON CONFLICT(provider) DO UPDATE SET
                         base_url = excluded.base_url,
                         selected_model = excluded.selected_model,
                         updated_at = excluded.updated_at",
                    params![provider, final_url, final_model, updated_at],
                )?;
                let existing_enc: Option<Vec<u8>> = conn
                    .query_row(
                        "SELECT api_key_enc FROM ai_providers WHERE provider = ?1",
                        params![provider],
                        |row| row.get(0),
                    )
                    .optional()?
                    .flatten();
                Self::build_public_provider_config(
                    provider,
                    final_url,
                    existing_enc.as_deref(),
                    final_model,
                    updated_at,
                )
            }
        }
    }

    /// Returns the UI-safe masked configuration for `provider`, falling back to provider defaults
    /// if no configuration has been saved yet.
    pub fn get_ai_provider_config_masked(
        &self,
        provider: &str,
    ) -> Result<AiProviderPublicConfig, StorageError> {
        let provider = normalize_ai_provider(provider)?;
        let conn = self.lock_conn()?;
        let row: Option<(String, String, Option<Vec<u8>>, String, String)> = conn
            .query_row(
                "SELECT provider, base_url, api_key_enc, selected_model, updated_at
                 FROM ai_providers
                 WHERE provider = ?1",
                params![provider],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;

        match row {
            Some((prov, base_url, enc, selected_model, updated_at)) => {
                Self::build_public_provider_config(
                    prov,
                    base_url,
                    enc.as_deref(),
                    selected_model,
                    updated_at,
                )
            }
            None => Ok(Self::default_ai_provider_public(&provider)),
        }
    }

    /// Lists UI-safe masked configurations for all supported providers (`gemini`, `claude`, `agnes`, `openai`),
    /// pre-populated with defaults for any provider not yet saved.
    pub fn list_ai_provider_configs_masked(&self) -> Result<Vec<AiProviderPublicConfig>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT provider, base_url, api_key_enc, selected_model, updated_at
             FROM ai_providers",
        )?;
        let mut saved: HashMap<String, AiProviderPublicConfig> = HashMap::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let prov: String = row.get(0)?;
            let base_url: String = row.get(1)?;
            let enc: Option<Vec<u8>> = row.get(2)?;
            let selected_model: String = row.get(3)?;
            let updated_at: String = row.get(4)?;
            let config = Self::build_public_provider_config(
                prov.clone(),
                base_url,
                enc.as_deref(),
                selected_model,
                updated_at,
            )?;
            saved.insert(prov, config);
        }

        let mut result = Vec::with_capacity(SUPPORTED_AI_PROVIDERS.len());
        for &provider in SUPPORTED_AI_PROVIDERS {
            if let Some(cfg) = saved.remove(provider) {
                result.push(cfg);
            } else {
                result.push(Self::default_ai_provider_public(provider));
            }
        }
        Ok(result)
    }

    /// Backend-only getter returning the decrypted API key and configuration for `provider`.
    ///
    /// Returns `Ok(None)` if `provider` has not been configured in `ai_providers`.
    /// Never forward this struct to UI/IPC layers.
    pub fn get_ai_provider_secret(
        &self,
        provider: &str,
    ) -> Result<Option<AiProviderSecretConfig>, StorageError> {
        let provider = normalize_ai_provider(provider)?;
        let conn = self.lock_conn()?;
        let row: Option<(String, String, Option<Vec<u8>>, String)> = conn
            .query_row(
                "SELECT provider, base_url, api_key_enc, selected_model
                 FROM ai_providers
                 WHERE provider = ?1",
                params![provider],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;

        match row {
            Some((prov, base_url, enc, selected_model)) => {
                let api_key = match enc {
                    Some(blob) if !blob.is_empty() => crypto::decrypt_secret(&blob)?,
                    _ => String::new(),
                };
                Ok(Some(AiProviderSecretConfig {
                    provider: prov,
                    base_url,
                    api_key,
                    selected_model,
                }))
            }
            None => Ok(None),
        }
    }

    // -------------------------------------------------------------------------
    // AI Conversations & Messages CRUD
    // -------------------------------------------------------------------------

    fn map_ai_conversation(row: &Row<'_>) -> rusqlite::Result<AiConversationRecord> {
        Ok(AiConversationRecord {
            id: row.get(0)?,
            title: row.get(1)?,
            provider: row.get(2)?,
            model: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    }

    fn map_ai_message(row: &Row<'_>) -> rusqlite::Result<AiMessageRecord> {
        Ok(AiMessageRecord {
            id: row.get(0)?,
            conversation_id: row.get(1)?,
            role: row.get(2)?,
            content: row.get(3)?,
            created_at: row.get(4)?,
        })
    }

    /// Creates a new persisted AI conversation thread.
    pub fn create_ai_conversation(
        &self,
        title: &str,
        provider: &str,
        model: &str,
    ) -> Result<AiConversationRecord, StorageError> {
        let provider = normalize_ai_provider(provider)?;
        let trimmed_title = title.trim();
        let final_title = if trimmed_title.is_empty() {
            "New Chat"
        } else {
            trimmed_title
        };
        let final_model = model.trim();
        let now = Self::now_unix_secs().to_string();

        let conn = self.lock_conn()?;
        let record = conn.query_row(
            "INSERT INTO ai_conversations (title, provider, model, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             RETURNING id, title, provider, model, created_at, updated_at",
            params![final_title, provider, final_model, now, now],
            Self::map_ai_conversation,
        )?;
        Ok(record)
    }

    /// Lists all persisted AI conversations ordered most recently updated first.
    pub fn list_ai_conversations(&self) -> Result<Vec<AiConversationRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, provider, model, created_at, updated_at
             FROM ai_conversations
             ORDER BY CAST(updated_at AS INTEGER) DESC, id DESC",
        )?;
        let rows = stmt.query_map([], Self::map_ai_conversation)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Updates the title and `updated_at` timestamp of an AI conversation.
    pub fn update_ai_conversation_title(&self, id: i64, title: &str) -> Result<bool, StorageError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let now = Self::now_unix_secs().to_string();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE ai_conversations SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, trimmed, now],
        )?;
        Ok(affected > 0)
    }

    /// Deletes an AI conversation and cascades deletion to all its `ai_messages`.
    pub fn delete_ai_conversation(&self, id: i64) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM ai_conversations WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Appends a message (`user`, `assistant`, or `system`) to `conversation_id` and updates `updated_at`.
    pub fn append_ai_message(
        &self,
        conversation_id: i64,
        role: &str,
        content: &str,
    ) -> Result<AiMessageRecord, StorageError> {
        let normalized_role = role.trim().to_ascii_lowercase();
        if !matches!(normalized_role.as_str(), "user" | "assistant" | "system") {
            return Err(StorageError::InvalidSetting {
                key: "ai_message.role".to_string(),
                value: role.to_string(),
            });
        }
        let now = Self::now_unix_secs().to_string();

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let msg = tx.query_row(
            "INSERT INTO ai_messages (conversation_id, role, content, created_at)
             VALUES (?1, ?2, ?3, ?4)
             RETURNING id, conversation_id, role, content, created_at",
            params![conversation_id, normalized_role, content, now],
            Self::map_ai_message,
        )?;
        tx.execute(
            "UPDATE ai_conversations SET updated_at = ?2 WHERE id = ?1",
            params![conversation_id, now],
        )?;
        tx.commit()?;
        Ok(msg)
    }

    /// Lists all messages in `conversation_id` in chronological insertion order (`id ASC`).
    pub fn list_ai_messages(&self, conversation_id: i64) -> Result<Vec<AiMessageRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, conversation_id, role, content, created_at
             FROM ai_messages
             WHERE conversation_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![conversation_id], Self::map_ai_message)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    // -------------------------------------------------------------------------
    // Profile Groups CRUD
    // -------------------------------------------------------------------------

    fn map_profile_group(row: &Row<'_>) -> rusqlite::Result<ProfileGroup> {
        Ok(ProfileGroup {
            id: row.get(0)?,
            name: row.get(1)?,
            color: row.get(2)?,
            created_at: row.get(3)?,
        })
    }

    /// Creates a new profile group and returns the persisted record.
    pub fn create_profile_group(
        &self,
        name: &str,
        color: Option<&str>,
    ) -> Result<ProfileGroup, StorageError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "profile_group.name".to_string(),
                value: name.to_string(),
            });
        }
        let final_color = color
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or(DEFAULT_PROFILE_COLOR);
        let id = generate_id("grp");
        let now = Self::now_unix_secs();

        let conn = self.lock_conn()?;
        let group = conn.query_row(
            "INSERT INTO profile_groups (id, name, color, created_at)
             VALUES (?1, ?2, ?3, ?4)
             RETURNING id, name, color, created_at",
            params![id, trimmed_name, final_color, now],
            Self::map_profile_group,
        )?;
        Ok(group)
    }

    /// Fetches a single profile group by `id`.
    pub fn get_profile_group(&self, id: &str) -> Result<Option<ProfileGroup>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, color, created_at FROM profile_groups WHERE id = ?1",
            params![id],
            Self::map_profile_group,
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Lists all profile groups ordered alphabetically by name.
    pub fn list_profile_groups(&self) -> Result<Vec<ProfileGroup>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, color, created_at
             FROM profile_groups
             ORDER BY name COLLATE NOCASE ASC, created_at ASC",
        )?;
        let rows = stmt.query_map([], Self::map_profile_group)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Updates a profile group's name and color, returning the updated record if it exists.
    pub fn update_profile_group(
        &self,
        id: &str,
        name: &str,
        color: &str,
    ) -> Result<Option<ProfileGroup>, StorageError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "profile_group.name".to_string(),
                value: name.to_string(),
            });
        }
        let final_color = if color.trim().is_empty() {
            DEFAULT_PROFILE_COLOR
        } else {
            color.trim()
        };
        let conn = self.lock_conn()?;
        conn.query_row(
            "UPDATE profile_groups
             SET name = ?2, color = ?3
             WHERE id = ?1
             RETURNING id, name, color, created_at",
            params![id, trimmed_name, final_color],
            Self::map_profile_group,
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Deletes a profile group by `id` (member profiles have `group_id` set to `NULL`).
    pub fn delete_profile_group(&self, id: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM profile_groups WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    // -------------------------------------------------------------------------
    // Proxies CRUD (DPAPI password encryption at rest)
    // -------------------------------------------------------------------------

    fn map_proxy_public(row: &Row<'_>) -> rusqlite::Result<ProxyPublicRecord> {
        let port_i64: i64 = row.get(4)?;
        let password_enc: Option<Vec<u8>> = row.get(6)?;
        Ok(ProxyPublicRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            scheme: row.get(2)?,
            host: row.get(3)?,
            port: u16::try_from(port_i64).unwrap_or(0),
            username: row.get(5)?,
            has_password: password_enc.as_ref().is_some_and(|b| !b.is_empty()),
            last_ip: row.get(7)?,
            last_country: row.get(8)?,
            last_timezone: row.get(9)?,
            last_latency_ms: row.get(10)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        })
    }

    /// Creates a new proxy entry, encrypting any non-empty password with Windows DPAPI.
    pub fn create_proxy(
        &self,
        name: &str,
        scheme: &str,
        host: &str,
        port: u16,
        username: &str,
        password: Option<&str>,
    ) -> Result<ProxyPublicRecord, StorageError> {
        let final_scheme = normalize_proxy_scheme(scheme)?;
        let final_host = host.trim();
        if final_host.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "proxy.host".to_string(),
                value: host.to_string(),
            });
        }
        if port == 0 {
            return Err(StorageError::InvalidSetting {
                key: "proxy.port".to_string(),
                value: port.to_string(),
            });
        }
        let final_name = if name.trim().is_empty() {
            format!("{final_scheme}://{final_host}:{port}")
        } else {
            name.trim().to_string()
        };
        let password_enc = match password.map(str::trim).filter(|p| !p.is_empty()) {
            Some(pw) => Some(crypto::protect_secret(pw)?),
            None => None,
        };
        let id = generate_id("prx");
        let now = Self::now_unix_secs();

        let conn = self.lock_conn()?;
        let record = conn.query_row(
            "INSERT INTO proxies (
                 id, name, scheme, host, port, username, password_enc, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             RETURNING id, name, scheme, host, port, username, password_enc,
                       last_ip, last_country, last_timezone, last_latency_ms,
                       created_at, updated_at",
            params![
                id,
                final_name,
                final_scheme,
                final_host,
                i64::from(port),
                username.trim(),
                password_enc,
                now,
                now,
            ],
            Self::map_proxy_public,
        )?;
        Ok(record)
    }

    /// Fetches a UI-safe proxy record by `id`.
    pub fn get_proxy_public(&self, id: &str) -> Result<Option<ProxyPublicRecord>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, scheme, host, port, username, password_enc,
                    last_ip, last_country, last_timezone, last_latency_ms,
                    created_at, updated_at
             FROM proxies
             WHERE id = ?1",
            params![id],
            Self::map_proxy_public,
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Backend-only getter returning decrypted proxy credentials. Never forward to UI/IPC layers.
    pub fn get_proxy_secret(&self, id: &str) -> Result<Option<ProxySecretRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let row: Option<(String, String, String, String, i64, String, Option<Vec<u8>>)> = conn
            .query_row(
                "SELECT id, name, scheme, host, port, username, password_enc
                 FROM proxies
                 WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;

        match row {
            Some((id, name, scheme, host, port_i64, username, enc)) => {
                let password = match enc {
                    Some(blob) if !blob.is_empty() => crypto::unprotect_secret(&blob)?,
                    _ => String::new(),
                };
                Ok(Some(ProxySecretRecord {
                    id,
                    name,
                    scheme,
                    host,
                    port: u16::try_from(port_i64).unwrap_or(0),
                    username,
                    password,
                }))
            }
            None => Ok(None),
        }
    }

    /// Lists all UI-safe proxy records ordered most recently updated first.
    pub fn list_proxies_public(&self) -> Result<Vec<ProxyPublicRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, scheme, host, port, username, password_enc,
                    last_ip, last_country, last_timezone, last_latency_ms,
                    created_at, updated_at
             FROM proxies
             ORDER BY updated_at DESC, name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], Self::map_proxy_public)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Updates a proxy record.
    ///
    /// - `new_password == Some(non_empty)`: encrypts and replaces `password_enc`.
    /// - `new_password == Some("")`: clears `password_enc` to `NULL`.
    /// - `new_password == None`: preserves any existing `password_enc`.
    #[allow(clippy::too_many_arguments)]
    pub fn update_proxy(
        &self,
        id: &str,
        name: &str,
        scheme: &str,
        host: &str,
        port: u16,
        username: &str,
        new_password: Option<&str>,
    ) -> Result<Option<ProxyPublicRecord>, StorageError> {
        let final_scheme = normalize_proxy_scheme(scheme)?;
        let final_host = host.trim();
        if final_host.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "proxy.host".to_string(),
                value: host.to_string(),
            });
        }
        if port == 0 {
            return Err(StorageError::InvalidSetting {
                key: "proxy.port".to_string(),
                value: port.to_string(),
            });
        }
        let final_name = if name.trim().is_empty() {
            format!("{final_scheme}://{final_host}:{port}")
        } else {
            name.trim().to_string()
        };
        let now = Self::now_unix_secs();

        let conn = self.lock_conn()?;
        match new_password {
            Some(pw) if !pw.trim().is_empty() => {
                let encrypted = crypto::protect_secret(pw.trim())?;
                conn.query_row(
                    "UPDATE proxies
                     SET name = ?2, scheme = ?3, host = ?4, port = ?5,
                         username = ?6, password_enc = ?7, updated_at = ?8
                     WHERE id = ?1
                     RETURNING id, name, scheme, host, port, username, password_enc,
                               last_ip, last_country, last_timezone, last_latency_ms,
                               created_at, updated_at",
                    params![
                        id,
                        final_name,
                        final_scheme,
                        final_host,
                        i64::from(port),
                        username.trim(),
                        encrypted,
                        now,
                    ],
                    Self::map_proxy_public,
                )
                .optional()
                .map_err(StorageError::from)
            }
            Some(_) => conn
                .query_row(
                    "UPDATE proxies
                     SET name = ?2, scheme = ?3, host = ?4, port = ?5,
                         username = ?6, password_enc = NULL, updated_at = ?7
                     WHERE id = ?1
                     RETURNING id, name, scheme, host, port, username, password_enc,
                               last_ip, last_country, last_timezone, last_latency_ms,
                               created_at, updated_at",
                    params![
                        id,
                        final_name,
                        final_scheme,
                        final_host,
                        i64::from(port),
                        username.trim(),
                        now,
                    ],
                    Self::map_proxy_public,
                )
                .optional()
                .map_err(StorageError::from),
            None => conn
                .query_row(
                    "UPDATE proxies
                     SET name = ?2, scheme = ?3, host = ?4, port = ?5,
                         username = ?6, updated_at = ?7
                     WHERE id = ?1
                     RETURNING id, name, scheme, host, port, username, password_enc,
                               last_ip, last_country, last_timezone, last_latency_ms,
                               created_at, updated_at",
                    params![
                        id,
                        final_name,
                        final_scheme,
                        final_host,
                        i64::from(port),
                        username.trim(),
                        now,
                    ],
                    Self::map_proxy_public,
                )
                .optional()
                .map_err(StorageError::from),
        }
    }

    /// Updates cached health-check telemetry for a proxy (`last_ip`, `last_country`, `last_timezone`, `last_latency_ms`).
    pub fn update_proxy_health(
        &self,
        id: &str,
        last_ip: &str,
        last_country: &str,
        last_timezone: &str,
        last_latency_ms: Option<i64>,
    ) -> Result<bool, StorageError> {
        let now = Self::now_unix_secs();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE proxies
             SET last_ip = ?2, last_country = ?3, last_timezone = ?4,
                 last_latency_ms = ?5, updated_at = ?6
             WHERE id = ?1",
            params![
                id,
                last_ip.trim(),
                last_country.trim(),
                last_timezone.trim(),
                last_latency_ms,
                now,
            ],
        )?;
        Ok(affected > 0)
    }

    /// Deletes a proxy by `id` (profiles referencing it have `proxy_id` set to `NULL`).
    pub fn delete_proxy(&self, id: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM proxies WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    // -------------------------------------------------------------------------
    // Profiles CRUD
    // -------------------------------------------------------------------------

    fn map_profile(row: &Row<'_>) -> rusqlite::Result<ProfileRecord> {
        let tags_raw: String = row.get(3)?;
        let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
        let sync_enabled_int: i64 = row.get(9)?;
        Ok(ProfileRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            group_id: row.get(2)?,
            tags,
            color: row.get(4)?,
            notes: row.get(5)?,
            proxy_id: row.get(6)?,
            fingerprint_seed: row.get(7)?,
            fingerprint_json: row.get(8)?,
            sync_enabled: sync_enabled_int != 0,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
            last_opened_at: row.get(12)?,
        })
    }

    /// Creates a new isolated browser profile and returns the persisted record.
    pub fn create_profile(&self, input: &NewProfileInput) -> Result<ProfileRecord, StorageError> {
        let trimmed_name = input.name.trim();
        if trimmed_name.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "profile.name".to_string(),
                value: input.name.clone(),
            });
        }
        let id = generate_id("prf");
        let now = Self::now_unix_secs();
        let color = input
            .color
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or(DEFAULT_PROFILE_COLOR);
        let notes = input.notes.as_deref().unwrap_or("").trim();
        let tags_json = serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".to_string());
        let seed = input
            .fingerprint_seed
            .unwrap_or_else(generate_fingerprint_seed);
        let fp_json = input
            .fingerprint_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("{}");

        let conn = self.lock_conn()?;
        let profile = conn.query_row(
            "INSERT INTO profiles (
                 id, name, group_id, tags_json, color, notes, proxy_id,
                 fingerprint_seed, fingerprint_json, sync_enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             RETURNING id, name, group_id, tags_json, color, notes, proxy_id,
                       fingerprint_seed, fingerprint_json, sync_enabled,
                       created_at, updated_at, last_opened_at",
            params![
                id,
                trimmed_name,
                input.group_id.as_deref(),
                tags_json,
                color,
                notes,
                input.proxy_id.as_deref(),
                seed,
                fp_json,
                i64::from(input.sync_enabled),
                now,
                now,
            ],
            Self::map_profile,
        )?;
        Ok(profile)
    }

    /// Fetches a single browser profile by `id`.
    pub fn get_profile(&self, id: &str) -> Result<Option<ProfileRecord>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, group_id, tags_json, color, notes, proxy_id,
                    fingerprint_seed, fingerprint_json, sync_enabled,
                    created_at, updated_at, last_opened_at
             FROM profiles
             WHERE id = ?1",
            params![id],
            Self::map_profile,
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Lists all profiles with `'default'` first, followed by remaining profiles ordered by creation time.
    pub fn list_profiles(&self) -> Result<Vec<ProfileRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, group_id, tags_json, color, notes, proxy_id,
                    fingerprint_seed, fingerprint_json, sync_enabled,
                    created_at, updated_at, last_opened_at
             FROM profiles
             ORDER BY CASE WHEN id = 'default' THEN 0 ELSE 1 END ASC,
                      created_at ASC, name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], Self::map_profile)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Updates mutable fields of an existing profile and returns the updated record if found.
    pub fn update_profile(
        &self,
        id: &str,
        input: &UpdateProfileInput,
    ) -> Result<Option<ProfileRecord>, StorageError> {
        let existing = match self.get_profile(id)? {
            Some(p) => p,
            None => return Ok(None),
        };

        let name = match &input.name {
            Some(n) => {
                let trimmed = n.trim();
                if trimmed.is_empty() {
                    return Err(StorageError::InvalidSetting {
                        key: "profile.name".to_string(),
                        value: n.clone(),
                    });
                }
                trimmed.to_string()
            }
            None => existing.name,
        };
        let group_id = match &input.group_id {
            Some(v) => v.clone(),
            None => existing.group_id,
        };
        let tags = input.tags.clone().unwrap_or(existing.tags);
        let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_string());
        let color = input
            .color
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string)
            .unwrap_or(existing.color);
        let notes = input
            .notes
            .as_deref()
            .map(str::trim)
            .map(str::to_string)
            .unwrap_or(existing.notes);
        let proxy_id = match &input.proxy_id {
            Some(v) => v.clone(),
            None => existing.proxy_id,
        };
        let fingerprint_seed = input.fingerprint_seed.unwrap_or(existing.fingerprint_seed);
        let fingerprint_json = input
            .fingerprint_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(existing.fingerprint_json);
        let sync_enabled = input.sync_enabled.unwrap_or(existing.sync_enabled);
        let now = Self::now_unix_secs();

        let conn = self.lock_conn()?;
        conn.query_row(
            "UPDATE profiles
             SET name = ?2, group_id = ?3, tags_json = ?4, color = ?5, notes = ?6,
                 proxy_id = ?7, fingerprint_seed = ?8, fingerprint_json = ?9,
                 sync_enabled = ?10, updated_at = ?11
             WHERE id = ?1
             RETURNING id, name, group_id, tags_json, color, notes, proxy_id,
                       fingerprint_seed, fingerprint_json, sync_enabled,
                       created_at, updated_at, last_opened_at",
            params![
                id,
                name,
                group_id.as_deref(),
                tags_json,
                color,
                notes,
                proxy_id.as_deref(),
                fingerprint_seed,
                fingerprint_json,
                i64::from(sync_enabled),
                now,
            ],
            Self::map_profile,
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Deletes a browser profile by `id`. Never allows deleting the `'default'` profile.
    pub fn delete_profile(&self, id: &str) -> Result<bool, StorageError> {
        if id.trim() == DEFAULT_PROFILE_ID {
            return Err(StorageError::CannotDeleteDefaultProfile);
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM bookmarks WHERE profile_id = ?1", params![id])?;
        tx.execute("DELETE FROM history WHERE profile_id = ?1", params![id])?;
        tx.execute("DELETE FROM session_tabs WHERE profile_id = ?1", params![id])?;
        let affected = tx.execute("DELETE FROM profiles WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(affected > 0)
    }

    /// Clones an existing profile with a new name, fresh unique `id`, and fresh `fingerprint_seed`.
    pub fn clone_profile(
        &self,
        source_id: &str,
        new_name: &str,
    ) -> Result<ProfileRecord, StorageError> {
        let source = self
            .get_profile(source_id)?
            .ok_or_else(|| StorageError::NotFound(format!("profile:{source_id}")))?;
        let final_name = if new_name.trim().is_empty() {
            format!("{} (Copy)", source.name)
        } else {
            new_name.trim().to_string()
        };
        let input = NewProfileInput {
            name: final_name,
            group_id: source.group_id,
            tags: source.tags,
            color: Some(source.color),
            notes: Some(source.notes),
            proxy_id: source.proxy_id,
            fingerprint_seed: Some(generate_fingerprint_seed()),
            fingerprint_json: Some(source.fingerprint_json),
            sync_enabled: source.sync_enabled,
        };
        self.create_profile(&input)
    }

    /// Updates `last_opened_at` to the current Unix timestamp for profile `id`.
    pub fn touch_last_opened(&self, id: &str) -> Result<bool, StorageError> {
        let now = Self::now_unix_secs();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE profiles SET last_opened_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(affected > 0)
    }

    /// Creates `count` profiles in a single transaction, named `"{prefix} 1"` .. `"{prefix} {count}"`,
    /// each with a unique `id` and fresh `fingerprint_seed`.
    pub fn batch_create_profiles(
        &self,
        prefix: &str,
        count: usize,
        template: &NewProfileInput,
    ) -> Result<Vec<ProfileRecord>, StorageError> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let base_prefix = if prefix.trim().is_empty() {
            "Profile"
        } else {
            prefix.trim()
        };
        let now = Self::now_unix_secs();
        let color = template
            .color
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or(DEFAULT_PROFILE_COLOR);
        let notes = template.notes.as_deref().unwrap_or("").trim();
        let tags_json = serde_json::to_string(&template.tags).unwrap_or_else(|_| "[]".to_string());
        let fp_json = template
            .fingerprint_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("{}");

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut created = Vec::with_capacity(count);
        {
            let mut stmt = tx.prepare(
                "INSERT INTO profiles (
                     id, name, group_id, tags_json, color, notes, proxy_id,
                     fingerprint_seed, fingerprint_json, sync_enabled, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 RETURNING id, name, group_id, tags_json, color, notes, proxy_id,
                           fingerprint_seed, fingerprint_json, sync_enabled,
                           created_at, updated_at, last_opened_at",
            )?;
            for i in 1..=count {
                let id = generate_id("prf");
                let name = format!("{base_prefix} {i}");
                let seed = generate_fingerprint_seed();
                let record = stmt.query_row(
                    params![
                        id,
                        name,
                        template.group_id.as_deref(),
                        tags_json,
                        color,
                        notes,
                        template.proxy_id.as_deref(),
                        seed,
                        fp_json,
                        i64::from(template.sync_enabled),
                        now,
                        now,
                    ],
                    Self::map_profile,
                )?;
                created.push(record);
            }
        }
        tx.commit()?;
        Ok(created)
    }

    // -------------------------------------------------------------------------
    // Sync Accounts CRUD (DPAPI OAuth token encryption at rest)
    // -------------------------------------------------------------------------

    fn map_sync_account_public(row: &Row<'_>) -> rusqlite::Result<SyncAccountPublic> {
        let refresh_enc: Option<Vec<u8>> = row.get(4)?;
        let access_enc: Option<Vec<u8>> = row.get(5)?;
        let salt: Option<Vec<u8>> = row.get(7)?;
        Ok(SyncAccountPublic {
            provider: row.get(0)?,
            email: row.get(1)?,
            display_name: row.get(2)?,
            avatar_url: row.get(3)?,
            has_refresh_token: refresh_enc.as_ref().is_some_and(|b| !b.is_empty()),
            has_access_token: access_enc.as_ref().is_some_and(|b| !b.is_empty()),
            expires_at: row.get(6)?,
            has_passphrase_salt: salt.as_ref().is_some_and(|b| !b.is_empty()),
            last_sync_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    }

    /// Upserts a cloud sync account, encrypting OAuth tokens with Windows DPAPI.
    ///
    /// Token fields (`refresh_token`, `access_token`) preserve existing encrypted values
    /// when `None`, clear to `NULL` when `Some("")`, and encrypt when `Some(non_empty)`.
    pub fn upsert_sync_account(
        &self,
        input: &UpsertSyncAccountInput,
    ) -> Result<SyncAccountPublic, StorageError> {
        let provider = input.provider.trim().to_ascii_lowercase();
        if provider.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "sync_account.provider".to_string(),
                value: input.provider.clone(),
            });
        }
        let email = input.email.trim();
        if email.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "sync_account.email".to_string(),
                value: input.email.clone(),
            });
        }

        let conn = self.lock_conn()?;
        let existing: Option<(Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>, i64)> = conn
            .query_row(
                "SELECT refresh_token_enc, access_token_enc, passphrase_salt, last_sync_at
                 FROM sync_accounts WHERE provider = ?1",
                params![provider],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;

        let (prev_refresh, prev_access, prev_salt, prev_last_sync) =
            existing.unwrap_or((None, None, None, 0));

        let refresh_enc = match &input.refresh_token {
            Some(tok) if !tok.trim().is_empty() => Some(crypto::protect_secret(tok.trim())?),
            Some(_) => None,
            None => prev_refresh,
        };
        let access_enc = match &input.access_token {
            Some(tok) if !tok.trim().is_empty() => Some(crypto::protect_secret(tok.trim())?),
            Some(_) => None,
            None => prev_access,
        };
        let passphrase_salt = match &input.passphrase_salt {
            Some(salt) if !salt.is_empty() => Some(salt.clone()),
            Some(_) => None,
            None => prev_salt,
        };
        let last_sync_at = input.last_sync_at.unwrap_or(prev_last_sync);
        let now = Self::now_unix_secs();

        let record = conn.query_row(
            "INSERT INTO sync_accounts (
                 provider, email, display_name, avatar_url,
                 refresh_token_enc, access_token_enc, expires_at,
                 passphrase_salt, last_sync_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(provider) DO UPDATE SET
                 email = excluded.email,
                 display_name = excluded.display_name,
                 avatar_url = excluded.avatar_url,
                 refresh_token_enc = excluded.refresh_token_enc,
                 access_token_enc = excluded.access_token_enc,
                 expires_at = excluded.expires_at,
                 passphrase_salt = excluded.passphrase_salt,
                 last_sync_at = excluded.last_sync_at,
                 updated_at = excluded.updated_at
             RETURNING provider, email, display_name, avatar_url,
                       refresh_token_enc, access_token_enc, expires_at,
                       passphrase_salt, last_sync_at, updated_at",
            params![
                provider,
                email,
                input.display_name.trim(),
                input.avatar_url.trim(),
                refresh_enc,
                access_enc,
                input.expires_at,
                passphrase_salt,
                last_sync_at,
                now,
            ],
            Self::map_sync_account_public,
        )?;
        Ok(record)
    }

    /// Returns the UI-safe sync account status for `provider`.
    pub fn get_sync_account_public(
        &self,
        provider: &str,
    ) -> Result<Option<SyncAccountPublic>, StorageError> {
        let provider = provider.trim().to_ascii_lowercase();
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT provider, email, display_name, avatar_url,
                    refresh_token_enc, access_token_enc, expires_at,
                    passphrase_salt, last_sync_at, updated_at
             FROM sync_accounts
             WHERE provider = ?1",
            params![provider],
            Self::map_sync_account_public,
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Backend-only getter returning decrypted OAuth tokens for `provider`. Never forward to UI/IPC.
    pub fn get_sync_account_secret(
        &self,
        provider: &str,
    ) -> Result<Option<SyncAccountSecret>, StorageError> {
        let provider = provider.trim().to_ascii_lowercase();
        let conn = self.lock_conn()?;
        type SyncSecretRow = (
            String,
            String,
            String,
            String,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            i64,
            Option<Vec<u8>>,
            i64,
            i64,
        );
        let row: Option<SyncSecretRow> = conn
            .query_row(
                "SELECT provider, email, display_name, avatar_url,
                        refresh_token_enc, access_token_enc, expires_at,
                        passphrase_salt, last_sync_at, updated_at
                 FROM sync_accounts
                 WHERE provider = ?1",
                params![provider],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                    ))
                },
            )
            .optional()?;

        match row {
            Some((
                provider,
                email,
                display_name,
                avatar_url,
                refresh_enc,
                access_enc,
                expires_at,
                passphrase_salt,
                last_sync_at,
                updated_at,
            )) => {
                let refresh_token = match refresh_enc {
                    Some(blob) if !blob.is_empty() => crypto::unprotect_secret(&blob)?,
                    _ => String::new(),
                };
                let access_token = match access_enc {
                    Some(blob) if !blob.is_empty() => crypto::unprotect_secret(&blob)?,
                    _ => String::new(),
                };
                Ok(Some(SyncAccountSecret {
                    provider,
                    email,
                    display_name,
                    avatar_url,
                    refresh_token,
                    access_token,
                    expires_at,
                    passphrase_salt,
                    last_sync_at,
                    updated_at,
                }))
            }
            None => Ok(None),
        }
    }

    /// Updates `last_sync_at` for `provider`.
    pub fn update_sync_last_sync_at(
        &self,
        provider: &str,
        last_sync_at: i64,
    ) -> Result<bool, StorageError> {
        let provider = provider.trim().to_ascii_lowercase();
        let now = Self::now_unix_secs();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE sync_accounts SET last_sync_at = ?2, updated_at = ?3 WHERE provider = ?1",
            params![provider, last_sync_at, now],
        )?;
        Ok(affected > 0)
    }

    /// Removes the sync account row for `provider` (sign-out).
    pub fn clear_sync_account(&self, provider: &str) -> Result<bool, StorageError> {
        let provider = provider.trim().to_ascii_lowercase();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "DELETE FROM sync_accounts WHERE provider = ?1",
            params![provider],
        )?;
        Ok(affected > 0)
    }

    // -------------------------------------------------------------------------
    // Sync Tombstones CRUD
    // -------------------------------------------------------------------------

    fn map_sync_tombstone(row: &Row<'_>) -> rusqlite::Result<SyncTombstone> {
        Ok(SyncTombstone {
            entity_type: row.get(0)?,
            entity_key: row.get(1)?,
            profile_id: row.get(2)?,
            deleted_at: row.get(3)?,
        })
    }

    /// Records (or updates) a deletion tombstone for cloud sync conflict resolution.
    pub fn record_sync_tombstone(
        &self,
        entity_type: &str,
        entity_key: &str,
        profile_id: &str,
    ) -> Result<SyncTombstone, StorageError> {
        let etype = entity_type.trim();
        let ekey = entity_key.trim();
        if etype.is_empty() || ekey.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "sync_tombstone".to_string(),
                value: format!("{entity_type}:{entity_key}"),
            });
        }
        let profile_id = normalize_profile_id(profile_id);
        let now = Self::now_unix_secs();
        let conn = self.lock_conn()?;
        let tombstone = conn.query_row(
            "INSERT INTO sync_tombstones (entity_type, entity_key, profile_id, deleted_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(entity_type, entity_key, profile_id) DO UPDATE SET
                 deleted_at = excluded.deleted_at
             RETURNING entity_type, entity_key, profile_id, deleted_at",
            params![etype, ekey, profile_id, now],
            Self::map_sync_tombstone,
        )?;
        Ok(tombstone)
    }

    /// Lists all tombstones with `deleted_at >= since_unix_secs`, ordered oldest first.
    pub fn list_sync_tombstones_since(
        &self,
        since_unix_secs: i64,
    ) -> Result<Vec<SyncTombstone>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT entity_type, entity_key, profile_id, deleted_at
             FROM sync_tombstones
             WHERE deleted_at >= ?1
             ORDER BY deleted_at ASC, entity_type ASC, entity_key ASC",
        )?;
        let rows = stmt.query_map(params![since_unix_secs], Self::map_sync_tombstone)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
    }

    /// Deletes tombstones strictly older than `before_unix_secs`, returning the number pruned.
    pub fn prune_sync_tombstones_before(
        &self,
        before_unix_secs: i64,
    ) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "DELETE FROM sync_tombstones WHERE deleted_at < ?1",
            params![before_unix_secs],
        )?;
        Ok(affected)
    }

    // -------------------------------------------------------------------------
    // Local API Tokens (DPAPI encrypted at rest)
    // -------------------------------------------------------------------------

    /// Returns the decrypted bearer token for `id`, creating and DPAPI-encrypting a new
    /// random 256-bit hex token on first call.
    pub fn get_or_create_dpapi_token(&self, id: &str) -> Result<String, StorageError> {
        let token_id = id.trim();
        if token_id.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "api_token.id".to_string(),
                value: id.to_string(),
            });
        }
        let conn = self.lock_conn()?;
        let existing: Option<Vec<u8>> = conn
            .query_row(
                "SELECT token_enc FROM api_tokens WHERE id = ?1",
                params![token_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(blob) = existing {
            return crypto::unprotect_secret(&blob);
        }

        let token = generate_bearer_token();
        let encrypted = crypto::protect_secret(&token)?;
        let now = Self::now_unix_secs();
        conn.execute(
            "INSERT INTO api_tokens (id, token_enc, created_at) VALUES (?1, ?2, ?3)",
            params![token_id, encrypted, now],
        )?;
        Ok(token)
    }

    /// Rotates the DPAPI-encrypted bearer token for `id` and returns the new plaintext token.
    pub fn rotate_dpapi_token(&self, id: &str) -> Result<String, StorageError> {
        let token_id = id.trim();
        if token_id.is_empty() {
            return Err(StorageError::InvalidSetting {
                key: "api_token.id".to_string(),
                value: id.to_string(),
            });
        }
        let token = generate_bearer_token();
        let encrypted = crypto::protect_secret(&token)?;
        let now = Self::now_unix_secs();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO api_tokens (id, token_enc, created_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                 token_enc = excluded.token_enc,
                 created_at = excluded.created_at",
            params![token_id, encrypted, now],
        )?;
        Ok(token)
    }
}

fn normalize_profile_id(profile_id: &str) -> &str {
    let trimmed = profile_id.trim();
    if trimmed.is_empty() {
        DEFAULT_PROFILE_ID
    } else {
        trimmed
    }
}

fn normalize_proxy_scheme(scheme: &str) -> Result<String, StorageError> {
    let normalized = scheme.trim().to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "http" | "https" | "socks4" | "socks5" | "socks5h"
    ) {
        Ok(normalized)
    } else {
        Err(StorageError::InvalidSetting {
            key: "proxy.scheme".to_string(),
            value: scheme.to_string(),
        })
    }
}

fn next_random_u64() -> u64 {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(nanos);
    hasher.write_u64(seq);
    hasher.write_u32(std::process::id());
    hasher.finish()
}

fn generate_id(prefix: &str) -> String {
    let hi = next_random_u64();
    let lo = next_random_u64();
    format!("{prefix}_{hi:016x}{lo:08x}")
}

fn generate_fingerprint_seed() -> i64 {
    // Keep seed positive and non-zero (0 is reserved for the default profile).
    let raw = (next_random_u64() & (i64::MAX as u64)) as i64;
    if raw == 0 { 1 } else { raw }
}

fn generate_bearer_token() -> String {
    let a = next_random_u64();
    let b = next_random_u64();
    let c = next_random_u64();
    let d = next_random_u64();
    format!("{a:016x}{b:016x}{c:016x}{d:016x}")
}

fn normalize_ai_provider(provider: &str) -> Result<String, StorageError> {
    let normalized = provider.trim().to_ascii_lowercase();
    if is_supported_ai_provider(&normalized) {
        Ok(normalized)
    } else {
        Err(StorageError::InvalidSetting {
            key: "active_ai_provider".to_string(),
            value: provider.to_string(),
        })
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
    fn profile_import_is_transactional_idempotent_and_preserves_visit_times() {
        let storage = Storage::open_in_memory().unwrap();
        let bookmarks = vec![
            ImportedBookmark {
                url: "https://example.com/".into(),
                title: "Example".into(),
            },
            ImportedBookmark {
                url: "https://example.com/".into(),
                title: "Duplicate".into(),
            },
        ];
        let history = vec![ImportedHistoryEntry {
            url: "https://example.com/".into(),
            title: "Example visit".into(),
            visited_at: 1_700_000_000,
        }];

        let first = storage.import_profile_records(&bookmarks, &history).unwrap();
        assert_eq!(first.bookmarks_added, 1);
        assert_eq!(first.bookmarks_skipped, 1);
        assert_eq!(first.history_added, 1);
        assert_eq!(first.history_skipped, 0);

        let second = storage.import_profile_records(&bookmarks, &history).unwrap();
        assert_eq!(second.bookmarks_added, 0);
        assert_eq!(second.bookmarks_skipped, 2);
        assert_eq!(second.history_added, 0);
        assert_eq!(second.history_skipped, 1);

        assert_eq!(storage.list_bookmarks().unwrap().len(), 1);
        let imported_history = storage.list_history(None, 10).unwrap();
        assert_eq!(imported_history.len(), 1);
        assert_eq!(imported_history[0].visited_at, 1_700_000_000);
    }

    #[test]
    fn profile_import_rejects_unsafe_urls_without_writing_any_records() {
        let storage = Storage::open_in_memory().unwrap();
        let result = storage.import_profile_records(
            &[ImportedBookmark {
                url: "javascript:alert(1)".into(),
                title: "Unsafe".into(),
            }],
            &[ImportedHistoryEntry {
                url: "https://example.com/".into(),
                title: "Would be valid".into(),
                visited_at: 1,
            }],
        );
        assert!(matches!(result, Err(StorageError::InvalidImportUrl(_))));
        assert!(storage.list_bookmarks().unwrap().is_empty());
        assert!(storage.list_history(None, 10).unwrap().is_empty());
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
                active_ai_provider: "gemini".to_string(),
                restore_session_on_startup: true,
                tab_layout: "vertical".to_string(),
                google_client_id: String::new(),
                local_api_enabled: false,
                local_api_port: 19845,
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
        storage.set_active_ai_provider("claude").unwrap();
        storage.set_tab_layout("horizontal").unwrap();
        storage
            .set_google_client_id("123456.apps.googleusercontent.com")
            .unwrap();
        storage.set_local_api_enabled(true).unwrap();
        storage.set_local_api_port(20000).unwrap();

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
                active_ai_provider: "claude".to_string(),
                restore_session_on_startup: true,
                tab_layout: "horizontal".to_string(),
                google_client_id: "123456.apps.googleusercontent.com".to_string(),
                local_api_enabled: true,
                local_api_port: 20000,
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

    #[test]
    fn active_ai_provider_validation_and_persistence() {
        let temp = TempDb::new("active_ai_provider");
        {
            let storage = Storage::open(&temp.db_path).expect("open db");
            assert_eq!(storage.get_settings().unwrap().active_ai_provider, "gemini");

            assert!(storage.set_active_ai_provider("invalid_provider").is_err());
            assert!(storage.set_active_ai_provider("").is_err());
            storage.set_active_ai_provider("  Agnes ").unwrap();
            assert_eq!(storage.get_settings().unwrap().active_ai_provider, "agnes");
        }

        let reopened = Storage::open(&temp.db_path).expect("reopen db");
        assert_eq!(reopened.get_settings().unwrap().active_ai_provider, "agnes");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn ai_provider_dpapi_encryption_preserve_clear_and_masking() {
        let temp = TempDb::new("ai_provider_dpapi");
        let storage = Storage::open(&temp.db_path).expect("open db");

        // Pre-populated defaults for all 4 providers before any save.
        let initial_list = storage.list_ai_provider_configs_masked().unwrap();
        assert_eq!(initial_list.len(), 4);
        assert_eq!(initial_list[0].provider, "gemini");
        assert_eq!(
            initial_list[0].base_url,
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert!(!initial_list[0].has_key);
        assert_eq!(initial_list[0].masked_key, "");
        assert_eq!(initial_list[1].provider, "claude");
        assert_eq!(initial_list[2].provider, "agnes");
        assert_eq!(initial_list[3].provider, "openai");
        assert!(storage.get_ai_provider_secret("openai").unwrap().is_none());

        // Save OpenAI key via DPAPI.
        let plaintext_key = "sk-1234567890supersecretabcd";
        let saved = storage
            .save_ai_provider_config(
                "openai",
                "https://api.openai.com/v1/",
                Some(plaintext_key),
                "gpt-4o",
            )
            .expect("save openai config");
        assert_eq!(saved.provider, "openai");
        assert_eq!(saved.base_url, "https://api.openai.com/v1");
        assert!(saved.has_key);
        assert_eq!(saved.masked_key, "sk-••••abcd");
        assert_eq!(saved.selected_model, "gpt-4o");

        // Verify raw SQLite blob is DPAPI-encrypted (plaintext bytes are NOT a subslice).
        {
            let conn = storage.lock_conn().unwrap();
            let raw_blob: Vec<u8> = conn
                .query_row(
                    "SELECT api_key_enc FROM ai_providers WHERE provider = 'openai'",
                    [],
                    |row| row.get(0),
                )
                .expect("query raw blob");
            assert!(!raw_blob.is_empty());
            assert!(
                !raw_blob
                    .windows(plaintext_key.len())
                    .any(|w| w == plaintext_key.as_bytes()),
                "SQLite api_key_enc must never contain plaintext API key bytes"
            );
        }

        // Masked getter returns masked_key only; secret getter decrypts and redacts Debug.
        let masked = storage.get_ai_provider_config_masked("openai").unwrap();
        assert!(masked.has_key);
        assert_eq!(masked.masked_key, "sk-••••abcd");
        assert!(!masked.masked_key.contains("supersecret"));

        let secret = storage
            .get_ai_provider_secret("openai")
            .unwrap()
            .expect("secret config exists");
        assert_eq!(secret.api_key, plaintext_key);
        let debug_str = format!("{secret:?}");
        assert!(!debug_str.contains(plaintext_key));
        assert!(debug_str.contains("[REDACTED]"));

        // Passing None preserves existing encrypted key while updating base_url & model.
        let updated = storage
            .save_ai_provider_config(
                "openai",
                "https://custom.proxy.example/v1",
                None,
                "gpt-4.1-mini",
            )
            .expect("update without key");
        assert!(updated.has_key);
        assert_eq!(updated.masked_key, "sk-••••abcd");
        assert_eq!(updated.base_url, "https://custom.proxy.example/v1");
        assert_eq!(updated.selected_model, "gpt-4.1-mini");

        let secret_after = storage
            .get_ai_provider_secret("openai")
            .unwrap()
            .expect("secret still exists");
        assert_eq!(secret_after.api_key, plaintext_key);
        assert_eq!(secret_after.selected_model, "gpt-4.1-mini");

        // Passing Some("") clears api_key_enc to NULL.
        let cleared = storage
            .save_ai_provider_config(
                "openai",
                "https://api.openai.com/v1",
                Some(""),
                "gpt-4.1-mini",
            )
            .expect("clear key");
        assert!(!cleared.has_key);
        assert_eq!(cleared.masked_key, "");

        {
            let conn = storage.lock_conn().unwrap();
            let raw_blob: Option<Vec<u8>> = conn
                .query_row(
                    "SELECT api_key_enc FROM ai_providers WHERE provider = 'openai'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(raw_blob.is_none());
        }
        let secret_cleared = storage
            .get_ai_provider_secret("openai")
            .unwrap()
            .expect("row still exists with empty key");
        assert!(secret_cleared.api_key.is_empty());
    }

    #[test]
    fn ai_conversations_messages_ordering_and_cascade_delete() {
        let storage = Storage::open_in_memory().expect("in-memory db");

        let c1 = storage
            .create_ai_conversation("First Chat", "gemini", "gemini-2.5-flash")
            .expect("create c1");
        let c2 = storage
            .create_ai_conversation("Second Chat", "claude", "claude-3-7-sonnet")
            .expect("create c2");

        let m1 = storage
            .append_ai_message(c1.id, "user", "Hello AI")
            .expect("append m1");
        let m2 = storage
            .append_ai_message(c1.id, "assistant", "Hello human!")
            .expect("append m2");
        let m3 = storage
            .append_ai_message(c1.id, "user", "Summarize Rust")
            .expect("append m3");
        storage
            .append_ai_message(c2.id, "user", "Claude question")
            .expect("append c2 msg");

        let c1_msgs = storage.list_ai_messages(c1.id).unwrap();
        assert_eq!(c1_msgs.len(), 3);
        assert_eq!(c1_msgs[0].id, m1.id);
        assert_eq!(c1_msgs[0].role, "user");
        assert_eq!(c1_msgs[0].content, "Hello AI");
        assert_eq!(c1_msgs[1].id, m2.id);
        assert_eq!(c1_msgs[1].role, "assistant");
        assert_eq!(c1_msgs[2].id, m3.id);
        assert_eq!(c1_msgs[2].content, "Summarize Rust");

        let convs = storage.list_ai_conversations().unwrap();
        assert_eq!(convs.len(), 2);

        // Invalid message role rejected.
        assert!(storage.append_ai_message(c1.id, "hacker", "nope").is_err());

        // Deleting c1 cascades to c1's ai_messages while leaving c2 untouched.
        assert!(storage.delete_ai_conversation(c1.id).unwrap());
        assert!(!storage.delete_ai_conversation(c1.id).unwrap());
        assert!(storage.list_ai_messages(c1.id).unwrap().is_empty());

        let remaining_convs = storage.list_ai_conversations().unwrap();
        assert_eq!(remaining_convs.len(), 1);
        assert_eq!(remaining_convs[0].id, c2.id);
        assert_eq!(storage.list_ai_messages(c2.id).unwrap().len(), 1);
    }

    #[test]
    fn restore_session_on_startup_setting_default_and_toggle() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        assert!(storage.get_settings().unwrap().restore_session_on_startup);

        storage.set_restore_session_on_startup(false).unwrap();
        assert!(!storage.get_settings().unwrap().restore_session_on_startup);

        storage.set_restore_session_on_startup(true).unwrap();
        assert!(storage.get_settings().unwrap().restore_session_on_startup);
    }

    #[test]
    fn session_tabs_save_load_clear_and_cap_roundtrip() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        assert!(storage.load_session_tabs().unwrap().is_empty());

        let tabs = vec![
            SessionTab {
                url: "https://example.com".to_string(),
                title: "Example".to_string(),
                pinned: true,
                is_active: false,
            },
            SessionTab {
                url: "   ".to_string(),
                title: "Blank ignored".to_string(),
                pinned: false,
                is_active: false,
            },
            SessionTab {
                url: "https://rust-lang.org".to_string(),
                title: "Rust".to_string(),
                pinned: false,
                is_active: true,
            },
            SessionTab {
                url: "https://crates.io".to_string(),
                title: "Crates".to_string(),
                pinned: false,
                is_active: true,
            },
        ];
        storage.save_session_tabs(&tabs).unwrap();

        let loaded = storage.load_session_tabs().unwrap();
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].url, "https://example.com");
        assert!(loaded[0].pinned);
        assert!(!loaded[0].is_active);
        assert_eq!(loaded[1].url, "https://rust-lang.org");
        assert!(loaded[1].is_active);
        assert_eq!(loaded[2].url, "https://crates.io");
        assert!(!loaded[2].is_active);

        let many: Vec<SessionTab> = (0..(MAX_SESSION_TABS + 10))
            .map(|i| SessionTab {
                url: format!("https://example.com/{i}"),
                title: format!("Tab {i}"),
                pinned: i == 0,
                is_active: i == 1,
            })
            .collect();
        storage.save_session_tabs(&many).unwrap();
        let capped = storage.load_session_tabs().unwrap();
        assert_eq!(capped.len(), MAX_SESSION_TABS);
        assert_eq!(capped[0].url, "https://example.com/0");
        assert_eq!(capped[MAX_SESSION_TABS - 1].url, format!("https://example.com/{}", MAX_SESSION_TABS - 1));

        storage.clear_session_tabs().unwrap();
        assert!(storage.load_session_tabs().unwrap().is_empty());
    }

    #[test]
    fn v5_settings_validation_clamping_and_getters() {
        let temp = TempDb::new("v5_settings");
        {
            let storage = Storage::open(&temp.db_path).expect("open db");
            assert_eq!(storage.get_tab_layout().unwrap(), "vertical");
            assert_eq!(storage.get_google_client_id().unwrap(), "");
            assert!(!storage.get_local_api_enabled().unwrap());
            assert_eq!(storage.get_local_api_port().unwrap(), 19845);

            assert!(storage.set_tab_layout("diagonal").is_err());
            storage.set_tab_layout("  HORIZONTAL ").unwrap();
            assert_eq!(storage.get_tab_layout().unwrap(), "horizontal");

            storage.set_google_client_id("  client-id-123  ").unwrap();
            assert_eq!(storage.get_google_client_id().unwrap(), "client-id-123");

            storage.set_local_api_enabled(true).unwrap();
            assert!(storage.get_local_api_enabled().unwrap());

            // Port below 1024 clamps to 1024.
            storage.set_local_api_port(80).unwrap();
            assert_eq!(storage.get_local_api_port().unwrap(), 1024);

            storage.set_local_api_port(65535).unwrap();
            assert_eq!(storage.get_local_api_port().unwrap(), 65535);
        }

        let reopened = Storage::open(&temp.db_path).expect("reopen db");
        let loaded = reopened.get_settings().unwrap();
        assert_eq!(loaded.tab_layout, "horizontal");
        assert_eq!(loaded.google_client_id, "client-id-123");
        assert!(loaded.local_api_enabled);
        assert_eq!(loaded.local_api_port, 65535);
    }

    #[test]
    fn legacy_db_migration_adds_profile_id_and_preserves_rows() {
        let temp = TempDb::new("legacy_migration");
        std::fs::create_dir_all(temp.db_path.parent().unwrap()).unwrap();

        // Create a legacy v4 database without `profile_id` on bookmarks, history, session_tabs.
        {
            let conn = Connection::open(&temp.db_path).expect("create legacy db");
            conn.execute_batch(
                "CREATE TABLE bookmarks (
                    id         INTEGER PRIMARY KEY AUTOINCREMENT,
                    url        TEXT NOT NULL UNIQUE,
                    title      TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE history (
                    id         INTEGER PRIMARY KEY AUTOINCREMENT,
                    url        TEXT NOT NULL,
                    title      TEXT NOT NULL,
                    visited_at INTEGER NOT NULL
                );
                CREATE TABLE session_tabs (
                    position  INTEGER PRIMARY KEY,
                    url       TEXT NOT NULL,
                    title     TEXT NOT NULL DEFAULT '',
                    pinned    INTEGER NOT NULL DEFAULT 0,
                    is_active INTEGER NOT NULL DEFAULT 0
                );
                INSERT INTO bookmarks (id, url, title, created_at)
                    VALUES (7, 'https://legacy.example', 'Legacy Bookmark', 1700000001);
                INSERT INTO history (id, url, title, visited_at)
                    VALUES (11, 'https://legacy.example/page', 'Legacy Visit', 1700000002);
                INSERT INTO session_tabs (position, url, title, pinned, is_active)
                    VALUES (0, 'https://legacy.example/tab', 'Legacy Tab', 1, 1);",
            )
            .expect("seed legacy schema");
        }

        // Open via Storage::open -> runs SCHEMA_SQL + run_migrations.
        let storage = Storage::open(&temp.db_path).expect("migrate legacy db");

        // Default profile exists automatically.
        let default_profile = storage
            .get_profile(DEFAULT_PROFILE_ID)
            .unwrap()
            .expect("default profile seeded");
        assert_eq!(default_profile.name, "Default");
        assert_eq!(default_profile.color, "#3b82f6");
        assert_eq!(default_profile.fingerprint_seed, 0);

        // Legacy rows are preserved under 'default' profile_id.
        let bookmarks = storage.list_bookmarks().unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].id, 7);
        assert_eq!(bookmarks[0].url, "https://legacy.example");

        let history = storage.list_recent_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, 11);
        assert_eq!(history[0].url, "https://legacy.example/page");

        let tabs = storage.load_session_tabs().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].url, "https://legacy.example/tab");
        assert!(tabs[0].pinned);

        // Verify migration indexes and that a second profile can bookmark the same URL and save position 0.
        {
            let conn = storage.lock_conn().unwrap();
            let idx_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master
                     WHERE type = 'index' AND name IN ('idx_history_profile_visited', 'idx_bookmarks_profile')",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(idx_count, 2);
        }

        let work = storage
            .create_profile(&NewProfileInput {
                name: "Work".to_string(),
                ..Default::default()
            })
            .unwrap();
        storage
            .add_bookmark_for_profile(&work.id, "https://legacy.example", "Work Copy")
            .expect("second profile can bookmark same URL after migration");
        storage
            .save_session_tabs_for_profile(
                &work.id,
                &[SessionTab {
                    url: "https://work.example".to_string(),
                    title: "Work Tab".to_string(),
                    pinned: false,
                    is_active: true,
                }],
            )
            .expect("second profile can save position 0 tab after migration");

        assert_eq!(storage.list_bookmarks().unwrap().len(), 1);
        assert_eq!(storage.list_bookmarks_for_profile(&work.id).unwrap().len(), 1);
        assert_eq!(storage.load_session_tabs().unwrap()[0].url, "https://legacy.example/tab");
        assert_eq!(
            storage.load_session_tabs_for_profile(&work.id).unwrap()[0].url,
            "https://work.example"
        );
    }

    #[test]
    fn profiles_groups_clone_batch_create_and_cannot_delete_default() {
        let storage = Storage::open_in_memory().expect("in-memory db");

        // Cannot delete default profile.
        assert!(matches!(
            storage.delete_profile(DEFAULT_PROFILE_ID),
            Err(StorageError::CannotDeleteDefaultProfile)
        ));

        let grp = storage
            .create_profile_group("E-Commerce", Some("#10b981"))
            .expect("create group");
        assert_eq!(grp.name, "E-Commerce");
        assert_eq!(grp.color, "#10b981");
        assert_eq!(storage.list_profile_groups().unwrap().len(), 1);

        let updated_grp = storage
            .update_profile_group(&grp.id, "Stores", "#f59e0b")
            .unwrap()
            .expect("updated group");
        assert_eq!(updated_grp.name, "Stores");
        assert_eq!(updated_grp.color, "#f59e0b");

        let p1 = storage
            .create_profile(&NewProfileInput {
                name: "Shop US".to_string(),
                group_id: Some(grp.id.clone()),
                tags: vec!["us".to_string(), "vip".to_string()],
                color: Some("#ec4899".to_string()),
                notes: Some("Primary store account".to_string()),
                proxy_id: None,
                fingerprint_seed: None,
                fingerprint_json: Some(r#"{"os":"windows","cores":8}"#.to_string()),
                sync_enabled: true,
            })
            .expect("create p1");
        assert_ne!(p1.fingerprint_seed, 0);
        assert_eq!(p1.tags, vec!["us", "vip"]);
        assert!(p1.sync_enabled);
        assert!(p1.last_opened_at.is_none());

        assert!(storage.touch_last_opened(&p1.id).unwrap());
        let p1_opened = storage.get_profile(&p1.id).unwrap().unwrap();
        assert!(p1_opened.last_opened_at.is_some());

        // Clone gets a fresh id and fresh fingerprint_seed while preserving settings.
        let cloned = storage
            .clone_profile(&p1.id, "Shop US Clone")
            .expect("clone p1");
        assert_ne!(cloned.id, p1.id);
        assert_ne!(cloned.fingerprint_seed, p1.fingerprint_seed);
        assert_eq!(cloned.name, "Shop US Clone");
        assert_eq!(cloned.group_id, p1.group_id);
        assert_eq!(cloned.tags, p1.tags);
        assert_eq!(cloned.fingerprint_json, p1.fingerprint_json);
        assert!(cloned.last_opened_at.is_none());

        // Update profile fields including clearing group_id to None.
        let p1_updated = storage
            .update_profile(
                &p1.id,
                &UpdateProfileInput {
                    name: Some("Shop US Renamed".to_string()),
                    group_id: Some(None),
                    sync_enabled: Some(false),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(p1_updated.name, "Shop US Renamed");
        assert!(p1_updated.group_id.is_none());
        assert!(!p1_updated.sync_enabled);

        // Batch create 3 profiles with unique IDs and seeds.
        let batch = storage
            .batch_create_profiles(
                "Worker",
                3,
                &NewProfileInput {
                    group_id: Some(grp.id.clone()),
                    tags: vec!["batch".to_string()],
                    ..Default::default()
                },
            )
            .expect("batch create");
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[0].name, "Worker 1");
        assert_eq!(batch[1].name, "Worker 2");
        assert_eq!(batch[2].name, "Worker 3");
        assert_ne!(batch[0].id, batch[1].id);
        assert_ne!(batch[1].fingerprint_seed, batch[2].fingerprint_seed);

        // Deleting a group sets member profiles' group_id to NULL via ON DELETE SET NULL.
        assert!(storage.delete_profile_group(&grp.id).unwrap());
        let cloned_after_grp_del = storage.get_profile(&cloned.id).unwrap().unwrap();
        assert!(cloned_after_grp_del.group_id.is_none());

        // Deleting a non-default profile succeeds.
        assert!(storage.delete_profile(&cloned.id).unwrap());
        assert!(storage.get_profile(&cloned.id).unwrap().is_none());

        // Default profile is always listed first.
        let all = storage.list_profiles().unwrap();
        assert_eq!(all[0].id, DEFAULT_PROFILE_ID);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn proxy_crud_dpapi_password_roundtrip_and_redacted_debug() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        let plaintext_pw = "super-secret-proxy-pass-9911";

        let created = storage
            .create_proxy(
                "US Residential",
                "SOCKS5",
                "proxy.example.com",
                1080,
                "alice",
                Some(plaintext_pw),
            )
            .expect("create proxy");
        assert_eq!(created.scheme, "socks5");
        assert_eq!(created.port, 1080);
        assert!(created.has_password);

        // Verify raw SQLite blob is DPAPI-encrypted (never contains plaintext).
        {
            let conn = storage.lock_conn().unwrap();
            let raw_blob: Vec<u8> = conn
                .query_row(
                    "SELECT password_enc FROM proxies WHERE id = ?1",
                    params![created.id],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!raw_blob.is_empty());
            assert!(
                !raw_blob
                    .windows(plaintext_pw.len())
                    .any(|w| w == plaintext_pw.as_bytes()),
                "proxies.password_enc must never contain plaintext password bytes"
            );
        }

        // Secret getter decrypts password and redacts Debug output.
        let secret = storage
            .get_proxy_secret(&created.id)
            .unwrap()
            .expect("secret exists");
        assert_eq!(secret.password, plaintext_pw);
        let debug_str = format!("{secret:?}");
        assert!(!debug_str.contains(plaintext_pw));
        assert!(debug_str.contains("[REDACTED]"));

        // Update with None preserves existing encrypted password.
        let updated = storage
            .update_proxy(
                &created.id,
                "US Resi Updated",
                "http",
                "proxy2.example.com",
                8080,
                "alice",
                None,
            )
            .unwrap()
            .unwrap();
        assert!(updated.has_password);
        assert_eq!(updated.scheme, "http");
        assert_eq!(
            storage.get_proxy_secret(&created.id).unwrap().unwrap().password,
            plaintext_pw
        );

        // Update health telemetry.
        assert!(
            storage
                .update_proxy_health(&created.id, "203.0.113.42", "US", "America/New_York", Some(45))
                .unwrap()
        );
        let pub_after_health = storage.get_proxy_public(&created.id).unwrap().unwrap();
        assert_eq!(pub_after_health.last_ip, "203.0.113.42");
        assert_eq!(pub_after_health.last_country, "US");
        assert_eq!(pub_after_health.last_timezone, "America/New_York");
        assert_eq!(pub_after_health.last_latency_ms, Some(45));

        // Update with Some("") clears password_enc.
        let cleared = storage
            .update_proxy(
                &created.id,
                "US Resi No Auth",
                "http",
                "proxy2.example.com",
                8080,
                "",
                Some(""),
            )
            .unwrap()
            .unwrap();
        assert!(!cleared.has_password);
        assert!(
            storage
                .get_proxy_secret(&created.id)
                .unwrap()
                .unwrap()
                .password
                .is_empty()
        );

        assert_eq!(storage.list_proxies_public().unwrap().len(), 1);
        assert!(storage.delete_proxy(&created.id).unwrap());
        assert!(storage.list_proxies_public().unwrap().is_empty());
    }

    #[test]
    fn scoped_history_bookmarks_and_session_tabs_isolation() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        let work = storage
            .create_profile(&NewProfileInput {
                name: "Work".to_string(),
                ..Default::default()
            })
            .unwrap();

        // Bookmarks are isolated between 'default' and 'work'.
        storage
            .add_bookmark("https://shared.example", "Default Title")
            .unwrap();
        storage
            .add_bookmark_for_profile(&work.id, "https://shared.example", "Work Title")
            .unwrap();
        storage
            .add_bookmark_for_profile(&work.id, "https://work-only.example", "Work Only")
            .unwrap();

        assert_eq!(storage.list_bookmarks().unwrap().len(), 1);
        assert_eq!(storage.list_bookmarks().unwrap()[0].title, "Default Title");
        assert!(!storage.is_bookmarked("https://work-only.example").unwrap());

        let work_bookmarks = storage.list_bookmarks_for_profile(&work.id).unwrap();
        assert_eq!(work_bookmarks.len(), 2);
        assert!(storage
            .is_bookmarked_for_profile(&work.id, "https://work-only.example")
            .unwrap());

        // History is isolated between 'default' and 'work'.
        storage
            .record_visit("https://default-news.example", "Default News")
            .unwrap();
        storage
            .record_visit_for_profile(&work.id, "https://work-docs.example", "Work Docs")
            .unwrap();

        assert_eq!(storage.list_recent_history(10).unwrap().len(), 1);
        assert_eq!(
            storage.list_recent_history(10).unwrap()[0].url,
            "https://default-news.example"
        );
        assert!(storage.search_history("Work Docs", 10).unwrap().is_empty());

        let work_hist = storage.search_history_for_profile(&work.id, "Docs", 10).unwrap();
        assert_eq!(work_hist.len(), 1);
        assert_eq!(work_hist[0].url, "https://work-docs.example");

        // Clearing work history does not affect default profile history.
        storage.clear_history_for_profile(&work.id).unwrap();
        assert!(storage
            .list_history_for_profile(&work.id, None, 10)
            .unwrap()
            .is_empty());
        assert_eq!(storage.list_recent_history(10).unwrap().len(), 1);

        // Session tabs are isolated between profiles.
        storage
            .save_session_tabs(&[SessionTab {
                url: "https://default.tab".to_string(),
                title: "Default".to_string(),
                pinned: false,
                is_active: true,
            }])
            .unwrap();
        storage
            .save_session_tabs_for_profile(
                &work.id,
                &[SessionTab {
                    url: "https://work.tab".to_string(),
                    title: "Work".to_string(),
                    pinned: true,
                    is_active: true,
                }],
            )
            .unwrap();

        assert_eq!(storage.load_session_tabs().unwrap()[0].url, "https://default.tab");
        assert_eq!(
            storage.load_session_tabs_for_profile(&work.id).unwrap()[0].url,
            "https://work.tab"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn sync_account_dpapi_tokens_tombstones_and_api_token_roundtrip() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        let refresh = "1//0gRefreshTokenSuperSecretXYZ";
        let access = "ya29.a0AccessTokenSuperSecretABC";

        let public = storage
            .upsert_sync_account(&UpsertSyncAccountInput {
                provider: "google_drive".to_string(),
                email: "alice@example.com".to_string(),
                display_name: "Alice".to_string(),
                avatar_url: "https://example.com/avatar.png".to_string(),
                refresh_token: Some(refresh.to_string()),
                access_token: Some(access.to_string()),
                expires_at: 1_800_000_000,
                passphrase_salt: Some(vec![1, 2, 3, 4, 5, 6, 7, 8]),
                last_sync_at: Some(1_799_000_000),
            })
            .expect("upsert sync account");
        assert_eq!(public.email, "alice@example.com");
        assert!(public.has_refresh_token);
        assert!(public.has_access_token);
        assert!(public.has_passphrase_salt);

        // Verify raw blobs in SQLite do not contain plaintext tokens.
        {
            let conn = storage.lock_conn().unwrap();
            let (raw_refresh, raw_access): (Vec<u8>, Vec<u8>) = conn
                .query_row(
                    "SELECT refresh_token_enc, access_token_enc FROM sync_accounts WHERE provider = 'google_drive'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert!(!raw_refresh.windows(refresh.len()).any(|w| w == refresh.as_bytes()));
            assert!(!raw_access.windows(access.len()).any(|w| w == access.as_bytes()));
        }

        // Secret getter decrypts tokens and redacts Debug output.
        let secret = storage
            .get_sync_account_secret("google_drive")
            .unwrap()
            .expect("secret exists");
        assert_eq!(secret.refresh_token, refresh);
        assert_eq!(secret.access_token, access);
        assert_eq!(secret.passphrase_salt.as_deref(), Some(&[1, 2, 3, 4, 5, 6, 7, 8][..]));
        let debug_str = format!("{secret:?}");
        assert!(!debug_str.contains(refresh));
        assert!(!debug_str.contains(access));
        assert!(debug_str.contains("[REDACTED]"));

        // Clear sync account removes it.
        assert!(storage.clear_sync_account("google_drive").unwrap());
        assert!(storage.get_sync_account_public("google_drive").unwrap().is_none());

        // Tombstones record, list_since, and prune.
        let t1 = storage
            .record_sync_tombstone("bookmark", "https://deleted.example", DEFAULT_PROFILE_ID)
            .unwrap();
        let t2 = storage
            .record_sync_tombstone("profile", "prf_123", "prf_123")
            .unwrap();
        let listed = storage.list_sync_tombstones_since(0).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.contains(&t1));
        assert!(listed.contains(&t2));

        let pruned = storage
            .prune_sync_tombstones_before(t1.deleted_at + 10)
            .unwrap();
        assert_eq!(pruned, 2);
        assert!(storage.list_sync_tombstones_since(0).unwrap().is_empty());

        // Local API token DPAPI persistence & rotation.
        let tok1 = storage.get_or_create_dpapi_token("local_api").unwrap();
        assert_eq!(tok1.len(), 64);
        let tok2 = storage.get_or_create_dpapi_token("local_api").unwrap();
        assert_eq!(tok1, tok2);
        let tok3 = storage.rotate_dpapi_token("local_api").unwrap();
        assert_eq!(tok3.len(), 64);
        assert_ne!(tok1, tok3);
        assert_eq!(storage.get_or_create_dpapi_token("local_api").unwrap(), tok3);
    }
}
