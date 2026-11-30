//! Cloud Sync (Google OAuth 2.0 PKCE + E2E Encrypted Drive `appDataFolder`) and
//! Multi-Browser / Google Takeout importer backend for BrowserRust v5.
//!
//! Security invariants:
//! - OAuth tokens are encrypted at rest with Windows DPAPI via `storage`.
//! - Sync snapshots NEVER include cookies, proxy passwords, API keys, or Incognito data.
//! - Only profiles explicitly marked `sync_enabled = true` are included in cloud sync.
//! - Remote sync blobs are end-to-end encrypted locally with ChaCha20-Poly1305
//!   (`PBKDF2-HMAC-SHA256`, 100,000 iterations) before leaving the device.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coccoc_import::{
    ProfileSummary, discover_all_browser_profiles, parse_google_takeout_history_file,
    preview_profile,
};
use serde::{Deserialize, Serialize};
use storage::{
    ImportCounts, ImportedBookmark, ImportedHistoryEntry, Storage, UpsertSyncAccountInput,
};
use sync_core::{
    DriveSyncClient, LoopbackCallbackServer, PkceChallenge, SyncBookmark, SyncHistoryItem,
    SyncProfileMeta, SyncSnapshot, SyncTombstoneRecord, build_auth_url, decrypt_profile_backup,
    encrypt_profile_backup, exchange_code, fetch_userinfo, merge_snapshots, open_in_system_browser,
    refresh_access_token, revoke_token,
};
use url::Url;

/// Canonical provider key for Google Drive E2E sync in `storage`.
pub const GOOGLE_SYNC_PROVIDER: &str = "google";

/// Encrypted snapshot filename stored inside Google Drive's hidden `appDataFolder`.
pub const DRIVE_SYNC_FILENAME: &str = "browserrust-sync-v1.enc";

/// Maximum wait time for the user to complete Google OAuth 2.0 consent in the system browser.
const OAUTH_CALLBACK_TIMEOUT_SECS: u64 = 180;

/// Refresh OAuth access tokens slightly before expiry to avoid mid-sync 401 failures.
const TOKEN_REFRESH_SKEW_SECS: i64 = 60;

/// Maximum number of recent history rows exported per opted-in profile.
const MAX_HISTORY_PER_PROFILE: usize = 5_000;

/// Maximum number of sample titles/URLs included in an import preview.
const PREVIEW_SAMPLE_LIMIT: usize = 5;

/// Allowlist of non-sensitive browser settings permitted in cloud sync snapshots.
const SAFE_SYNC_SETTING_KEYS: &[&str] = &[
    "adblock_enabled",
    "default_search_engine",
    "tab_layout",
    "translate_target_lang",
];

static SHARED_HTTP_OWNER: OnceLock<Result<ai_core::AiClient, String>> = OnceLock::new();

fn shared_http_owner() -> Result<&'static ai_core::AiClient, String> {
    SHARED_HTTP_OWNER
        .get_or_init(|| {
            ai_core::AiClient::new()
                .map_err(|err| format!("failed to initialize sync HTTP client: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_http_url(raw: &str) -> bool {
    Url::parse(raw)
        .map(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .unwrap_or(false)
}

fn is_safe_sync_setting(key: &str) -> bool {
    SAFE_SYNC_SETTING_KEYS.contains(&key)
}

// -----------------------------------------------------------------------------
// UI / IPC View Types
// -----------------------------------------------------------------------------

/// UI-safe Google Sync account and operation status (never contains OAuth tokens or passphrases).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncStatusView {
    pub signed_in: bool,
    pub email: String,
    pub display_name: String,
    pub avatar_url: String,
    pub last_sync_at: i64,
    pub syncing: bool,
    pub has_client_id: bool,
    pub last_error: Option<String>,
}

/// Summary returned after completing a full E2E encrypted Drive sync cycle.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncOutcome {
    pub bookmarks_merged: usize,
    pub history_merged: usize,
    pub profiles_merged: usize,
    pub synced_at: i64,
}

/// A local Chromium-based browser profile discovered for read-only import.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredBrowserSourceView {
    pub browser: String,
    pub profile_dir: String,
    pub display_name: String,
    pub path: String,
}

/// Read-only preview of bookmarks and history available in a browser profile before committing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportPreviewView {
    pub source_label: String,
    pub bookmarks_count: usize,
    pub history_count: usize,
    pub sample_bookmarks: Vec<String>,
    pub sample_history: Vec<String>,
}

/// Idempotent commit counts returned after importing browser or Takeout data into a profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportCommitResultView {
    pub bookmarks_added: usize,
    pub bookmarks_skipped: usize,
    pub history_added: usize,
    pub history_skipped: usize,
}

impl From<ImportCounts> for ImportCommitResultView {
    fn from(counts: ImportCounts) -> Self {
        Self {
            bookmarks_added: counts.bookmarks_added,
            bookmarks_skipped: counts.bookmarks_skipped,
            history_added: counts.history_added,
            history_skipped: counts.history_skipped,
        }
    }
}

// -----------------------------------------------------------------------------
// Tokio Runtime Helper for Sync Operations
// -----------------------------------------------------------------------------

/// Dedicated lightweight multi-threaded Tokio runtime for background sync & OAuth tasks.
pub struct SyncRuntime {
    runtime: tokio::runtime::Runtime,
}

impl SyncRuntime {
    /// Creates a 2-thread Tokio runtime dedicated to sync network operations.
    pub fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("browserrust-sync")
            .enable_all()
            .build()
            .map_err(|err| format!("failed to create sync runtime: {err}"))?;
        Ok(Self { runtime })
    }

    /// Returns a clonable handle to the underlying Tokio runtime.
    #[allow(dead_code)]
    pub fn handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    /// Spawns an async task on the sync runtime without blocking the caller.
    pub fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime.spawn(future)
    }

    /// Executes an async sync future to completion on the sync runtime.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    /// Blocking wrapper around [`run_google_sign_in`].
    #[allow(dead_code)]
    pub fn sign_in_blocking(
        &self,
        client_id: String,
        storage: Arc<Storage>,
    ) -> Result<SyncStatusView, String> {
        self.block_on(run_google_sign_in(client_id, storage))
    }

    /// Blocking wrapper around [`run_google_sign_out`].
    #[allow(dead_code)]
    pub fn sign_out_blocking(&self, storage: Arc<Storage>) -> Result<(), String> {
        self.block_on(run_google_sign_out(storage))
    }

    /// Blocking wrapper around [`run_sync_now`].
    #[allow(dead_code)]
    pub fn sync_now_blocking(
        &self,
        storage: Arc<Storage>,
        passphrase: String,
        client_id: String,
    ) -> Result<SyncOutcome, String> {
        self.block_on(run_sync_now(storage, passphrase, client_id))
    }
}

// -----------------------------------------------------------------------------
// Sync Status Helper
// -----------------------------------------------------------------------------

/// Reads UI-safe Google Sync account status and `google_client_id` presence from `storage`.
pub fn current_sync_status(
    storage: &Storage,
    syncing: bool,
    last_error: Option<String>,
) -> SyncStatusView {
    let has_client_id = storage
        .get_settings()
        .map(|s| !s.google_client_id.trim().is_empty())
        .unwrap_or(false);

    match storage.get_sync_account_public(GOOGLE_SYNC_PROVIDER) {
        Ok(Some(account)) => {
            let signed_in = !account.email.trim().is_empty()
                && (account.has_refresh_token || account.has_access_token);
            SyncStatusView {
                signed_in,
                email: account.email,
                display_name: account.display_name,
                avatar_url: account.avatar_url,
                last_sync_at: account.last_sync_at,
                syncing,
                has_client_id,
                last_error,
            }
        }
        Ok(None) | Err(_) => SyncStatusView {
            signed_in: false,
            email: String::new(),
            display_name: String::new(),
            avatar_url: String::new(),
            last_sync_at: 0,
            syncing,
            has_client_id,
            last_error,
        },
    }
}

// -----------------------------------------------------------------------------
// Google OAuth 2.0 PKCE Sign-In / Sign-Out
// -----------------------------------------------------------------------------

/// Runs the desktop Google OAuth 2.0 Authorization Code + PKCE (`S256`) loopback flow,
/// stores DPAPI-encrypted OAuth tokens in `storage`, and returns the updated UI-safe status.
pub async fn run_google_sign_in(
    client_id: String,
    storage: Arc<Storage>,
) -> Result<SyncStatusView, String> {
    let client_id = client_id.trim().to_string();
    if client_id.is_empty() {
        return Err("Google OAuth client_id must be configured before signing in".to_string());
    }

    let server = LoopbackCallbackServer::bind()
        .await
        .map_err(|err| format!("failed to start OAuth loopback listener: {err}"))?;
    let redirect_uri = server.redirect_uri().to_string();

    let pkce = PkceChallenge::generate()
        .map_err(|err| format!("failed to generate PKCE challenge: {err}"))?;

    let auth_url = build_auth_url(&client_id, &redirect_uri, &pkce)
        .map_err(|err| format!("failed to build Google authorization URL: {err}"))?;

    open_in_system_browser(&auth_url)
        .map_err(|err| format!("failed to open system browser for Google sign-in: {err}"))?;

    let code = server
        .wait_for_code(&pkce.state, Duration::from_secs(OAUTH_CALLBACK_TIMEOUT_SECS))
        .await
        .map_err(|err| format!("Google sign-in did not complete: {err}"))?;

    let http = shared_http_owner()?.http_client();
    let token_response = exchange_code(
        http,
        &client_id,
        None,
        &code,
        &redirect_uri,
        &pkce.code_verifier,
    )
    .await
    .map_err(|err| format!("failed to exchange OAuth authorization code: {err}"))?;

    let userinfo = fetch_userinfo(http, &token_response.access_token)
        .await
        .map_err(|err| format!("failed to fetch Google account profile: {err}"))?;

    let email = userinfo
        .email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or(&userinfo.sub)
        .to_string();
    let display_name = userinfo
        .name
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let avatar_url = userinfo
        .picture
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    let expires_at = now_unix_secs()
        .saturating_add(i64::try_from(token_response.expires_in).unwrap_or(3600));

    let refresh_token = token_response
        .refresh_token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    storage
        .upsert_sync_account(&UpsertSyncAccountInput {
            provider: GOOGLE_SYNC_PROVIDER.to_string(),
            email,
            display_name,
            avatar_url,
            refresh_token,
            access_token: Some(token_response.access_token),
            expires_at,
            passphrase_salt: None,
            last_sync_at: None,
        })
        .map_err(|err| format!("failed to persist encrypted sync account: {err}"))?;

    Ok(current_sync_status(&storage, false, None))
}

/// Revokes the stored Google OAuth token (best-effort) and clears local sync credentials.
pub async fn run_google_sign_out(storage: Arc<Storage>) -> Result<(), String> {
    let secret = storage
        .get_sync_account_secret(GOOGLE_SYNC_PROVIDER)
        .map_err(|err| format!("failed to read sync account for sign-out: {err}"))?;

    if let Some(account) = secret {
        let token_to_revoke = if !account.refresh_token.trim().is_empty() {
            Some(account.refresh_token.as_str())
        } else if !account.access_token.trim().is_empty() {
            Some(account.access_token.as_str())
        } else {
            None
        };

        if let Some(token) = token_to_revoke {
            if let Ok(owner) = shared_http_owner() {
                let _ = revoke_token(owner.http_client(), token).await;
            }
        }
    }

    storage
        .clear_sync_account(GOOGLE_SYNC_PROVIDER)
        .map_err(|err| format!("failed to clear local sync account: {err}"))?;

    Ok(())
}

// -----------------------------------------------------------------------------
// E2E Encrypted Google Drive Sync
// -----------------------------------------------------------------------------

/// Builds a local [`SyncSnapshot`] exclusively from profiles opted into cloud sync
/// (`sync_enabled == true`).
///
/// Explicitly excludes:
/// - Profiles with `sync_enabled == false`
/// - Ephemeral Incognito sessions
/// - Cookies, proxy passwords, API keys, and sensitive settings
pub fn build_local_snapshot(storage: &Storage) -> Result<SyncSnapshot, String> {
    let now = now_unix_secs();
    let all_profiles = storage
        .list_profiles()
        .map_err(|err| format!("failed to list profiles for sync: {err}"))?;

    let mut opted_in_ids: HashSet<String> = HashSet::new();
    let mut profiles: Vec<SyncProfileMeta> = Vec::new();
    let mut bookmarks: Vec<SyncBookmark> = Vec::new();
    let mut history: Vec<SyncHistoryItem> = Vec::new();

    for profile in all_profiles {
        if !profile.sync_enabled || profile.id.eq_ignore_ascii_case("incognito") {
            continue;
        }

        opted_in_ids.insert(profile.id.clone());
        profiles.push(SyncProfileMeta {
            id: profile.id.clone(),
            name: profile.name.clone(),
            color: Some(profile.color.clone()),
            icon: None,
            updated_at: profile.updated_at,
        });

        let profile_bookmarks = storage
            .list_bookmarks_for_profile(&profile.id)
            .map_err(|err| {
                format!(
                    "failed to list bookmarks for profile `{}`: {err}",
                    profile.id
                )
            })?;
        for bm in profile_bookmarks {
            bookmarks.push(SyncBookmark {
                profile_id: profile.id.clone(),
                url: bm.url,
                title: bm.title,
                folder: None,
                updated_at: bm.created_at,
            });
        }

        let profile_history = storage
            .list_history_for_profile(&profile.id, None, MAX_HISTORY_PER_PROFILE)
            .map_err(|err| {
                format!("failed to list history for profile `{}`: {err}", profile.id)
            })?;

        let mut aggregated: HashMap<String, SyncHistoryItem> = HashMap::new();
        for entry in profile_history {
            aggregated
                .entry(entry.url.clone())
                .and_modify(|item| {
                    item.visit_count = item.visit_count.saturating_add(1);
                    if entry.visited_at > item.last_visited_at {
                        item.last_visited_at = entry.visited_at;
                        item.title = entry.title.clone();
                    }
                })
                .or_insert_with(|| SyncHistoryItem {
                    profile_id: profile.id.clone(),
                    url: entry.url,
                    title: entry.title,
                    visit_count: 1,
                    last_visited_at: entry.visited_at,
                });
        }
        history.extend(aggregated.into_values());
    }

    bookmarks.sort_by(|a, b| {
        a.profile_id
            .cmp(&b.profile_id)
            .then_with(|| a.url.cmp(&b.url))
    });
    history.sort_by(|a, b| {
        a.profile_id
            .cmp(&b.profile_id)
            .then_with(|| a.url.cmp(&b.url))
    });
    profiles.sort_by(|a, b| a.id.cmp(&b.id));

    let browser_settings = storage
        .get_settings()
        .map_err(|err| format!("failed to read settings for sync: {err}"))?;
    let mut settings: HashMap<String, (String, i64)> = HashMap::with_capacity(4);
    settings.insert(
        "adblock_enabled".to_string(),
        (browser_settings.adblock_enabled.to_string(), now),
    );
    settings.insert(
        "default_search_engine".to_string(),
        (
            browser_settings.default_search_engine.as_str().to_string(),
            now,
        ),
    );
    settings.insert("tab_layout".to_string(), (browser_settings.tab_layout, now));
    settings.insert(
        "translate_target_lang".to_string(),
        (browser_settings.translate_target_lang, now),
    );

    let raw_tombstones = storage
        .list_sync_tombstones_since(0)
        .map_err(|err| format!("failed to list sync tombstones: {err}"))?;
    let mut tombstones: Vec<SyncTombstoneRecord> = Vec::new();
    for t in raw_tombstones {
        match t.entity_type.trim().to_ascii_lowercase().as_str() {
            "bookmark" => {
                if opted_in_ids.contains(&t.profile_id) {
                    tombstones.push(SyncTombstoneRecord::bookmark(
                        &t.profile_id,
                        &t.entity_key,
                        t.deleted_at,
                    ));
                }
            }
            "history" => {
                if opted_in_ids.contains(&t.profile_id) {
                    tombstones.push(SyncTombstoneRecord::history(
                        &t.profile_id,
                        &t.entity_key,
                        t.deleted_at,
                    ));
                }
            }
            "setting" => {
                if is_safe_sync_setting(t.entity_key.trim()) {
                    tombstones.push(SyncTombstoneRecord::setting(t.entity_key, t.deleted_at));
                }
            }
            "profile" => {
                tombstones.push(SyncTombstoneRecord::profile(t.entity_key, t.deleted_at));
            }
            _ => {}
        }
    }

    Ok(SyncSnapshot {
        version: 1,
        updated_at: now,
        bookmarks,
        history,
        settings,
        profiles,
        tombstones,
    })
}

/// Runs a full E2E encrypted sync cycle against Google Drive `appDataFolder`:
/// 1. Validates passphrase and refreshes expired OAuth access token if needed.
/// 2. Builds local snapshot from opted-in profiles only.
/// 3. Downloads, decrypts, and LWW-merges any existing remote snapshot.
/// 4. Applies merged bookmarks & history back into local SQLite per opted-in profile.
/// 5. Encrypts the merged snapshot and uploads it to `appDataFolder`.
pub async fn run_sync_now(
    storage: Arc<Storage>,
    passphrase: String,
    client_id: String,
) -> Result<SyncOutcome, String> {
    if passphrase.trim().is_empty() {
        return Err("sync passphrase must not be empty".to_string());
    }

    let account = storage
        .get_sync_account_secret(GOOGLE_SYNC_PROVIDER)
        .map_err(|err| format!("failed to load sync account credentials: {err}"))?
        .ok_or_else(|| "not signed in to Google Sync".to_string())?;

    let now = now_unix_secs();
    let needs_refresh = account.access_token.trim().is_empty()
        || account.expires_at <= now.saturating_add(TOKEN_REFRESH_SKEW_SECS);

    let access_token = if needs_refresh {
        if account.refresh_token.trim().is_empty() {
            return Err("Google access token expired and no refresh token is available; please sign in again".to_string());
        }
        let trimmed_client_id = client_id.trim();
        if trimmed_client_id.is_empty() {
            return Err(
                "Google OAuth client_id is required to refresh the expired access token"
                    .to_string(),
            );
        }

        let http = shared_http_owner()?.http_client();
        let refreshed =
            refresh_access_token(http, trimmed_client_id, None, &account.refresh_token)
                .await
                .map_err(|err| format!("failed to refresh Google access token: {err}"))?;

        let new_expires_at = now_unix_secs()
            .saturating_add(i64::try_from(refreshed.expires_in).unwrap_or(3600));
        let rotated_refresh = refreshed
            .refresh_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());

        storage
            .upsert_sync_account(&UpsertSyncAccountInput {
                provider: GOOGLE_SYNC_PROVIDER.to_string(),
                email: account.email.clone(),
                display_name: account.display_name.clone(),
                avatar_url: account.avatar_url.clone(),
                refresh_token: rotated_refresh,
                access_token: Some(refreshed.access_token.clone()),
                expires_at: new_expires_at,
                passphrase_salt: None,
                last_sync_at: None,
            })
            .map_err(|err| format!("failed to save refreshed access token: {err}"))?;

        refreshed.access_token
    } else {
        account.access_token
    };

    let local_snapshot = build_local_snapshot(&storage)?;
    let drive = DriveSyncClient::new();

    let remote_file_id = drive
        .find_sync_file(&access_token, DRIVE_SYNC_FILENAME)
        .await
        .map_err(|err| format!("failed to search Google Drive appDataFolder: {err}"))?;

    let mut merged = if let Some(ref file_id) = remote_file_id {
        let encrypted_bytes = drive
            .download_file(&access_token, file_id)
            .await
            .map_err(|err| format!("failed to download remote sync snapshot: {err}"))?;

        let plaintext = decrypt_profile_backup(&passphrase, &encrypted_bytes).map_err(|err| {
            format!("failed to decrypt remote sync snapshot (verify passphrase): {err}")
        })?;

        let remote_snapshot: SyncSnapshot = serde_json::from_slice(&plaintext)
            .map_err(|err| format!("failed to decode remote sync snapshot JSON: {err}"))?;

        merge_snapshots(&local_snapshot, &remote_snapshot)
    } else {
        local_snapshot
    };

    // Apply merged bookmarks & history back into local SQLite per opted-in profile.
    let opted_in_profiles: HashSet<String> = storage
        .list_profiles()
        .map_err(|err| format!("failed to list local profiles: {err}"))?
        .into_iter()
        .filter(|p| p.sync_enabled && !p.id.eq_ignore_ascii_case("incognito"))
        .map(|p| p.id)
        .collect();

    let mut bookmarks_by_profile: HashMap<String, Vec<ImportedBookmark>> = HashMap::new();
    for bm in &merged.bookmarks {
        if opted_in_profiles.contains(&bm.profile_id) && is_http_url(&bm.url) {
            bookmarks_by_profile
                .entry(bm.profile_id.clone())
                .or_default()
                .push(ImportedBookmark {
                    url: bm.url.clone(),
                    title: bm.title.clone(),
                });
        }
    }

    let mut history_by_profile: HashMap<String, Vec<ImportedHistoryEntry>> = HashMap::new();
    for item in &merged.history {
        if opted_in_profiles.contains(&item.profile_id) && is_http_url(&item.url) {
            history_by_profile
                .entry(item.profile_id.clone())
                .or_default()
                .push(ImportedHistoryEntry {
                    url: item.url.clone(),
                    title: item.title.clone(),
                    visited_at: item.last_visited_at,
                });
        }
    }

    for profile_id in &opted_in_profiles {
        let bms = bookmarks_by_profile
            .get(profile_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let hist = history_by_profile
            .get(profile_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !bms.is_empty() || !hist.is_empty() {
            storage
                .import_profile_data_for_profile(profile_id, bms, hist)
                .map_err(|err| {
                    format!("failed to apply merged sync data to profile `{profile_id}`: {err}")
                })?;
        }
    }

    let synced_at = now_unix_secs();
    merged.updated_at = merged.updated_at.max(synced_at);

    let json_bytes = serde_json::to_vec(&merged)
        .map_err(|err| format!("failed to serialize merged sync snapshot: {err}"))?;
    let encrypted_payload = encrypt_profile_backup(&passphrase, &json_bytes)
        .map_err(|err| format!("failed to encrypt sync snapshot: {err}"))?;

    drive
        .upload_or_update_file(
            &access_token,
            remote_file_id.as_deref(),
            DRIVE_SYNC_FILENAME,
            &encrypted_payload,
        )
        .await
        .map_err(|err| format!("failed to upload encrypted sync snapshot to Drive: {err}"))?;

    storage
        .update_sync_last_sync_at(GOOGLE_SYNC_PROVIDER, synced_at)
        .map_err(|err| format!("failed to update last_sync_at timestamp: {err}"))?;

    Ok(SyncOutcome {
        bookmarks_merged: merged.bookmarks.len(),
        history_merged: merged.history.len(),
        profiles_merged: merged.profiles.len(),
        synced_at,
    })
}

// -----------------------------------------------------------------------------
// Multi-Browser & Google Takeout Importer
// -----------------------------------------------------------------------------

fn profile_summary_from_path(profile_path: &Path) -> ProfileSummary {
    let name = profile_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Profile".to_string());
    ProfileSummary {
        name,
        has_bookmarks: profile_path.join("Bookmarks").is_file(),
        has_history: profile_path.join("History").is_file(),
        has_preferences: profile_path.join("Preferences").is_file(),
        path: profile_path.to_path_buf(),
    }
}

fn format_sample_label(title: &str, url: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        url.to_string()
    } else {
        format!("{trimmed} ({url})")
    }
}

/// Discovers local Chromium-based browser profiles (CocCoc, Chrome, Edge) in read-only mode.
pub fn list_browser_import_sources() -> Vec<DiscoveredBrowserSourceView> {
    discover_all_browser_profiles()
        .into_iter()
        .map(|item| {
            let browser = item.browser.display_name().to_string();
            let profile_dir = item.profile.name.clone();
            let display_name = format!("{browser} — {profile_dir}");
            DiscoveredBrowserSourceView {
                browser,
                profile_dir,
                display_name,
                path: item.profile.path.to_string_lossy().into_owned(),
            }
        })
        .collect()
}

/// Reads bookmarks and history from `profile_path` without modifying the source profile or SQLite.
pub fn preview_browser_source(profile_path: &Path) -> Result<ImportPreviewView, String> {
    let summary = profile_summary_from_path(profile_path);
    let preview = preview_profile(&summary)
        .map_err(|err| format!("failed to preview browser profile: {err}"))?;

    let sample_bookmarks = preview
        .bookmarks
        .iter()
        .take(PREVIEW_SAMPLE_LIMIT)
        .map(|b| format_sample_label(&b.title, &b.url))
        .collect();
    let sample_history = preview
        .history
        .iter()
        .take(PREVIEW_SAMPLE_LIMIT)
        .map(|h| format_sample_label(&h.title, &h.url))
        .collect();

    Ok(ImportPreviewView {
        source_label: preview.profile_name,
        bookmarks_count: preview.bookmarks.len(),
        history_count: preview.history.len(),
        sample_bookmarks,
        sample_history,
    })
}

/// Imports bookmarks and history from a local Chromium-based browser profile into `target_profile_id`.
pub fn commit_browser_source(
    storage: &Storage,
    target_profile_id: &str,
    profile_path: &Path,
) -> Result<ImportCommitResultView, String> {
    let summary = profile_summary_from_path(profile_path);
    let preview = preview_profile(&summary)
        .map_err(|err| format!("failed to read browser profile for import: {err}"))?;

    let bookmarks: Vec<ImportedBookmark> = preview
        .bookmarks
        .into_iter()
        .map(|b| ImportedBookmark {
            url: b.url,
            title: b.title,
        })
        .collect();
    let history: Vec<ImportedHistoryEntry> = preview
        .history
        .into_iter()
        .map(|h| ImportedHistoryEntry {
            url: h.url,
            title: h.title,
            visited_at: h.visited_at,
        })
        .collect();

    let counts = storage
        .import_profile_data_for_profile(target_profile_id, &bookmarks, &history)
        .map_err(|err| format!("failed to import browser profile data: {err}"))?;

    Ok(ImportCommitResultView::from(counts))
}

/// Parses a Google Takeout `BrowserHistory.json` file and imports its HTTP(S) visits
/// idempotently into `target_profile_id`.
pub fn import_takeout_history_file(
    storage: &Storage,
    target_profile_id: &str,
    json_path: &Path,
) -> Result<ImportCommitResultView, String> {
    let records = parse_google_takeout_history_file(json_path)
        .map_err(|err| format!("failed to parse Google Takeout history file: {err}"))?;

    let history: Vec<ImportedHistoryEntry> = records
        .into_iter()
        .map(|r| ImportedHistoryEntry {
            url: r.url,
            title: r.title,
            visited_at: r.visited_at,
        })
        .collect();

    let counts = storage
        .import_profile_data_for_profile(target_profile_id, &[], &history)
        .map_err(|err| format!("failed to import Google Takeout history: {err}"))?;

    Ok(ImportCommitResultView::from(counts))
}

// -----------------------------------------------------------------------------
// Unit Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use storage::NewProfileInput;

    #[test]
    fn build_local_snapshot_respects_profile_sync_opt_in() {
        let storage = Storage::open_in_memory().expect("in-memory storage");

        let synced_profile = storage
            .create_profile(&NewProfileInput {
                name: "Work Synced".to_string(),
                sync_enabled: true,
                ..Default::default()
            })
            .expect("create synced profile");

        let local_only_profile = storage
            .create_profile(&NewProfileInput {
                name: "Private Local".to_string(),
                sync_enabled: false,
                ..Default::default()
            })
            .expect("create local-only profile");

        // Default profile starts with sync_enabled = false.
        storage
            .add_bookmark("https://default-private.example", "Default Private")
            .expect("default bookmark");
        storage
            .add_bookmark_for_profile(&synced_profile.id, "https://work.example", "Work Portal")
            .expect("synced bookmark");
        storage
            .add_bookmark_for_profile(
                &local_only_profile.id,
                "https://secret.example",
                "Secret Local",
            )
            .expect("local-only bookmark");

        storage
            .record_visit_for_profile(&synced_profile.id, "https://docs.rs", "Docs.rs")
            .expect("synced history 1");
        storage
            .record_visit_for_profile(&synced_profile.id, "https://docs.rs", "Docs.rs")
            .expect("synced history 2");
        storage
            .record_visit_for_profile(&local_only_profile.id, "https://private.local", "Private")
            .expect("local-only history");

        let snapshot = build_local_snapshot(&storage).expect("build snapshot");

        assert_eq!(snapshot.profiles.len(), 1);
        assert_eq!(snapshot.profiles[0].id, synced_profile.id);
        assert_eq!(snapshot.profiles[0].name, "Work Synced");

        assert_eq!(snapshot.bookmarks.len(), 1);
        assert_eq!(snapshot.bookmarks[0].profile_id, synced_profile.id);
        assert_eq!(snapshot.bookmarks[0].url, "https://work.example");

        assert_eq!(snapshot.history.len(), 1);
        assert_eq!(snapshot.history[0].profile_id, synced_profile.id);
        assert_eq!(snapshot.history[0].url, "https://docs.rs");
        assert_eq!(snapshot.history[0].visit_count, 2);

        // Safe settings included; sensitive keys excluded.
        assert!(snapshot.settings.contains_key("adblock_enabled"));
        assert!(snapshot.settings.contains_key("default_search_engine"));
        assert!(snapshot.settings.contains_key("tab_layout"));
        assert!(snapshot.settings.contains_key("translate_target_lang"));
        assert!(!snapshot.settings.contains_key("google_client_id"));
        assert!(!snapshot.settings.contains_key("local_api_port"));
    }

    #[test]
    fn import_takeout_history_file_is_profile_scoped_and_idempotent() {
        let storage = Storage::open_in_memory().expect("in-memory storage");
        let target_profile = storage
            .create_profile(&NewProfileInput {
                name: "Imported Profile".to_string(),
                ..Default::default()
            })
            .expect("create target profile");

        let temp_path = std::env::temp_dir().join(format!(
            "browserrust-takeout-test-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let payload = r#"{
            "Browser History": [
                {
                    "title": "Rust Programming Language",
                    "url": "https://www.rust-lang.org/",
                    "time_usec": 1700000000000000
                },
                {
                    "title": "Crates.io",
                    "url": "https://crates.io/",
                    "time_usec": "1700000060000000"
                },
                {
                    "title": "Chrome Internal",
                    "url": "chrome://settings",
                    "time_usec": 1700000120000000
                }
            ]
        }"#;
        fs::write(&temp_path, payload).expect("write temp takeout json");

        let first = import_takeout_history_file(&storage, &target_profile.id, &temp_path)
            .expect("first takeout import");
        assert_eq!(first.bookmarks_added, 0);
        assert_eq!(first.bookmarks_skipped, 0);
        assert_eq!(first.history_added, 2);
        assert_eq!(first.history_skipped, 0);

        // Re-importing the exact same file must be idempotent.
        let second = import_takeout_history_file(&storage, &target_profile.id, &temp_path)
            .expect("second takeout import");
        assert_eq!(second.history_added, 0);
        assert_eq!(second.history_skipped, 2);

        let target_history = storage
            .list_history_for_profile(&target_profile.id, None, 10)
            .expect("list target profile history");
        assert_eq!(target_history.len(), 2);

        // Default profile must remain untouched.
        let default_history = storage
            .list_history(None, 10)
            .expect("list default history");
        assert!(default_history.is_empty());

        let _ = fs::remove_file(&temp_path);
    }

    #[test]
    fn current_sync_status_reflects_signed_out_state() {
        let storage = Storage::open_in_memory().expect("in-memory storage");
        let status = current_sync_status(&storage, false, Some("network error".to_string()));
        assert!(!status.signed_in);
        assert!(!status.syncing);
        assert!(!status.has_client_id);
        assert_eq!(status.email, "");
        assert_eq!(status.last_sync_at, 0);
        assert_eq!(status.last_error.as_deref(), Some("network error"));
    }
}
