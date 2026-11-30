#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock_interceptor;
mod ai_manager;
mod download_manager;
mod filter_updater;
mod ipc;
mod local_api;
mod media_sniffer;
mod profile_manager;
mod sync_manager;
mod tab_manager;
mod translator;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use adblock_core::AdblockEngine;
use ai_core::{AiChatRequest, AiProviderKind};
use downloader_core::{
    DownloadControl, DownloadRequest, YtDlpQuality, filename_from_url, find_ffmpeg, find_yt_dlp,
    is_private_or_loopback_host, probe_yt_dlp, sanitize_filename, validate_http_url,
};
use extensions::ExtensionManager;
use torrent_core::{TorrentManager, TorrentSnapshot, TorrentStatus};

use storage::{
    Bookmark, DownloadEntry, DownloadState, ExtensionKind, ExtensionRecord, HistoryEntry,
    SearchEngineId, Storage, StorageError, clamp_download_threads, clamp_min_image_bytes,
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget},
    window::{Fullscreen, Window, WindowBuilder, WindowId},
};
use wry::{
    WebView, WebViewBuilder,
    http::{Response, StatusCode, header::CONTENT_TYPE},
};

use ipc::{
    AdblockToggleScope, BrowserStatePayload, ContentIpcMessage, DownloadItemView, IpcCommand,
    IpcEvent, ShortcutActionId, ZoomDirection, resolve_omnibox_input,
};
use media_sniffer::MediaItem;
use tab_manager::{
    DEFAULT_NEW_TAB_URL, TabManager, TabManagerProfileConfig, UserEvent, is_magnet_uri,
};

const CHROME_HTML: &str = include_str!("../../../ui/chrome/index.html");
const CHROME_CSS: &str = include_str!("../../../ui/chrome/styles.css");
const CHROME_JS: &str = include_str!("../../../ui/chrome/app.js");

const INITIAL_WIDTH: f64 = 1280.0;
const INITIAL_HEIGHT: f64 = 800.0;
const MIN_WIDTH: f64 = 800.0;
const MIN_HEIGHT: f64 = 600.0;

fn is_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn open_storage() -> Result<Storage, StorageError> {
    let db_path = Storage::default_db_path();
    match Storage::open(&db_path) {
        Ok(storage) => Ok(storage),
        Err(err) => {
            eprintln!(
                "Warning: failed to open SQLite database at {}: {err}; falling back to in-memory storage",
                db_path.display()
            );
            Storage::open_in_memory()
        }
    }
}

#[derive(Debug, Clone, Default)]
struct DownloadTelemetry {
    speed_bytes_per_sec: u64,
    active_threads: u8,
    peers: Option<u32>,
    seeds: Option<u32>,
    is_torrent: bool,
    is_ytdlp: bool,
}

struct AppState {
    storage: Arc<Storage>,
    search_engine: SearchEngineId,
    adblock_enabled: bool,
    adblock_global_enabled: bool,
    global_blocked_count: u64,
    filters_last_updated: Option<String>,
    filters_rule_count: usize,
    filters_updating: bool,
    last_history_query: Option<String>,
    last_history_limit: usize,
    download_tokens: HashMap<u64, i64>,
    db_to_token: HashMap<i64, u64>,
    mt_controls: HashMap<i64, Arc<DownloadControl>>,
    torrent_manager: Arc<TorrentManager>,
    torrent_poller_running: Arc<AtomicBool>,
    torrent_map: HashMap<i64, (WindowId, u64)>,
    download_telemetry: HashMap<i64, DownloadTelemetry>,
    extension_manager: ExtensionManager,
    download_threads: u8,
    min_image_bytes: u64,
    unlock_copy_default: bool,
    floating_video_button: bool,
    translate_target_lang: String,
    next_translate_seq: u64,
    pending_translate_selection: HashMap<String, (WindowId, u64)>,
    pending_translate_batch: HashMap<String, (WindowId, u64)>,
    ai_manager: ai_manager::AiManager,
    active_ai_provider: String,
    active_ai_model: String,
    restore_session_on_startup: bool,
    // v5 state
    tab_layout: String,
    sidebar_collapsed: bool,
    google_client_id: String,
    sync_in_progress: bool,
    sync_last_error: Option<String>,
    local_api_enabled: bool,
    local_api_port: u16,
    local_api_handle: Option<local_api::LocalApiHandle>,
    profile_registry: profile_manager::ProfileRuntimeRegistry,
    sync_runtime: sync_manager::SyncRuntime,
}

impl AppState {
    fn new(storage: Storage, adblock_engine: &AdblockEngine) -> Self {
        let storage = Arc::new(storage);
        let settings = match storage.get_settings() {
            Ok(settings) => settings,
            Err(err) => {
                eprintln!("Warning: failed to load browser settings from SQLite: {err}");
                storage::BrowserSettings::default()
            }
        };

        adblock_engine.set_enabled(settings.adblock_enabled);
        let live_rule_count = adblock_engine.rule_count();

        let mut extension_manager = ExtensionManager::new();
        if let Ok(records) = storage.list_extensions() {
            for rec in records {
                if let Ok(loaded) = extension_manager.install_from_path(&rec.source_path) {
                    extension_manager.set_enabled(&loaded.id, rec.enabled);
                }
            }
        }

        let active_ai_provider = settings.active_ai_provider.clone();
        let active_ai_model = storage
            .get_ai_provider_config_masked(&active_ai_provider)
            .map(|c| c.selected_model)
            .unwrap_or_default();

        Self {
            storage,
            search_engine: settings.default_search_engine,
            adblock_enabled: settings.adblock_enabled,
            adblock_global_enabled: settings.adblock_enabled,
            global_blocked_count: 0,
            filters_last_updated: settings.filters_last_updated,
            filters_rule_count: if live_rule_count > 0 {
                live_rule_count
            } else {
                settings.filters_rule_count
            },
            filters_updating: false,
            last_history_query: None,
            last_history_limit: 100,
            download_tokens: HashMap::new(),
            db_to_token: HashMap::new(),
            mt_controls: HashMap::new(),
            torrent_manager: Arc::new(
                TorrentManager::new().expect("failed to initialize TorrentManager"),
            ),
            torrent_poller_running: Arc::new(AtomicBool::new(false)),
            torrent_map: HashMap::new(),
            download_telemetry: HashMap::new(),
            extension_manager,
            download_threads: settings.download_threads,
            min_image_bytes: settings.min_image_bytes,
            unlock_copy_default: settings.unlock_copy_default,
            floating_video_button: settings.floating_video_button,
            translate_target_lang: settings.translate_target_lang,
            next_translate_seq: 1,
            pending_translate_selection: HashMap::new(),
            pending_translate_batch: HashMap::new(),
            ai_manager: ai_manager::AiManager::new().expect("failed to initialize AiManager"),
            active_ai_provider,
            active_ai_model,
            restore_session_on_startup: settings.restore_session_on_startup,
            tab_layout: settings.tab_layout,
            sidebar_collapsed: false,
            google_client_id: settings.google_client_id,
            sync_in_progress: false,
            sync_last_error: None,
            local_api_enabled: settings.local_api_enabled,
            local_api_port: settings.local_api_port,
            local_api_handle: None,
            profile_registry: profile_manager::ProfileRuntimeRegistry::new(),
            sync_runtime: sync_manager::SyncRuntime::new()
                .expect("failed to initialize SyncRuntime"),
        }
    }

    fn set_filter_metadata(
        &mut self,
        last_updated: Option<String>,
        rule_count: usize,
    ) -> Result<(), StorageError> {
        self.storage
            .set_filter_metadata(last_updated.as_deref(), rule_count)?;
        self.filters_last_updated = last_updated;
        self.filters_rule_count = rule_count;
        Ok(())
    }

    fn is_bookmarked_for_profile(&self, profile_id: &str, url: &str) -> bool {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.storage
            .is_bookmarked_for_profile(profile_id, trimmed)
            .unwrap_or(false)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn is_bookmarked(&self, url: &str) -> bool {
        self.is_bookmarked_for_profile(storage::DEFAULT_PROFILE_ID, url)
    }

    fn toggle_bookmark_for_profile(
        &self,
        profile_id: &str,
        url: &str,
        title: &str,
    ) -> Result<Vec<Bookmark>, StorageError> {
        let trimmed = url.trim();
        if !trimmed.is_empty() && trimmed != "about:blank" {
            if self.storage.is_bookmarked_for_profile(profile_id, trimmed)? {
                self.storage.remove_bookmark_for_profile(profile_id, trimmed)?;
                let _ = self
                    .storage
                    .record_sync_tombstone("bookmark", trimmed, profile_id);
            } else {
                let entry_title = if title.trim().is_empty() {
                    trimmed
                } else {
                    title.trim()
                };
                self.storage
                    .add_bookmark_for_profile(profile_id, trimmed, entry_title)?;
            }
        }
        self.storage.list_bookmarks_for_profile(profile_id)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn toggle_bookmark(&self, url: &str, title: &str) -> Result<Vec<Bookmark>, StorageError> {
        self.toggle_bookmark_for_profile(storage::DEFAULT_PROFILE_ID, url, title)
    }

    fn list_bookmarks_for_profile(&self, profile_id: &str) -> Result<Vec<Bookmark>, StorageError> {
        self.storage.list_bookmarks_for_profile(profile_id)
    }

    #[allow(dead_code)]
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        self.list_bookmarks_for_profile(storage::DEFAULT_PROFILE_ID)
    }

    fn delete_bookmark_for_profile(
        &self,
        profile_id: &str,
        id: i64,
    ) -> Result<Vec<Bookmark>, StorageError> {
        if let Ok(existing) = self.storage.list_bookmarks_for_profile(profile_id)
            && let Some(bm) = existing.into_iter().find(|b| b.id == id)
        {
            let _ = self
                .storage
                .record_sync_tombstone("bookmark", &bm.url, profile_id);
        }
        self.storage.remove_bookmark_by_id(id)?;
        self.storage.list_bookmarks_for_profile(profile_id)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn delete_bookmark(&self, id: i64) -> Result<Vec<Bookmark>, StorageError> {
        self.delete_bookmark_for_profile(storage::DEFAULT_PROFILE_ID, id)
    }

    fn record_visit_for_profile(
        &self,
        profile_id: &str,
        url: &str,
        title: &str,
    ) -> Result<(), StorageError> {
        if !is_http_url(url) {
            return Ok(());
        }
        let entry_title = if title.trim().is_empty() {
            url
        } else {
            title.trim()
        };
        self.storage
            .record_visit_for_profile(profile_id, url, entry_title)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn record_visit(&self, url: &str, title: &str) -> Result<(), StorageError> {
        self.record_visit_for_profile(storage::DEFAULT_PROFILE_ID, url, title)
    }

    fn record_visit_for_profile_window(
        &self,
        is_incognito: bool,
        profile_id: &str,
        url: &str,
        title: &str,
    ) -> Result<(), StorageError> {
        if is_incognito {
            return Ok(());
        }
        self.record_visit_for_profile(profile_id, url, title)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn record_visit_for_window(
        &self,
        is_incognito: bool,
        url: &str,
        title: &str,
    ) -> Result<(), StorageError> {
        self.record_visit_for_profile_window(
            is_incognito,
            storage::DEFAULT_PROFILE_ID,
            url,
            title,
        )
    }

    fn query_history_for_profile(
        &mut self,
        profile_id: &str,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        let normalized_query = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let max_items = limit.unwrap_or(100) as usize;
        self.last_history_query = normalized_query.clone();
        self.last_history_limit = max_items;
        self.storage
            .list_history_for_profile(profile_id, normalized_query.as_deref(), max_items)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn query_history(
        &mut self,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        self.query_history_for_profile(storage::DEFAULT_PROFILE_ID, query, limit)
    }

    fn current_history_snapshot_for_profile(
        &self,
        profile_id: &str,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        self.storage.list_history_for_profile(
            profile_id,
            self.last_history_query.as_deref(),
            self.last_history_limit,
        )
    }

    fn clear_history_for_profile(&self, profile_id: &str) -> Result<Vec<HistoryEntry>, StorageError> {
        self.storage.clear_history_for_profile(profile_id)?;
        Ok(Vec::new())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn clear_history(&self) -> Result<Vec<HistoryEntry>, StorageError> {
        self.clear_history_for_profile(storage::DEFAULT_PROFILE_ID)
    }

    fn toggle_adblock(
        &mut self,
        scope: AdblockToggleScope,
        adblock_engine: &AdblockEngine,
    ) -> Result<(), StorageError> {
        match scope {
            AdblockToggleScope::Global => {
                let next_global = !self.adblock_global_enabled;
                self.storage.set_adblock_enabled(next_global)?;
                self.adblock_global_enabled = next_global;
                self.adblock_enabled = next_global;
            }
            AdblockToggleScope::Session => {
                self.adblock_enabled = !self.adblock_enabled;
            }
        }
        adblock_engine.set_enabled(self.adblock_enabled);
        Ok(())
    }

    fn set_search_engine(&mut self, engine: SearchEngineId) -> Result<(), StorageError> {
        self.storage.set_default_search_engine(engine)?;
        self.search_engine = engine;
        Ok(())
    }

    fn set_download_threads(&mut self, threads: u8) -> Result<(), StorageError> {
        let clamped = clamp_download_threads(threads);
        self.storage.set_download_threads(clamped)?;
        self.download_threads = clamped;
        Ok(())
    }

    fn set_min_image_bytes(&mut self, bytes: u64) -> Result<(), StorageError> {
        let clamped = clamp_min_image_bytes(bytes);
        self.storage.set_min_image_bytes(clamped)?;
        self.min_image_bytes = clamped;
        Ok(())
    }

    fn set_unlock_copy_default(&mut self, enabled: bool) -> Result<(), StorageError> {
        self.storage.set_unlock_copy_default(enabled)?;
        self.unlock_copy_default = enabled;
        Ok(())
    }

    fn set_floating_video_button(&mut self, enabled: bool) -> Result<(), StorageError> {
        self.storage.set_floating_video_button(enabled)?;
        self.floating_video_button = enabled;
        Ok(())
    }

    fn set_translate_target_lang(&mut self, lang: &str) -> Result<(), StorageError> {
        let trimmed = lang.trim();
        self.storage.set_translate_target_lang(trimmed)?;
        self.translate_target_lang = trimmed.to_string();
        Ok(())
    }

    fn set_restore_session_on_startup(&mut self, enabled: bool) -> Result<(), StorageError> {
        self.storage.set_restore_session_on_startup(enabled)?;
        self.restore_session_on_startup = enabled;
        Ok(())
    }

    fn set_tab_layout(&mut self, layout: &str) -> Result<String, StorageError> {
        let normalized = layout.trim().to_ascii_lowercase();
        self.storage.set_tab_layout(&normalized)?;
        self.tab_layout = normalized.clone();
        Ok(normalized)
    }

    fn set_google_client_id(&mut self, client_id: &str) -> Result<(), StorageError> {
        let trimmed = client_id.trim();
        self.storage.set_google_client_id(trimmed)?;
        self.google_client_id = trimmed.to_string();
        Ok(())
    }

    fn set_local_api_config(
        &mut self,
        enabled: bool,
        port: u16,
        proxy: &EventLoopProxy<UserEvent>,
    ) -> Result<(), String> {
        let clamped_port = storage::clamp_local_api_port(port);
        self.storage
            .set_local_api_enabled(enabled)
            .map_err(|e| format!("Failed to save local API enabled flag: {e}"))?;
        self.storage
            .set_local_api_port(clamped_port)
            .map_err(|e| format!("Failed to save local API port: {e}"))?;
        self.local_api_enabled = enabled;
        self.local_api_port = clamped_port;

        // Always restart/stop cleanly when config changes.
        self.stop_local_api_server();
        if enabled {
            self.start_local_api_server(proxy)?;
        }
        Ok(())
    }

    fn start_local_api_server(&mut self, proxy: &EventLoopProxy<UserEvent>) -> Result<(), String> {
        if self.local_api_handle.is_some() {
            return Ok(());
        }
        let handler: Arc<dyn local_api::LocalApiHandler> = Arc::new(AppLocalApiHandler {
            proxy: proxy.clone(),
        });
        let handle = self.sync_runtime.block_on(local_api::start_local_api(
            self.local_api_port,
            Arc::clone(&self.storage),
            handler,
        ))?;
        self.local_api_port = handle.addr().port();
        self.local_api_handle = Some(handle);
        Ok(())
    }

    fn stop_local_api_server(&mut self) {
        if let Some(mut handle) = self.local_api_handle.take() {
            handle.shutdown();
        }
    }

    fn build_local_api_status_event(&self, include_full_token: bool) -> IpcEvent {
        let token = self
            .storage
            .get_or_create_dpapi_token(local_api::LOCAL_API_TOKEN_ID)
            .unwrap_or_default();
        let token_masked = storage::mask_secret_key(&token);
        let token_full = if include_full_token && !token.is_empty() {
            Some(token)
        } else {
            None
        };
        IpcEvent::LocalApiStatus {
            enabled: self.local_api_enabled,
            port: self.local_api_port,
            running: self.local_api_handle.is_some(),
            token_masked,
            token_full,
        }
    }

    fn build_profiles_list_event(&self) -> Result<IpcEvent, StorageError> {
        let profiles = self.storage.list_profiles()?;
        let groups = self.storage.list_profile_groups()?;
        let running_ids = self
            .profile_registry
            .list_running()
            .into_iter()
            .map(|r| r.profile_id)
            .collect();
        Ok(IpcEvent::ProfilesList {
            profiles,
            groups,
            running_ids,
        })
    }

    fn save_session_tabs_for_profile(
        &self,
        profile_id: &str,
        tabs: &[storage::SessionTab],
    ) -> Result<(), StorageError> {
        self.storage.save_session_tabs_for_profile(profile_id, tabs)
    }

    fn load_session_tabs_for_profile(
        &self,
        profile_id: &str,
    ) -> Result<Vec<storage::SessionTab>, StorageError> {
        self.storage.load_session_tabs_for_profile(profile_id)
    }

    fn clear_session_tabs_for_profile(&self, profile_id: &str) -> Result<(), StorageError> {
        self.storage.clear_session_tabs_for_profile(profile_id)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn save_session_tabs(&self, tabs: &[storage::SessionTab]) -> Result<(), StorageError> {
        self.save_session_tabs_for_profile(storage::DEFAULT_PROFILE_ID, tabs)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn load_session_tabs(&self) -> Result<Vec<storage::SessionTab>, StorageError> {
        self.load_session_tabs_for_profile(storage::DEFAULT_PROFILE_ID)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn clear_session_tabs(&self) -> Result<(), StorageError> {
        self.clear_session_tabs_for_profile(storage::DEFAULT_PROFILE_ID)
    }

    fn next_translate_request_id(&mut self, tab_id: u64) -> String {
        let seq = self.next_translate_seq;
        self.next_translate_seq = self.next_translate_seq.wrapping_add(1);
        format!("tr_{tab_id}_{seq}_{}", ai_manager::generate_request_nonce())
    }

    fn issue_translate_selection_nonce(&mut self, window_id: WindowId, tab_id: u64) -> String {
        if self.pending_translate_selection.len() >= 64 {
            self.pending_translate_selection.clear();
        }
        let id = self.next_translate_request_id(tab_id);
        self.pending_translate_selection
            .insert(id.clone(), (window_id, tab_id));
        id
    }

    fn take_translate_selection_nonce(
        &mut self,
        request_id: &str,
        window_id: WindowId,
        tab_id: u64,
    ) -> bool {
        let Some(&(exp_win, exp_tab)) = self.pending_translate_selection.get(request_id) else {
            return false;
        };
        if exp_win == window_id && exp_tab == tab_id {
            self.pending_translate_selection.remove(request_id);
            true
        } else {
            false
        }
    }

    fn issue_translate_batch_nonce(&mut self, window_id: WindowId, tab_id: u64) -> String {
        if self.pending_translate_batch.len() >= 64 {
            self.pending_translate_batch.clear();
        }
        let id = self.next_translate_request_id(tab_id);
        self.pending_translate_batch
            .insert(id.clone(), (window_id, tab_id));
        id
    }

    fn take_translate_batch_nonce(
        &mut self,
        request_id: &str,
        window_id: WindowId,
        tab_id: u64,
    ) -> bool {
        let Some(&(exp_win, exp_tab)) = self.pending_translate_batch.get(request_id) else {
            return false;
        };
        if exp_win == window_id && exp_tab == tab_id {
            self.pending_translate_batch.remove(request_id);
            true
        } else {
            false
        }
    }

    fn record_download_started(
        &mut self,
        token: u64,
        url: &str,
        filename: &str,
        save_path: &str,
        total_bytes: i64,
    ) -> Result<DownloadEntry, StorageError> {
        let entry = self
            .storage
            .create_download(url, filename, save_path, total_bytes)?;
        self.download_tokens.insert(token, entry.id);
        self.db_to_token.insert(entry.id, token);
        Ok(entry)
    }

    fn update_download_progress(
        &mut self,
        token: u64,
        received_bytes: i64,
        total_bytes: i64,
        state: DownloadState,
    ) -> Result<Option<DownloadEntry>, StorageError> {
        let Some(&id) = self.download_tokens.get(&token) else {
            return Ok(None);
        };
        let entry = self
            .storage
            .update_download_progress(id, received_bytes, total_bytes, state)?;
        if state != DownloadState::InProgress {
            self.download_tokens.remove(&token);
            self.db_to_token.remove(&id);
            download_manager::remove_active_operation(token);
        }
        Ok(Some(entry))
    }

    fn to_download_view(&self, entry: DownloadEntry) -> DownloadItemView {
        if let Some(tel) = self.download_telemetry.get(&entry.id) {
            DownloadItemView {
                entry,
                speed_bytes_per_sec: tel.speed_bytes_per_sec,
                active_threads: tel.active_threads,
                peers: tel.peers,
                seeds: tel.seeds,
                is_torrent: tel.is_torrent,
                is_ytdlp: tel.is_ytdlp,
            }
        } else {
            DownloadItemView::from_entry(entry)
        }
    }

    fn list_download_views(&self, limit: usize) -> Result<Vec<DownloadItemView>, StorageError> {
        let entries = self.storage.list_downloads(limit)?;
        Ok(entries
            .into_iter()
            .map(|e| self.to_download_view(e))
            .collect())
    }

    fn get_download(&self, id: i64) -> Result<Option<DownloadEntry>, StorageError> {
        self.storage.get_download(id)
    }

    fn clear_downloads(&mut self) -> Result<Vec<DownloadItemView>, StorageError> {
        self.storage.clear_downloads()?;
        let active_ids: std::collections::HashSet<i64> = self
            .storage
            .list_downloads(100)?
            .into_iter()
            .map(|d| d.id)
            .collect();
        self.download_telemetry
            .retain(|id, _| active_ids.contains(id));
        self.list_download_views(100)
    }

    fn take_download_token(&mut self, id: i64) -> Option<u64> {
        if let Some(token) = self.db_to_token.remove(&id) {
            self.download_tokens.remove(&token);
            Some(token)
        } else {
            None
        }
    }

    fn install_extension(&mut self, path: &str) -> Result<Vec<ExtensionRecord>, String> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("Extension path cannot be empty.".to_string());
        }
        let loaded = self
            .extension_manager
            .install_from_path(Path::new(trimmed))
            .map_err(|e| format!("Failed to load extension: {e}"))?;
        let record = ExtensionRecord {
            id: loaded.id,
            name: loaded.name,
            version: loaded.version,
            description: loaded.description,
            kind: if loaded.is_userscript {
                ExtensionKind::Userscript
            } else {
                ExtensionKind::Mv3Unpacked
            },
            source_path: loaded.source_path.to_string_lossy().to_string(),
            enabled: loaded.enabled,
            has_popup: loaded.has_popup,
            installed_at: 0,
        };
        self.storage
            .upsert_extension(&record)
            .map_err(|e| format!("Failed to save extension: {e}"))?;
        self.storage
            .list_extensions()
            .map_err(|e| format!("Failed to list extensions: {e}"))
    }

    fn toggle_extension(&mut self, id: &str, enabled: bool) -> Result<Vec<ExtensionRecord>, String> {
        self.extension_manager.set_enabled(id, enabled);
        self.storage
            .set_extension_enabled(id, enabled)
            .map_err(|e| format!("Failed to update extension: {e}"))?;
        self.storage
            .list_extensions()
            .map_err(|e| format!("Failed to list extensions: {e}"))
    }

    fn remove_extension(&mut self, id: &str) -> Result<Vec<ExtensionRecord>, String> {
        self.extension_manager.remove(id);
        self.storage
            .remove_extension(id)
            .map_err(|e| format!("Failed to remove extension: {e}"))?;
        self.storage
            .list_extensions()
            .map_err(|e| format!("Failed to list extensions: {e}"))
    }

    fn list_extensions(&self) -> Result<Vec<ExtensionRecord>, StorageError> {
        self.storage.list_extensions()
    }

    fn sync_active_ai_state(&mut self) {
        if let Ok(settings) = self.storage.get_settings() {
            self.active_ai_provider = settings.active_ai_provider;
        }
        self.active_ai_model = self
            .storage
            .get_ai_provider_config_masked(&self.active_ai_provider)
            .map(|c| c.selected_model)
            .unwrap_or_default();
    }

    fn get_ai_providers_state(
        &mut self,
    ) -> Result<(String, Vec<storage::AiProviderPublicConfig>), String> {
        self.sync_active_ai_state();
        let providers = self
            .storage
            .list_ai_provider_configs_masked()
            .map_err(|e| format!("Failed to load AI provider configs: {e}"))?;
        Ok((self.active_ai_provider.clone(), providers))
    }

    fn save_ai_provider_config(
        &mut self,
        provider: &str,
        base_url: &str,
        api_key: Option<&str>,
        model: &str,
        set_active: bool,
    ) -> Result<(String, Vec<storage::AiProviderPublicConfig>), String> {
        let provider_kind = AiProviderKind::from_str(provider).map_err(|e| e.to_string())?;
        let validated_url = ai_core::validate_base_url(base_url).map_err(|e| e.to_string())?;
        let normalized_key = api_key.map(str::trim).filter(|k| !k.is_empty());

        let existing = self
            .storage
            .get_ai_provider_config_masked(provider_kind.as_str())
            .ok();
        let origin_changed = existing.as_ref().is_some_and(|cfg| {
            !cfg.base_url.trim().is_empty() && !urls_share_origin(&cfg.base_url, &validated_url)
        });
        let effective_key_update = if normalized_key.is_some() {
            normalized_key
        } else if origin_changed {
            // Never transfer a previously saved API key across origins silently.
            Some("")
        } else {
            None
        };

        self.storage
            .save_ai_provider_config(
                provider_kind.as_str(),
                &validated_url,
                effective_key_update,
                model.trim(),
            )
            .map_err(|e| format!("Failed to save AI provider config: {e}"))?;

        if set_active {
            self.storage
                .set_active_ai_provider(provider_kind.as_str())
                .map_err(|e| format!("Failed to set active AI provider: {e}"))?;
        }

        self.get_ai_providers_state()
    }

    fn clear_ai_provider_key(
        &mut self,
        provider: &str,
    ) -> Result<(String, Vec<storage::AiProviderPublicConfig>), String> {
        let provider_kind = AiProviderKind::from_str(provider).map_err(|e| e.to_string())?;
        let existing = self
            .storage
            .get_ai_provider_config_masked(provider_kind.as_str())
            .map_err(|e| format!("Failed to read AI provider config: {e}"))?;

        self.storage
            .save_ai_provider_config(
                provider_kind.as_str(),
                &existing.base_url,
                Some(""),
                &existing.selected_model,
            )
            .map_err(|e| format!("Failed to clear AI API key: {e}"))?;

        self.get_ai_providers_state()
    }

    fn set_active_ai_provider(
        &mut self,
        provider: &str,
    ) -> Result<(String, Vec<storage::AiProviderPublicConfig>), String> {
        let provider_kind = AiProviderKind::from_str(provider).map_err(|e| e.to_string())?;
        self.storage
            .set_active_ai_provider(provider_kind.as_str())
            .map_err(|e| format!("Failed to set active AI provider: {e}"))?;

        self.get_ai_providers_state()
    }

    fn prepare_ai_model_discovery(
        &self,
        provider: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<(AiProviderKind, String, String), String> {
        let provider_kind = AiProviderKind::from_str(provider).map_err(|e| e.to_string())?;
        let validated_url = ai_core::validate_base_url(base_url).map_err(|e| e.to_string())?;

        let effective_key = match api_key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(candidate) => candidate.to_string(),
            None => match self
                .storage
                .get_ai_provider_secret(provider_kind.as_str())
                .map_err(|e| format!("Failed to decrypt saved API key: {e}"))?
            {
                Some(secret)
                    if !secret.base_url.trim().is_empty()
                        && urls_share_origin(&secret.base_url, &validated_url)
                        && !is_https_to_http_downgrade(&secret.base_url, &validated_url) =>
                {
                    secret.api_key
                }
                _ => String::new(),
            },
        };

        Ok((provider_kind, validated_url, effective_key))
    }
}

fn urls_share_origin(a: &str, b: &str) -> bool {
    let (Ok(ua), Ok(ub)) = (url::Url::parse(a.trim()), url::Url::parse(b.trim())) else {
        return false;
    };
    ua.scheme().eq_ignore_ascii_case(ub.scheme())
        && ua.host_str().map(str::to_ascii_lowercase)
            == ub.host_str().map(str::to_ascii_lowercase)
        && ua.port_or_known_default() == ub.port_or_known_default()
}

fn is_https_to_http_downgrade(old_url: &str, new_url: &str) -> bool {
    let (Ok(uold), Ok(unew)) = (url::Url::parse(old_url.trim()), url::Url::parse(new_url.trim()))
    else {
        return true;
    };
    uold.scheme().eq_ignore_ascii_case("https") && unew.scheme().eq_ignore_ascii_case("http")
}

fn is_dangerous_executable_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "exe"
            | "bat"
            | "cmd"
            | "com"
            | "scr"
            | "pif"
            | "msi"
            | "msp"
            | "hta"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "ps1"
            | "psm1"
            | "lnk"
            | "reg"
            | "msc"
            | "cpl"
            | "url"
            | "jar"
            | "dll"
    )
}

fn open_download_file_with_shell(path: &Path) -> Result<(), String> {
    let dl_dir = download_manager::default_downloads_dir();
    let canon_dl = std::fs::canonicalize(&dl_dir)
        .map_err(|e| format!("Failed to resolve Downloads directory: {e}"))?;
    let canon_target =
        std::fs::canonicalize(path).map_err(|e| format!("Download file not found: {e}"))?;
    if !canon_target.starts_with(&canon_dl) {
        return Err("Refused to open file outside Downloads directory".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;

        if is_dangerous_executable_extension(&canon_target) {
            let explorer_path = std::env::var_os("SystemRoot")
                .map(|r| std::path::PathBuf::from(r).join("explorer.exe"))
                .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\explorer.exe"));
            let mut select_arg = std::ffi::OsString::from("/select,");
            select_arg.push(&canon_target);
            Command::new(explorer_path)
                .arg(select_arg)
                .spawn()
                .map_err(|e| format!("Failed to reveal file in Explorer: {e}"))?;
            return Ok(());
        }

        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = canon_target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let hinst = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (hinst.0 as isize) <= 32 {
            return Err(format!("ShellExecuteW failed with code {}", hinst.0 as isize));
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = canon_target;
        Err("Opening download files is only supported on Windows".to_string())
    }
}

fn is_extension_authorized_for_tab(
    extension_manager: &ExtensionManager,
    tab_url: &str,
    extension_id: &str,
) -> bool {
    extension_manager
        .matching_payloads_for_url(tab_url)
        .iter()
        .any(|p| p.extension_id == extension_id && !p.js.is_empty())
}

fn handle_extension_storage_get(
    is_incognito: bool,
    incognito_storage: &HashMap<(String, String), serde_json::Value>,
    persistent_storage: &Storage,
    extension_manager: &ExtensionManager,
    tab_url: Option<&str>,
    extension_id: &str,
    keys: Option<&[String]>,
) -> serde_json::Value {
    let Some(url) = tab_url else {
        eprintln!("Warning: rejected ExtensionStorageGet for unknown tab (ext={extension_id})");
        return serde_json::json!({});
    };
    if !is_extension_authorized_for_tab(extension_manager, url, extension_id) {
        eprintln!(
            "Warning: rejected unscoped ExtensionStorageGet for ext={extension_id} on url={url}"
        );
        return serde_json::json!({});
    }
    if is_incognito {
        let mut out = serde_json::Map::new();
        match keys {
            Some(filter_keys) => {
                for k in filter_keys {
                    if let Some(v) = incognito_storage.get(&(extension_id.to_string(), k.clone())) {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
            None => {
                for ((ext, k), v) in incognito_storage {
                    if ext == extension_id {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        serde_json::Value::Object(out)
    } else {
        let map = persistent_storage
            .get_extension_storage(extension_id, keys)
            .unwrap_or_default();
        serde_json::Value::Object(map)
    }
}

fn handle_extension_storage_set(
    is_incognito: bool,
    incognito_storage: &mut HashMap<(String, String), serde_json::Value>,
    persistent_storage: &Storage,
    extension_manager: &ExtensionManager,
    tab_url: Option<&str>,
    extension_id: &str,
    items: &serde_json::Value,
) -> serde_json::Value {
    let Some(url) = tab_url else {
        eprintln!("Warning: rejected ExtensionStorageSet for unknown tab (ext={extension_id})");
        return serde_json::Value::Bool(false);
    };
    if !is_extension_authorized_for_tab(extension_manager, url, extension_id) {
        eprintln!(
            "Warning: rejected unscoped ExtensionStorageSet for ext={extension_id} on url={url}"
        );
        return serde_json::Value::Bool(false);
    }
    let Some(map) = items.as_object() else {
        return serde_json::Value::Bool(false);
    };
    if map.len() > 64 {
        return serde_json::Value::Bool(false);
    }
    let payload_bytes = serde_json::to_vec(items).map(|v| v.len()).unwrap_or(usize::MAX);
    if payload_bytes > 256 * 1024 {
        return serde_json::Value::Bool(false);
    }
    if is_incognito {
        for (k, v) in map {
            incognito_storage.insert((extension_id.to_string(), k.clone()), v.clone());
        }
        serde_json::Value::Bool(true)
    } else {
        let ok = persistent_storage
            .set_extension_storage(extension_id, map)
            .is_ok();
        serde_json::Value::Bool(ok)
    }
}

struct AppLocalApiHandler {
    proxy: EventLoopProxy<UserEvent>,
}

impl local_api::LocalApiHandler for AppLocalApiHandler {
    fn start_profile(&self, profile_id: String) -> Result<local_api::ProfileLaunchInfo, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.proxy
            .send_event(UserEvent::LocalApiStartProfile {
                profile_id,
                reply: tx,
            })
            .map_err(|_| "event loop is closed".to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(15))
            .map_err(|_| "timed out waiting for profile launch".to_string())?
    }

    fn stop_profile(&self, profile_id: String) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.proxy
            .send_event(UserEvent::LocalApiStopProfile {
                profile_id,
                reply: tx,
            })
            .map_err(|_| "event loop is closed".to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(15))
            .map_err(|_| "timed out waiting for profile stop".to_string())?
    }

    fn running_profiles(&self) -> Vec<local_api::ProfileLaunchInfo> {
        let (tx, rx) = std::sync::mpsc::channel();
        if self
            .proxy
            .send_event(UserEvent::LocalApiListRunning { reply: tx })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap_or_default()
    }
}

fn allocate_ephemeral_local_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to allocate ephemeral CDP port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("failed to read allocated CDP port: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn parse_profile_fingerprint(profile: &storage::ProfileRecord) -> Option<fingerprint_core::FingerprintProfile> {
    let raw = profile.fingerprint_json.trim();
    if !raw.is_empty() && raw != "{}" {
        if let Ok(fp) = serde_json::from_str::<fingerprint_core::FingerprintProfile>(raw) {
            return Some(fp);
        }
    }
    if profile.id != storage::DEFAULT_PROFILE_ID && profile.fingerprint_seed > 0 {
        return Some(fingerprint_core::generate_fingerprint(
            profile.fingerprint_seed as u64,
        ));
    }
    None
}

struct BrowserWindowState {
    window: Window,
    chrome_webview: WebView,
    tab_manager: TabManager,
    is_incognito: bool,
    profile_id: String,
    profile_name: String,
    profile_color: String,
    #[allow(dead_code)]
    fingerprint: Option<fingerprint_core::FingerprintProfile>,
    window_blocked_count: u64,
    find_query: String,
    find_active_match: usize,
    find_total_matches: usize,
    incognito_downloads: Vec<DownloadEntry>,
    incognito_download_tokens: HashMap<u64, i64>,
    incognito_id_to_token: HashMap<i64, u64>,
    incognito_mt_controls: HashMap<i64, Arc<DownloadControl>>,
    incognito_torrent_ids: HashMap<i64, u64>,
    incognito_download_telemetry: HashMap<i64, DownloadTelemetry>,
    next_incognito_download_id: i64,
    incognito_extension_storage: HashMap<(String, String), serde_json::Value>,
    video_fullscreen_active: bool,
    was_fullscreen_before_video: bool,
}

impl BrowserWindowState {
    fn to_incognito_download_view(&self, entry: DownloadEntry) -> DownloadItemView {
        if let Some(tel) = self.incognito_download_telemetry.get(&entry.id) {
            DownloadItemView {
                entry,
                speed_bytes_per_sec: tel.speed_bytes_per_sec,
                active_threads: tel.active_threads,
                peers: tel.peers,
                seeds: tel.seeds,
                is_torrent: tel.is_torrent,
                is_ytdlp: tel.is_ytdlp,
            }
        } else {
            DownloadItemView::from_entry(entry)
        }
    }

    fn incognito_download_views(&self) -> Vec<DownloadItemView> {
        self.incognito_downloads
            .iter()
            .cloned()
            .map(|e| self.to_incognito_download_view(e))
            .collect()
    }

    fn create_incognito_mt_download(
        &mut self,
        url: &str,
        filename: &str,
        save_path: &str,
        total_bytes: i64,
    ) -> DownloadEntry {
        let id = self.next_incognito_download_id;
        self.next_incognito_download_id -= 1;
        let entry = DownloadEntry {
            id,
            url: url.to_string(),
            filename: filename.to_string(),
            save_path: save_path.to_string(),
            total_bytes,
            received_bytes: 0,
            state: DownloadState::InProgress,
            started_at: filter_updater::current_utc_timestamp(),
        };
        self.incognito_downloads.insert(0, entry.clone());
        entry
    }
    fn record_incognito_download_started(
        &mut self,
        token: u64,
        url: &str,
        filename: &str,
        save_path: &str,
        total_bytes: i64,
    ) -> DownloadEntry {
        let id = self.next_incognito_download_id;
        self.next_incognito_download_id -= 1;
        let entry = DownloadEntry {
            id,
            url: url.to_string(),
            filename: filename.to_string(),
            save_path: save_path.to_string(),
            total_bytes,
            received_bytes: 0,
            state: DownloadState::InProgress,
            started_at: filter_updater::current_utc_timestamp(),
        };
        self.incognito_downloads.insert(0, entry.clone());
        self.incognito_download_tokens.insert(token, id);
        self.incognito_id_to_token.insert(id, token);
        entry
    }

    fn update_incognito_download_progress(
        &mut self,
        token: u64,
        received_bytes: i64,
        total_bytes: i64,
        state: DownloadState,
    ) -> Option<DownloadEntry> {
        let &id = self.incognito_download_tokens.get(&token)?;
        let updated = self
            .incognito_downloads
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| {
                d.received_bytes = received_bytes;
                d.total_bytes = total_bytes;
                d.state = state;
                d.clone()
            });
        if state != DownloadState::InProgress {
            self.incognito_download_tokens.remove(&token);
            self.incognito_id_to_token.remove(&id);
            download_manager::remove_active_operation(token);
        }
        updated
    }

    fn take_incognito_download_token(&mut self, id: i64) -> Option<u64> {
        if let Some(token) = self.incognito_id_to_token.remove(&id) {
            self.incognito_download_tokens.remove(&token);
            Some(token)
        } else {
            None
        }
    }

    fn cancel_incognito_download(&mut self, id: i64) -> Option<DownloadEntry> {
        self.incognito_downloads
            .iter_mut()
            .find(|d| {
                d.id == id
                    && (d.state == DownloadState::InProgress || d.state == DownloadState::Paused)
            })
            .map(|d| {
                d.state = DownloadState::Cancelled;
                d.clone()
            })
    }

    fn clear_incognito_downloads(&mut self) -> Vec<DownloadItemView> {
        self.incognito_downloads
            .retain(|d| d.state == DownloadState::InProgress || d.state == DownloadState::Paused);
        let active_ids: std::collections::HashSet<i64> =
            self.incognito_downloads.iter().map(|d| d.id).collect();
        self.incognito_download_telemetry
            .retain(|id, _| active_ids.contains(id));
        self.incognito_download_views()
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_browser_window(
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
    adblock_engine: &Arc<AdblockEngine>,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    is_incognito: bool,
    initial_tabs: &[storage::SessionTab],
    default_unlock_copy: bool,
    profile_cfg: TabManagerProfileConfig,
) -> Result<WindowId, Box<dyn std::error::Error>> {
    let title = if is_incognito {
        "BrowserRust (Private)".to_string()
    } else if profile_cfg.profile_id == storage::DEFAULT_PROFILE_ID {
        "BrowserRust".to_string()
    } else {
        format!("BrowserRust — {}", profile_cfg.profile_name)
    };
    let window_icon = tao::window::Icon::from_rgba(
        include_bytes!("../../../assets/icon_64x64.rgba").to_vec(),
        64,
        64,
    )
    .ok();
    let window = WindowBuilder::new()
        .with_title(&title)
        .with_window_icon(window_icon)
        .with_inner_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
        .with_min_inner_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT))
        .build(target)?;

    let window_id = window.id();
    let initial_size = window
        .inner_size()
        .to_logical::<f64>(window.scale_factor());

    let profile_id = profile_cfg.profile_id.clone();
    let profile_name = profile_cfg.profile_name.clone();
    let profile_color = profile_cfg.profile_color.clone();
    let fingerprint = profile_cfg.fingerprint.clone();

    let tab_manager = TabManager::new(
        &window,
        initial_size,
        proxy.clone(),
        Arc::clone(adblock_engine),
        is_incognito,
        Some(DEFAULT_NEW_TAB_URL),
        initial_tabs,
        default_unlock_copy,
        profile_cfg,
    )?;

    let ipc_proxy = proxy.clone();
    let chrome_webview = WebViewBuilder::new()
        .with_custom_protocol("app".to_string(), |_id, request| {
            chrome_protocol_response(request.uri().path())
        })
        .with_url("http://app.localhost/index.html")
        .with_bounds(tab_manager.chrome_rect())
        .with_drag_drop_handler(|_| true)
        .with_navigation_handler(|nav_url| nav_url.starts_with("http://app.localhost/"))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            if !request.uri().to_string().starts_with("http://app.localhost/") {
                return;
            }
            if let Ok(cmd) = serde_json::from_str::<IpcCommand>(request.body()) {
                let _ = ipc_proxy.send_event(UserEvent::IpcCommand { window_id, cmd });
            }
        })
        .build_as_child(&window)?;

    // Ensure Chrome WebView sits underneath Content WebViews in z-order (required for vertical sidebar).
    tab_manager::send_chrome_webview_to_bottom(&chrome_webview, &window);

    windows.insert(
        window_id,
        BrowserWindowState {
            window,
            chrome_webview,
            tab_manager,
            is_incognito,
            profile_id,
            profile_name,
            profile_color,
            fingerprint,
            window_blocked_count: 0,
            find_query: String::new(),
            find_active_match: 0,
            find_total_matches: 0,
            incognito_downloads: Vec::new(),
            incognito_download_tokens: HashMap::new(),
            incognito_id_to_token: HashMap::new(),
            incognito_mt_controls: HashMap::new(),
            incognito_torrent_ids: HashMap::new(),
            incognito_download_telemetry: HashMap::new(),
            next_incognito_download_id: -1,
            incognito_extension_storage: HashMap::new(),
            video_fullscreen_active: false,
            was_fullscreen_before_video: false,
        },
    );

    Ok(window_id)
}

#[allow(clippy::too_many_arguments)]
fn launch_profile_window(
    profile_id: &str,
    cdp_port: Option<u16>,
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
    adblock_engine: &Arc<AdblockEngine>,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    app_state: &mut AppState,
) -> Result<(WindowId, Option<u16>), String> {
    let valid_id = profile_manager::validate_profile_id(profile_id)?;

    // If profile is already open in a window, focus it instead of opening a duplicate.
    if let Some(existing_wid) = app_state.profile_registry.window_id_for_profile(valid_id) {
        if let Some(win) = windows.get(&existing_wid) {
            win.window.set_focus();
            let existing_cdp = app_state
                .profile_registry
                .list_running()
                .into_iter()
                .find(|r| r.profile_id == valid_id)
                .and_then(|r| r.cdp_port);
            return Ok((existing_wid, existing_cdp));
        }
        // Stale registry entry: clean up before launching.
        app_state.profile_registry.unregister_by_profile(valid_id);
    }

    let profile = app_state
        .storage
        .get_profile(valid_id)
        .map_err(|e| format!("Failed to load profile `{valid_id}`: {e}"))?
        .ok_or_else(|| format!("Profile `{valid_id}` not found"))?;

    let profile_dir = if valid_id == storage::DEFAULT_PROFILE_ID {
        tab_manager::default_webview_profile_dir()
    } else {
        profile_manager::profile_webview_data_dir(valid_id)?
    };

    let lock = profile_manager::ProfileLock::acquire(&profile_dir)?;

    let fingerprint = parse_profile_fingerprint(&profile);

    let mut proxy_forwarder: Option<proxy_core::LocalProxyForwarder> = None;
    let mut proxy_arg: Option<String> = None;
    if let Some(ref proxy_id) = profile.proxy_id {
        if let Some(secret) = app_state
            .storage
            .get_proxy_secret(proxy_id)
            .map_err(|e| format!("Failed to load proxy credentials: {e}"))?
        {
            let scheme = proxy_core::ProxyScheme::from_str(&secret.scheme)
                .map_err(|e| format!("Invalid proxy scheme: {e}"))?;
            let cfg = proxy_core::ProxyConfig {
                scheme,
                host: secret.host,
                port: secret.port,
                username: if secret.username.trim().is_empty() {
                    None
                } else {
                    Some(secret.username)
                },
                password: if secret.password.is_empty() {
                    None
                } else {
                    Some(secret.password)
                },
            };
            let forwarder = app_state
                .sync_runtime
                .block_on(proxy_core::LocalProxyForwarder::start(cfg))
                .map_err(|e| format!("Failed to start local proxy forwarder: {e}"))?;
            proxy_arg = Some(forwarder.browser_arg());
            proxy_forwarder = Some(forwarder);
        }
    }

    let browser_args = profile_manager::build_profile_browser_args(
        proxy_arg.as_deref(),
        fingerprint.as_ref(),
        cdp_port,
    );

    let initial_tabs = if app_state.restore_session_on_startup {
        app_state
            .load_session_tabs_for_profile(valid_id)
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let profile_cfg = TabManagerProfileConfig {
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        profile_color: profile.color.clone(),
        profile_data_dir: Some(profile_dir),
        fingerprint: fingerprint.clone(),
        browser_args,
        tab_layout: app_state.tab_layout.clone(),
        sidebar_collapsed: app_state.sidebar_collapsed,
    };

    let wid = spawn_browser_window(
        target,
        proxy,
        adblock_engine,
        windows,
        false,
        &initial_tabs,
        app_state.unlock_copy_default,
        profile_cfg,
    )
    .map_err(|e| format!("Failed to open profile window: {e}"))?;

    app_state.profile_registry.register(
        profile.id.clone(),
        wid,
        cdp_port,
        Some(lock),
        proxy_forwarder,
        fingerprint,
    );
    let _ = app_state.storage.touch_last_opened(&profile.id);

    if let Ok(evt) = app_state.build_profiles_list_event() {
        broadcast_event(windows, &evt);
    }

    Ok((wid, cdp_port))
}

fn close_window_and_cleanup(
    window_id: WindowId,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    app_state: &mut AppState,
) {
    if let Some(removed_win) = windows.remove(&window_id) {
        persist_window_session(&removed_win, app_state);
        for (_, ctrl) in removed_win.incognito_mt_controls {
            ctrl.cancel();
        }
        for token in removed_win.incognito_download_tokens.into_keys() {
            let _ = download_manager::cancel_download(token);
        }
        for (_, torrent_id) in removed_win.incognito_torrent_ids {
            let _ = app_state.torrent_manager.cancel(torrent_id);
        }
        app_state.ai_manager.clear_window(window_id);
        app_state.profile_registry.unregister_by_window(window_id);
        if !windows.is_empty()
            && let Ok(evt) = app_state.build_profiles_list_event()
        {
            broadcast_event(windows, &evt);
        }
    }
}

fn stop_profile_window(
    profile_id: &str,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    app_state: &mut AppState,
) -> Result<(), String> {
    let valid_id = profile_manager::validate_profile_id(profile_id)?;
    let Some(wid) = app_state.profile_registry.window_id_for_profile(valid_id) else {
        return Err(format!("Profile `{valid_id}` is not currently running"));
    };
    close_window_and_cleanup(wid, windows, app_state);
    Ok(())
}

fn sync_window_layout(win: &mut BrowserWindowState) {
    let logical = win
        .window
        .inner_size()
        .to_logical::<f64>(win.window.scale_factor());
    win.tab_manager.resize_all(
        logical.width,
        logical.height,
        win.tab_manager.drawer_open(),
        win.tab_manager.drawer_height(),
    );
    let _ = win.chrome_webview.set_bounds(win.tab_manager.chrome_rect());
}

fn exit_video_fullscreen_ui(win: &mut BrowserWindowState) {
    if !win.video_fullscreen_active {
        return;
    }
    win.video_fullscreen_active = false;
    let _ = win.chrome_webview.set_visible(true);
    if !win.was_fullscreen_before_video {
        win.window.set_fullscreen(None);
    }
    win.was_fullscreen_before_video = false;
    sync_window_layout(win);
}

fn sync_video_fullscreen_after_tab_change(win: &mut BrowserWindowState) {
    if win.video_fullscreen_active && !win.tab_manager.html5_fullscreen_active() {
        exit_video_fullscreen_ui(win);
    }
}

fn emit_event(chrome_webview: &WebView, event: &IpcEvent) {
    if let Ok(json) = serde_json::to_string(event) {
        let script = format!("window.__browserRust.onMessage({json});");
        let _ = chrome_webview.evaluate_script(&script);
    }
}

fn persist_window_session(win: &BrowserWindowState, app_state: &AppState) {
    if win.is_incognito || !app_state.restore_session_on_startup {
        return;
    }
    let snapshot = win.tab_manager.export_session_tabs();
    if let Err(err) = app_state.save_session_tabs_for_profile(&win.profile_id, &snapshot) {
        eprintln!("Warning: failed to persist session tabs: {err}");
    }
}

fn emit_state_update(win: &BrowserWindowState, app_state: &AppState) {
    let active = win.tab_manager.active_tab();
    let current_url = active.map(|t| t.url.clone()).unwrap_or_default();
    let payload = BrowserStatePayload {
        tabs: win.tab_manager.tab_summaries(),
        active_tab_id: win.tab_manager.active_tab_id(),
        is_bookmarked: app_state.is_bookmarked_for_profile(&win.profile_id, &current_url),
        current_url,
        can_go_back: active.map(|t| t.can_go_back).unwrap_or(false),
        can_go_forward: active.map(|t| t.can_go_forward).unwrap_or(false),
        is_loading: active.map(|t| t.is_loading).unwrap_or(false),
        adblock_enabled: app_state.adblock_enabled,
        adblock_global_enabled: app_state.adblock_global_enabled,
        global_blocked_count: if win.is_incognito {
            win.window_blocked_count
        } else {
            app_state.global_blocked_count
        },
        per_tab_blocked_count: active.map(|t| t.blocked_count).unwrap_or(0),
        search_engine: app_state.search_engine,
        is_incognito: win.is_incognito,
        filters_last_updated: app_state.filters_last_updated.clone(),
        filters_rule_count: app_state.filters_rule_count,
        active_media_count: active.map(|t| t.detected_media.len()).unwrap_or(0),
        download_threads: app_state.download_threads,
        min_image_bytes: app_state.min_image_bytes,
        unlock_copy_default: app_state.unlock_copy_default,
        floating_video_button: app_state.floating_video_button,
        translate_target_lang: app_state.translate_target_lang.clone(),
        active_ai_provider: app_state.active_ai_provider.clone(),
        active_ai_model: app_state.active_ai_model.clone(),
        restore_session_on_startup: app_state.restore_session_on_startup,
        tab_layout: win.tab_manager.tab_layout().to_string(),
        sidebar_collapsed: win.tab_manager.sidebar_collapsed(),
        profile_id: win.profile_id.clone(),
        profile_name: win.profile_name.clone(),
        profile_color: win.profile_color.clone(),
        split_tab_id: win.tab_manager.split_tab_id(),
    };
    emit_event(&win.chrome_webview, &IpcEvent::StateUpdate(payload));
}

fn resolve_active_ai_credentials(
    app_state: &mut AppState,
) -> Result<(AiProviderKind, String, String, String), String> {
    let settings = app_state
        .storage
        .get_settings()
        .map_err(|e| format!("Failed to load AI settings: {e}"))?;
    let provider_id = settings.active_ai_provider;
    app_state.active_ai_provider = provider_id.clone();

    let provider_kind = AiProviderKind::from_str(&provider_id)
        .map_err(|e| format!("Invalid AI provider '{provider_id}': {e}"))?;

    let secret_opt = app_state
        .storage
        .get_ai_provider_secret(&provider_id)
        .map_err(|e| format!("Failed to decrypt AI provider configuration: {e}"))?;

    let Some(secret) = secret_opt else {
        app_state.active_ai_model.clear();
        return Err(format!(
            "{} is not configured yet. Configure your API key and model in AI Settings.",
            provider_kind.display_name()
        ));
    };

    app_state.active_ai_model = secret.selected_model.clone();

    let raw_url = if secret.base_url.trim().is_empty() {
        provider_kind.default_base_url().to_string()
    } else {
        secret.base_url
    };
    let base_url = ai_core::validate_base_url(&raw_url).map_err(|e| e.to_string())?;
    let model = secret.selected_model.trim().to_string();
    if model.is_empty() {
        return Err(format!(
            "No model selected for {}. Choose or enter a model in AI Settings.",
            provider_kind.display_name()
        ));
    }

    let is_loopback = base_url.starts_with("http://localhost")
        || base_url.starts_with("http://127.0.0.1")
        || base_url.starts_with("http://[::1]");
    if secret.api_key.trim().is_empty() && !is_loopback {
        return Err(format!(
            "No API key configured for {}. Add your BYOK API key in AI Settings.",
            provider_kind.display_name()
        ));
    }

    Ok((provider_kind, base_url, secret.api_key, model))
}

#[allow(clippy::too_many_arguments)]
fn execute_ai_turn(
    window_id: WindowId,
    win: &BrowserWindowState,
    app_state: &mut AppState,
    proxy: &EventLoopProxy<UserEvent>,
    conversation_id: Option<i64>,
    prompt: String,
    page_context: Option<ai_manager::PageContextPayload>,
    force_new_conversation: bool,
) {
    let trimmed_prompt = prompt.trim().to_string();
    if trimmed_prompt.is_empty() {
        return;
    }

    let (provider_kind, base_url, api_key, model) = match resolve_active_ai_credentials(app_state) {
        Ok(creds) => creds,
        Err(error) => {
            emit_event(
                &win.chrome_webview,
                &IpcEvent::AiStreamError {
                    conversation_id,
                    error,
                },
            );
            return;
        }
    };

    let default_title = ai_manager::make_conversation_title(&trimmed_prompt);
    let (conv_id, conversations, messages) = if win.is_incognito {
        let cid = match conversation_id {
            Some(id)
                if !force_new_conversation
                    && app_state.ai_manager.has_incognito_conversation(window_id, id) =>
            {
                if app_state
                    .ai_manager
                    .list_incognito_messages(window_id, id)
                    .is_empty()
                {
                    app_state.ai_manager.update_incognito_conversation_title(
                        window_id,
                        id,
                        &default_title,
                    );
                }
                id
            }
            _ => {
                app_state
                    .ai_manager
                    .create_incognito_conversation(
                        window_id,
                        &default_title,
                        provider_kind.as_str(),
                        &model,
                    )
                    .id
            }
        };
        let _ = app_state.ai_manager.append_incognito_message(
            window_id,
            cid,
            "user",
            &trimmed_prompt,
        );
        let convs = app_state.ai_manager.list_incognito_conversations(window_id);
        let msgs = app_state.ai_manager.list_incognito_messages(window_id, cid);
        (cid, convs, msgs)
    } else {
        let existing_convs = match app_state.storage.list_ai_conversations() {
            Ok(list) => list,
            Err(err) => {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::AiStreamError {
                        conversation_id,
                        error: format!("Failed to load AI conversations: {err}"),
                    },
                );
                return;
            }
        };

        let cid = match conversation_id {
            Some(id)
                if !force_new_conversation
                    && id > 0
                    && existing_convs.iter().any(|c| c.id == id) =>
            {
                if let Ok(existing_msgs) = app_state.storage.list_ai_messages(id)
                    && existing_msgs.is_empty()
                {
                    let _ = app_state
                        .storage
                        .update_ai_conversation_title(id, &default_title);
                }
                id
            }
            _ => match app_state.storage.create_ai_conversation(
                &default_title,
                provider_kind.as_str(),
                &model,
            ) {
                Ok(rec) => rec.id,
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::AiStreamError {
                            conversation_id,
                            error: format!("Failed to create AI conversation: {err}"),
                        },
                    );
                    return;
                }
            },
        };

        if let Err(err) = app_state
            .storage
            .append_ai_message(cid, "user", &trimmed_prompt)
        {
            emit_event(
                &win.chrome_webview,
                &IpcEvent::AiStreamError {
                    conversation_id: Some(cid),
                    error: format!("Failed to save user message: {err}"),
                },
            );
            return;
        }

        let convs = app_state.storage.list_ai_conversations().unwrap_or_default();
        let msgs = app_state.storage.list_ai_messages(cid).unwrap_or_default();
        (cid, convs, msgs)
    };

    emit_event(
        &win.chrome_webview,
        &IpcEvent::AiConversationsUpdated {
            active_id: Some(conv_id),
            conversations,
        },
    );
    emit_event(
        &win.chrome_webview,
        &IpcEvent::AiMessagesLoaded {
            conversation_id: conv_id,
            messages: messages.clone(),
        },
    );

    let req = AiChatRequest {
        provider: provider_kind,
        base_url,
        api_key,
        model,
        messages: ai_manager::records_to_ai_messages(&messages),
        system_prompt: ai_manager::build_system_prompt(page_context.as_ref()),
    };

    app_state
        .ai_manager
        .spawn_ai_stream(window_id, conv_id, win.is_incognito, req, proxy.clone());
}

fn spawn_hls_enrichment(
    window_id: WindowId,
    tab_id: u64,
    url: String,
    referer: String,
    proxy: EventLoopProxy<UserEvent>,
) {
    let Ok(parsed) = validate_http_url(&url) else {
        return;
    };
    if is_private_or_loopback_host(&parsed) {
        return;
    }
    std::thread::spawn(move || {
        let ref_opt = if referer.trim().is_empty() {
            None
        } else {
            Some(referer.as_str())
        };
        if let Ok(variants) = downloader_core::hls::fetch_and_parse_master(&url, ref_opt, None)
            && !variants.is_empty()
        {
            let _ = proxy.send_event(UserEvent::HlsVariantsResolved {
                window_id,
                tab_id,
                url,
                variants,
            });
        }
    });
}

fn handle_detected_media_items(
    window_id: WindowId,
    tab_id: u64,
    items: Vec<MediaItem>,
    win: &mut BrowserWindowState,
    app_state: &AppState,
    proxy: &EventLoopProxy<UserEvent>,
    allow_hls_enrichment: bool,
) {
    let mut any_changed = false;
    for item in items.into_iter().take(120) {
        let (changed, hls_to_enrich) =
            win.tab_manager
                .record_detected_media(tab_id, item, allow_hls_enrichment);
        if changed {
            any_changed = true;
        }
        if let Some((hls_url, referer)) = hls_to_enrich {
            spawn_hls_enrichment(window_id, tab_id, hls_url, referer, proxy.clone());
        }
    }
    if any_changed {
        emit_state_update(win, app_state);
        if tab_id == win.tab_manager.active_tab_id() {
            let (active_id, media) = win.tab_manager.active_tab_media();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::TabMediaData {
                    tab_id: active_id,
                    items: media,
                },
            );
        }
    }
}

fn start_media_download(
    window_id: WindowId,
    win: &mut BrowserWindowState,
    app_state: &mut AppState,
    proxy: &EventLoopProxy<UserEvent>,
    url: &str,
    filename: Option<String>,
    referer: Option<String>,
    is_hls: bool,
    audio_url: Option<String>,
) -> Result<(), String> {
    let parsed = validate_http_url(url).map_err(|e| e.to_string())?;
    let effective_is_hls = is_hls
        || parsed.path().to_ascii_lowercase().ends_with(".m3u8")
        || parsed
            .query()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains(".m3u8");

    let safe_name = match filename
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(name) => sanitize_filename(name),
        None => filename_from_url(&parsed),
    };

    let dest_dir = download_manager::default_downloads_dir();
    let _ = std::fs::create_dir_all(&dest_dir);
    let initial_save_path = dest_dir.join(&safe_name).to_string_lossy().to_string();

    let effective_referer = referer
        .filter(|r| validate_http_url(r).is_ok())
        .or_else(|| {
            win.tab_manager
                .active_tab()
                .map(|t| t.url.clone())
                .filter(|u| validate_http_url(u).is_ok())
        });

    let safe_audio_url = audio_url.filter(|u| validate_http_url(u).is_ok());

    let threads = clamp_download_threads(app_state.download_threads);
    let control = Arc::new(DownloadControl::new());
    let telemetry = DownloadTelemetry {
        speed_bytes_per_sec: 0,
        active_threads: threads,
        peers: None,
        seeds: None,
        is_torrent: false,
        is_ytdlp: false,
    };

    let (download_id, view) = if win.is_incognito {
        let entry =
            win.create_incognito_mt_download(parsed.as_str(), &safe_name, &initial_save_path, 0);
        let id = entry.id;
        win.incognito_mt_controls.insert(id, Arc::clone(&control));
        win.incognito_download_telemetry.insert(id, telemetry);
        let view = win.to_incognito_download_view(entry);
        (id, view)
    } else {
        let entry = app_state
            .storage
            .create_download(parsed.as_str(), &safe_name, &initial_save_path, 0)
            .map_err(|e| format!("Failed to create download record: {e}"))?;
        let id = entry.id;
        app_state.mt_controls.insert(id, Arc::clone(&control));
        app_state.download_telemetry.insert(id, telemetry);
        let view = app_state.to_download_view(entry);
        (id, view)
    };

    emit_event(
        &win.chrome_webview,
        &IpcEvent::DownloadProgress { item: view },
    );

    let mut req = DownloadRequest::new(parsed.as_str(), dest_dir);
    req.filename = Some(safe_name);
    req.referer = effective_referer;
    req.threads = threads;
    req.audio_url = safe_audio_url;

    download_manager::spawn_multi_thread_download(
        window_id,
        download_id,
        req,
        effective_is_hls,
        control,
        proxy.clone(),
    );

    Ok(())
}

fn spawn_yt_dlp_probe_task(
    window_id: WindowId,
    proxy: &EventLoopProxy<UserEvent>,
    url: String,
    referer: Option<String>,
) {
    let trimmed = url.trim().to_string();
    if let Err(err) = validate_http_url(&trimmed) {
        let _ = proxy.send_event(UserEvent::YtDlpProbeReady {
            window_id,
            url: trimmed,
            result: None,
            error: Some(err.to_string()),
        });
        return;
    }

    let bg_proxy = proxy.clone();
    std::thread::spawn(move || {
        let (result, error) = match probe_yt_dlp(&trimmed, referer.as_deref()) {
            Ok(info) => (Some(info), None),
            Err(err) => (None, Some(err.to_string())),
        };
        let _ = bg_proxy.send_event(UserEvent::YtDlpProbeReady {
            window_id,
            url: trimmed,
            result,
            error,
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn start_yt_dlp_download(
    window_id: WindowId,
    win: &mut BrowserWindowState,
    app_state: &mut AppState,
    proxy: &EventLoopProxy<UserEvent>,
    url: &str,
    quality: Option<String>,
    referer: Option<String>,
    title: Option<String>,
) -> Result<(), String> {
    let parsed = validate_http_url(url).map_err(|e| e.to_string())?;
    let parsed_quality = quality
        .as_deref()
        .map(YtDlpQuality::from_str_lossy)
        .unwrap_or_default();

    let ext = if parsed_quality == YtDlpQuality::AudioMp3 {
        "mp3"
    } else {
        "mp4"
    };
    let safe_name = match title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_title) => {
            let clean = sanitize_filename(raw_title);
            let lower = clean.to_ascii_lowercase();
            if lower.ends_with(".mp4") || lower.ends_with(".mp3") || lower.ends_with(".mkv") || lower.ends_with(".webm") {
                clean
            } else {
                format!("{clean}.{ext}")
            }
        }
        None => {
            let fallback = filename_from_url(&parsed);
            let clean = sanitize_filename(&fallback);
            if clean.contains('.') {
                clean
            } else {
                format!("{clean}.{ext}")
            }
        }
    };

    let dest_dir = download_manager::default_downloads_dir();
    let _ = std::fs::create_dir_all(&dest_dir);
    let initial_save_path = dest_dir.join(&safe_name).to_string_lossy().to_string();

    let effective_referer = referer
        .filter(|r| validate_http_url(r).is_ok())
        .or_else(|| {
            win.tab_manager
                .active_tab()
                .map(|t| t.url.clone())
                .filter(|u| validate_http_url(u).is_ok())
        });

    let control = Arc::new(DownloadControl::new());
    let telemetry = DownloadTelemetry {
        speed_bytes_per_sec: 0,
        active_threads: 1,
        peers: None,
        seeds: None,
        is_torrent: false,
        is_ytdlp: true,
    };

    let (download_id, view) = if win.is_incognito {
        let entry =
            win.create_incognito_mt_download(parsed.as_str(), &safe_name, &initial_save_path, 0);
        let id = entry.id;
        win.incognito_mt_controls.insert(id, Arc::clone(&control));
        win.incognito_download_telemetry.insert(id, telemetry);
        let view = win.to_incognito_download_view(entry);
        (id, view)
    } else {
        let entry = app_state
            .storage
            .create_download(parsed.as_str(), &safe_name, &initial_save_path, 0)
            .map_err(|e| format!("Failed to create download record: {e}"))?;
        let id = entry.id;
        app_state.mt_controls.insert(id, Arc::clone(&control));
        app_state.download_telemetry.insert(id, telemetry);
        let view = app_state.to_download_view(entry);
        (id, view)
    };

    emit_event(
        &win.chrome_webview,
        &IpcEvent::DownloadProgress { item: view },
    );

    download_manager::spawn_yt_dlp_download(
        window_id,
        download_id,
        parsed.to_string(),
        dest_dir,
        parsed_quality,
        effective_referer,
        control,
        proxy.clone(),
    );

    Ok(())
}

fn map_torrent_status(status: TorrentStatus) -> DownloadState {
    match status {
        TorrentStatus::Initializing | TorrentStatus::Downloading => DownloadState::InProgress,
        TorrentStatus::Paused => DownloadState::Paused,
        TorrentStatus::Completed => DownloadState::Completed,
        TorrentStatus::Cancelled => DownloadState::Cancelled,
        TorrentStatus::Error => DownloadState::Interrupted,
    }
}

const MAX_TORRENT_FILE_BYTES: u64 = 16 * 1024 * 1024;

fn validate_local_torrent_file(path_str: &str) -> Result<&Path, String> {
    let trimmed = path_str.trim();
    if !download_manager::is_torrent_file_path(trimmed) {
        return Err("Enter a valid magnet:? URI or an existing local .torrent file path.".to_string());
    }
    let local_path = Path::new(trimmed);
    let meta = std::fs::metadata(local_path).map_err(|_| {
        "Enter a valid magnet:? URI or an existing local .torrent file path.".to_string()
    })?;
    if !meta.is_file() {
        return Err(
            "Enter a valid magnet:? URI or an existing local .torrent file path.".to_string(),
        );
    }
    if meta.len() > MAX_TORRENT_FILE_BYTES {
        return Err("Torrent metadata file exceeds 16 MiB safety limit.".to_string());
    }
    Ok(local_path)
}

fn start_torrent_download(
    window_id: WindowId,
    win: &mut BrowserWindowState,
    app_state: &mut AppState,
    proxy: &EventLoopProxy<UserEvent>,
    source: &str,
) -> Result<(), String> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("Enter a magnet:? link or local .torrent file path.".to_string());
    }

    let dest_dir = download_manager::default_downloads_dir();
    let _ = std::fs::create_dir_all(&dest_dir);

    let snapshot = if is_magnet_uri(trimmed) {
        app_state
            .torrent_manager
            .start_magnet(trimmed, &dest_dir, win.is_incognito)
    } else {
        let local_path = validate_local_torrent_file(trimmed)?;
        app_state
            .torrent_manager
            .start_torrent_file(local_path, &dest_dir, win.is_incognito)
    }
    .map_err(|e| e.to_string())?;

    let telemetry = DownloadTelemetry {
        speed_bytes_per_sec: snapshot.speed_bytes_per_sec,
        active_threads: 0,
        peers: Some(snapshot.peers),
        seeds: Some(snapshot.seeds),
        is_torrent: true,
        is_ytdlp: false,
    };
    let save_path_str = snapshot.save_path.to_string_lossy().to_string();
    let total_i64 = snapshot.total_bytes.min(i64::MAX as u64) as i64;

    let view = if win.is_incognito {
        let entry =
            win.create_incognito_mt_download(trimmed, &snapshot.name, &save_path_str, total_i64);
        let id = entry.id;
        win.incognito_torrent_ids.insert(id, snapshot.id);
        win.incognito_download_telemetry.insert(id, telemetry);
        win.to_incognito_download_view(entry)
    } else {
        let entry = app_state
            .storage
            .create_download(trimmed, &snapshot.name, &save_path_str, total_i64)
            .map_err(|e| format!("Failed to create torrent record: {e}"))?;
        let id = entry.id;
        app_state.torrent_map.insert(id, (window_id, snapshot.id));
        app_state.download_telemetry.insert(id, telemetry);
        app_state.to_download_view(entry)
    };

    emit_event(
        &win.chrome_webview,
        &IpcEvent::DownloadProgress { item: view },
    );

    download_manager::ensure_torrent_poller(
        Arc::clone(&app_state.torrent_manager),
        proxy.clone(),
        Arc::clone(&app_state.torrent_poller_running),
    );

    Ok(())
}

fn apply_torrent_snapshot_to_telemetry(snap: &TorrentSnapshot) -> DownloadTelemetry {
    let terminal = matches!(
        snap.status,
        TorrentStatus::Completed | TorrentStatus::Cancelled | TorrentStatus::Error
    );
    DownloadTelemetry {
        speed_bytes_per_sec: if terminal || snap.status == TorrentStatus::Paused {
            0
        } else {
            snap.speed_bytes_per_sec
        },
        active_threads: 0,
        peers: Some(if terminal { 0 } else { snap.peers }),
        seeds: Some(if terminal { 0 } else { snap.seeds }),
        is_torrent: true,
        is_ytdlp: false,
    }
}

fn broadcast_state_updates(windows: &HashMap<WindowId, BrowserWindowState>, app_state: &AppState) {
    for win in windows.values() {
        emit_state_update(win, app_state);
    }
}

fn broadcast_event(windows: &HashMap<WindowId, BrowserWindowState>, event: &IpcEvent) {
    for win in windows.values() {
        emit_event(&win.chrome_webview, event);
    }
}

fn chrome_protocol_response(path: &str) -> Response<Cow<'static, [u8]>> {
    let (status, mime, body): (StatusCode, &str, &'static [u8]) = match path {
        "/" | "/index.html" => (StatusCode::OK, "text/html; charset=utf-8", CHROME_HTML.as_bytes()),
        "/styles.css" => (StatusCode::OK, "text/css; charset=utf-8", CHROME_CSS.as_bytes()),
        "/app.js" => (
            StatusCode::OK,
            "application/javascript; charset=utf-8",
            CHROME_JS.as_bytes(),
        ),
        _ => (StatusCode::NOT_FOUND, "text/plain; charset=utf-8", b"Not Found"),
    };

    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, mime)
        .header(
            "Content-Security-Policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'none'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        )
        .body(Cow::Borrowed(body))
        .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"" as &[u8])))
}

fn open_find_bar(win: &mut BrowserWindowState) {
    win.tab_manager.set_find_bar_open(true);
    let _ = win.chrome_webview.set_bounds(win.tab_manager.chrome_rect());
    let _ = win.chrome_webview.focus();
    emit_event(
        &win.chrome_webview,
        &IpcEvent::FindBarState {
            open: true,
            query: win.find_query.clone(),
            active_match: win.find_active_match,
            total_matches: win.find_total_matches,
        },
    );
}

fn close_find_bar(win: &mut BrowserWindowState) {
    win.tab_manager.set_find_bar_open(false);
    let _ = win.chrome_webview.set_bounds(win.tab_manager.chrome_rect());
    let _ = win.tab_manager.clear_find_active();
    win.find_active_match = 0;
    win.find_total_matches = 0;
    emit_event(
        &win.chrome_webview,
        &IpcEvent::FindBarState {
            open: false,
            query: win.find_query.clone(),
            active_match: 0,
            total_matches: 0,
        },
    );
}

fn toggle_active_bookmark(win: &BrowserWindowState, app_state: &AppState) {
    if let Some(tab) = win.tab_manager.active_tab() {
        let url = tab.url.clone();
        let title = tab.title.clone();
        match app_state.toggle_bookmark_for_profile(&win.profile_id, &url, &title) {
            Ok(bookmarks) => {
                emit_event(&win.chrome_webview, &IpcEvent::BookmarksData { bookmarks });
            }
            Err(err) => {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to update bookmark: {err}"),
                    },
                );
            }
        }
    }
    emit_state_update(win, app_state);
}

fn handle_shortcut_action(
    action: ShortcutActionId,
    window_id: WindowId,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    app_state: &mut AppState,
    adblock_engine: &Arc<AdblockEngine>,
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
) {
    if action == ShortcutActionId::NewIncognitoWindow {
        let incog_cfg = TabManagerProfileConfig {
            profile_id: "incognito".to_string(),
            profile_name: "Private".to_string(),
            profile_color: "#6b7280".to_string(),
            tab_layout: app_state.tab_layout.clone(),
            sidebar_collapsed: app_state.sidebar_collapsed,
            ..Default::default()
        };
        if let Err(err) = spawn_browser_window(
            target,
            proxy,
            adblock_engine,
            windows,
            true,
            &[],
            app_state.unlock_copy_default,
            incog_cfg,
        ) {
            if let Some(win) = windows.get(&window_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to open private window: {err}"),
                    },
                );
            }
        } else {
            broadcast_state_updates(windows, app_state);
        }
        return;
    }

    let Some(win) = windows.get_mut(&window_id) else {
        return;
    };

    let tab_session_dirty = matches!(
        action,
        ShortcutActionId::NewTab
            | ShortcutActionId::CloseTab
            | ShortcutActionId::ReopenClosedTab
            | ShortcutActionId::NextTab
            | ShortcutActionId::PrevTab
            | ShortcutActionId::SelectTab1
            | ShortcutActionId::SelectTab2
            | ShortcutActionId::SelectTab3
            | ShortcutActionId::SelectTab4
            | ShortcutActionId::SelectTab5
            | ShortcutActionId::SelectTab6
            | ShortcutActionId::SelectTab7
            | ShortcutActionId::SelectTab8
            | ShortcutActionId::SelectLastTab
    );

    match action {
        ShortcutActionId::NewTab => {
            if let Err(err) = win.tab_manager.create_tab(&win.window, None) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to open tab: {err}"),
                    },
                );
            } else {
                sync_video_fullscreen_after_tab_change(win);
            }
            emit_state_update(win, app_state);
        }
        ShortcutActionId::CloseTab => {
            if let Err(err) = win.tab_manager.close_active_tab(&win.window) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to close tab: {err}"),
                    },
                );
            } else {
                sync_video_fullscreen_after_tab_change(win);
            }
            emit_state_update(win, app_state);
        }
        ShortcutActionId::ReopenClosedTab => {
            match win.tab_manager.reopen_closed_tab(&win.window) {
                Ok(Some(_)) => {
                    sync_video_fullscreen_after_tab_change(win);
                    emit_state_update(win, app_state);
                }
                Ok(None) => {}
                Err(err) => emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to reopen tab: {err}"),
                    },
                ),
            }
        }
        ShortcutActionId::NextTab => {
            if win.tab_manager.switch_tab_relative(1) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::PrevTab => {
            if win.tab_manager.switch_tab_relative(-1) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab1 => {
            if win.tab_manager.select_tab_by_index(0) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab2 => {
            if win.tab_manager.select_tab_by_index(1) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab3 => {
            if win.tab_manager.select_tab_by_index(2) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab4 => {
            if win.tab_manager.select_tab_by_index(3) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab5 => {
            if win.tab_manager.select_tab_by_index(4) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab6 => {
            if win.tab_manager.select_tab_by_index(5) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab7 => {
            if win.tab_manager.select_tab_by_index(6) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab8 => {
            if win.tab_manager.select_tab_by_index(7) {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectLastTab => {
            if win.tab_manager.select_last_tab() {
                sync_video_fullscreen_after_tab_change(win);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::FocusOmnibox => {
            let _ = win.chrome_webview.focus();
            emit_event(&win.chrome_webview, &IpcEvent::FocusOmnibox);
        }
        ShortcutActionId::Back => {
            let _ = win.tab_manager.go_back();
            emit_state_update(win, app_state);
        }
        ShortcutActionId::Forward => {
            let _ = win.tab_manager.go_forward();
            emit_state_update(win, app_state);
        }
        ShortcutActionId::Reload => {
            let _ = win.tab_manager.reload_or_stop(false);
            emit_state_update(win, app_state);
        }
        ShortcutActionId::HardReload => {
            let _ = win.tab_manager.hard_reload_active();
            emit_state_update(win, app_state);
        }
        ShortcutActionId::StopOrEscape => {
            if win.video_fullscreen_active || win.tab_manager.html5_fullscreen_active() {
                return;
            }
            if win.tab_manager.find_bar_open() {
                close_find_bar(win);
            } else {
                let _ = win.tab_manager.reload_or_stop(true);
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::BookmarkPage => {
            toggle_active_bookmark(win, app_state);
        }
        ShortcutActionId::OpenHistory => {
            let _ = win.chrome_webview.focus();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::OpenPanel {
                    panel: "history".to_string(),
                },
            );
        }
        ShortcutActionId::ToggleFullscreen => {
            if win.video_fullscreen_active {
                win.tab_manager.exit_active_html5_fullscreen();
                win.was_fullscreen_before_video = false;
                exit_video_fullscreen_ui(win);
            } else if win.window.fullscreen().is_some() {
                win.window.set_fullscreen(None);
            } else {
                win.window
                    .set_fullscreen(Some(Fullscreen::Borderless(None)));
            }
        }
        ShortcutActionId::OpenDevTools => {
            win.tab_manager.open_devtools_active();
        }
        ShortcutActionId::FindInPage => {
            open_find_bar(win);
        }
        ShortcutActionId::ZoomIn => {
            if let Err(err) = win.tab_manager.set_zoom(ZoomDirection::In) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Zoom failed: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        ShortcutActionId::ZoomOut => {
            if let Err(err) = win.tab_manager.set_zoom(ZoomDirection::Out) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Zoom failed: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        ShortcutActionId::ZoomReset => {
            if let Err(err) = win.tab_manager.set_zoom(ZoomDirection::Reset) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Zoom reset failed: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        ShortcutActionId::OpenDownloads => {
            let _ = win.chrome_webview.focus();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::OpenPanel {
                    panel: "downloads".to_string(),
                },
            );
        }
        ShortcutActionId::ToggleAiPanel => {
            let _ = win.chrome_webview.focus();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::AiPanelOpened { prefill: None },
            );
        }
        ShortcutActionId::NewIncognitoWindow => {}
    }
    if tab_session_dirty {
        persist_window_session(win, app_state);
    }
}

fn handle_ipc_command(
    cmd: IpcCommand,
    window_id: WindowId,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    app_state: &mut AppState,
    adblock_engine: &Arc<AdblockEngine>,
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
) {
    match cmd {
        IpcCommand::NewIncognitoWindow => {
            let incog_cfg = TabManagerProfileConfig {
                profile_id: "incognito".to_string(),
                profile_name: "Private".to_string(),
                profile_color: "#6b7280".to_string(),
                tab_layout: app_state.tab_layout.clone(),
                sidebar_collapsed: app_state.sidebar_collapsed,
                ..Default::default()
            };
            if let Err(err) = spawn_browser_window(
                target,
                proxy,
                adblock_engine,
                windows,
                true,
                &[],
                app_state.unlock_copy_default,
                incog_cfg,
            ) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to open private window: {err}"),
                        },
                    );
                }
            } else {
                broadcast_state_updates(windows, app_state);
            }
            return;
        }
        IpcCommand::SetTabLayout { layout } => {
            match app_state.set_tab_layout(&layout) {
                Ok(normalized) => {
                    for win in windows.values_mut() {
                        win.tab_manager.set_tab_layout(&normalized);
                        sync_window_layout(win);
                        tab_manager::send_chrome_webview_to_bottom(&win.chrome_webview, &win.window);
                    }
                    broadcast_state_updates(windows, app_state);
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to set tab layout: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::SetSidebarCollapsed { collapsed } => {
            app_state.sidebar_collapsed = collapsed;
            if let Some(win) = windows.get_mut(&window_id) {
                win.tab_manager.set_sidebar_collapsed(collapsed);
                sync_window_layout(win);
                emit_state_update(win, app_state);
            }
            return;
        }
        IpcCommand::ListProfiles => {
            if let Some(win) = windows.get(&window_id) {
                match app_state.build_profiles_list_event() {
                    Ok(evt) => emit_event(&win.chrome_webview, &evt),
                    Err(err) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to list profiles: {err}"),
                        },
                    ),
                }
            }
            return;
        }
        IpcCommand::CreateProfile {
            name,
            group_id,
            color,
            notes,
            proxy_id,
            tags,
            seed,
            sync_enabled,
        } => {
            let eff_seed = seed.unwrap_or_else(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(1);
                (nanos & (i64::MAX as u64)).max(1)
            });
            let fp = fingerprint_core::generate_fingerprint(eff_seed);
            let fp_json = serde_json::to_string(&fp).unwrap_or_else(|_| "{}".to_string());
            let input = storage::NewProfileInput {
                name,
                group_id,
                tags: tags.unwrap_or_default(),
                color,
                notes,
                proxy_id,
                fingerprint_seed: Some((eff_seed & (i64::MAX as u64)) as i64),
                fingerprint_json: Some(fp_json),
                sync_enabled: sync_enabled.unwrap_or(false),
            };
            match app_state.storage.create_profile(&input) {
                Ok(created) => {
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: format!("Created profile \"{}\".", created.name),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to create profile: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::BatchCreateProfiles {
            prefix,
            count,
            group_id,
            color,
        } => {
            let clamped = count.clamp(1, 50);
            let template = storage::NewProfileInput {
                name: prefix.clone(),
                group_id,
                color,
                ..Default::default()
            };
            match app_state.storage.batch_create_profiles(&prefix, clamped, &template) {
                Ok(created) => {
                    for p in &created {
                        let fp =
                            fingerprint_core::generate_fingerprint(p.fingerprint_seed.max(1) as u64);
                        if let Ok(fp_json) = serde_json::to_string(&fp) {
                            let _ = app_state.storage.update_profile(
                                &p.id,
                                &storage::UpdateProfileInput {
                                    fingerprint_json: Some(fp_json),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: format!("Created {} profiles.", created.len()),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Batch create failed: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::UpdateProfile {
            id,
            name,
            group_id,
            color,
            notes,
            proxy_id,
            tags,
            fingerprint_json,
            sync_enabled,
        } => {
            let input = storage::UpdateProfileInput {
                name,
                group_id,
                tags,
                color,
                notes,
                proxy_id,
                fingerprint_seed: None,
                fingerprint_json,
                sync_enabled,
            };
            match app_state.storage.update_profile(&id, &input) {
                Ok(Some(updated)) => {
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: format!("Updated profile \"{}\".", updated.name),
                            },
                        );
                    }
                }
                Ok(None) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: "Profile not found.".to_string(),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to update profile: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::DeleteProfile { id } => {
            if app_state.profile_registry.is_running(&id) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast {
                            ok: false,
                            message: "Stop the running profile window before deleting it.".to_string(),
                        },
                    );
                }
                return;
            }
            match app_state.storage.delete_profile(&id) {
                Ok(true) => {
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: "Profile deleted.".to_string(),
                            },
                        );
                    }
                }
                Ok(false) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: "Profile not found.".to_string(),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to delete profile: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::CloneProfile { id, new_name } => {
            match app_state.storage.clone_profile(&id, &new_name) {
                Ok(cloned) => {
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: format!("Cloned profile as \"{}\".", cloned.name),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to clone profile: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::LaunchProfile { id } => {
            match launch_profile_window(&id, None, target, proxy, adblock_engine, windows, app_state) {
                Ok(_) => {
                    broadcast_state_updates(windows, app_state);
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: err,
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::StopProfile { id } => {
            match stop_profile_window(&id, windows, app_state) {
                Ok(()) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: "Profile window stopped.".to_string(),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: err,
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::GenerateFingerprint { seed } => {
            let eff_seed = seed.unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(1)
            });
            let fingerprint = fingerprint_core::generate_fingerprint(eff_seed);
            if let Some(win) = windows.get(&window_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::FingerprintGenerated { fingerprint },
                );
            }
            return;
        }
        IpcCommand::CreateProfileGroup { name, color } => {
            match app_state.storage.create_profile_group(&name, color.as_deref()) {
                Ok(group) => {
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: format!("Created group \"{}\".", group.name),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to create group: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::DeleteProfileGroup { id } => {
            match app_state.storage.delete_profile_group(&id) {
                Ok(_) => {
                    if let Ok(evt) = app_state.build_profiles_list_event() {
                        broadcast_event(windows, &evt);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: "Profile group deleted.".to_string(),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to delete group: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::ListProxies => {
            if let Some(win) = windows.get(&window_id) {
                match app_state.storage.list_proxies_public() {
                    Ok(proxies) => {
                        emit_event(&win.chrome_webview, &IpcEvent::ProxiesList { proxies });
                    }
                    Err(err) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to list proxies: {err}"),
                        },
                    ),
                }
            }
            return;
        }
        IpcCommand::CreateProxy { name, raw_line } => {
            match proxy_core::ProxyConfig::parse_line(&raw_line) {
                Ok(parsed) => {
                    match app_state.storage.create_proxy(
                        &name,
                        parsed.scheme.as_str(),
                        &parsed.host,
                        parsed.port,
                        parsed.username.as_deref().unwrap_or(""),
                        parsed.password.as_deref(),
                    ) {
                        Ok(created) => {
                            if let Ok(proxies) = app_state.storage.list_proxies_public() {
                                broadcast_event(windows, &IpcEvent::ProxiesList { proxies });
                            }
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::V5ActionToast {
                                        ok: true,
                                        message: format!("Added proxy \"{}\".", created.name),
                                    },
                                );
                            }
                        }
                        Err(err) => {
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::V5ActionToast {
                                        ok: false,
                                        message: format!("Failed to save proxy: {err}"),
                                    },
                                );
                            }
                        }
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Invalid proxy format: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::DeleteProxy { id } => {
            match app_state.storage.delete_proxy(&id) {
                Ok(_) => {
                    if let Ok(proxies) = app_state.storage.list_proxies_public() {
                        broadcast_event(windows, &IpcEvent::ProxiesList { proxies });
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: "Proxy deleted.".to_string(),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to delete proxy: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::CheckProxy { id } => {
            let secret = match app_state.storage.get_proxy_secret(&id) {
                Ok(Some(s)) => s,
                Ok(None) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ProxyChecked {
                                proxy_id: id,
                                ok: false,
                                ip: None,
                                country: None,
                                timezone: None,
                                latency_ms: None,
                                error: Some("Proxy not found".to_string()),
                            },
                        );
                    }
                    return;
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ProxyChecked {
                                proxy_id: id,
                                ok: false,
                                ip: None,
                                country: None,
                                timezone: None,
                                latency_ms: None,
                                error: Some(format!("Failed to decrypt proxy credentials: {err}")),
                            },
                        );
                    }
                    return;
                }
            };
            let scheme = match proxy_core::ProxyScheme::from_str(&secret.scheme) {
                Ok(s) => s,
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ProxyChecked {
                                proxy_id: id,
                                ok: false,
                                ip: None,
                                country: None,
                                timezone: None,
                                latency_ms: None,
                                error: Some(err.to_string()),
                            },
                        );
                    }
                    return;
                }
            };
            let cfg = proxy_core::ProxyConfig {
                scheme,
                host: secret.host,
                port: secret.port,
                username: if secret.username.trim().is_empty() {
                    None
                } else {
                    Some(secret.username)
                },
                password: if secret.password.is_empty() {
                    None
                } else {
                    Some(secret.password)
                },
            };
            let bg_proxy = proxy.clone();
            let bg_storage = Arc::clone(&app_state.storage);
            app_state.sync_runtime.spawn(async move {
                match proxy_core::check_proxy(&cfg, std::time::Duration::from_secs(15)).await {
                    Ok(res) => {
                        let _ = bg_storage.update_proxy_health(
                            &id,
                            &res.ip,
                            &res.country,
                            &res.timezone,
                            Some(res.latency_ms as i64),
                        );
                        let _ = bg_proxy.send_event(UserEvent::ProxyCheckCompleted {
                            window_id,
                            proxy_id: id,
                            ok: true,
                            ip: Some(res.ip),
                            country: Some(res.country),
                            timezone: Some(res.timezone),
                            latency_ms: Some(res.latency_ms),
                            error: None,
                        });
                    }
                    Err(err) => {
                        let _ = bg_proxy.send_event(UserEvent::ProxyCheckCompleted {
                            window_id,
                            proxy_id: id,
                            ok: false,
                            ip: None,
                            country: None,
                            timezone: None,
                            latency_ms: None,
                            error: Some(err.to_string()),
                        });
                    }
                }
            });
            return;
        }
        IpcCommand::ImportProfileCookies {
            profile_id,
            format,
            content,
        } => {
            let parsed = if format.trim().eq_ignore_ascii_case("netscape") {
                Ok(profile_manager::parse_cookies_netscape(&content))
            } else {
                profile_manager::parse_cookies_json(&content)
            };
            let (ok, message) = match parsed {
                Ok(cookies) if cookies.is_empty() => {
                    (false, "No valid cookies found in input.".to_string())
                }
                Ok(cookies) => {
                    if let Some(target_wid) =
                        app_state.profile_registry.window_id_for_profile(&profile_id)
                        && let Some(target_win) = windows.get(&target_wid)
                        && let Some(active_tab) = target_win.tab_manager.active_tab()
                    {
                        match profile_manager::import_cookies_to_webview(&active_tab.webview, &cookies)
                        {
                            Ok(count) => (
                                true,
                                format!("Imported {count} cookies into running profile."),
                            ),
                            Err(err) => (false, format!("Cookie import failed: {err}")),
                        }
                    } else {
                        (
                            false,
                            format!(
                                "Parsed {} cookies, but profile must be running to import into WebView2.",
                                cookies.len()
                            ),
                        )
                    }
                }
                Err(err) => (false, format!("Cookie parse error: {err}")),
            };
            if let Some(win) = windows.get(&window_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::V5ActionToast { ok, message },
                );
            }
            return;
        }
        IpcCommand::ExportProfileBackup {
            profile_id,
            passphrase,
            dest_path,
        } => {
            let res: Result<String, String> = (|| {
                let profile = app_state
                    .storage
                    .get_profile(&profile_id)
                    .map_err(|e| format!("Failed to load profile: {e}"))?
                    .ok_or_else(|| "Profile not found".to_string())?;
                let proxy_entry = if let Some(ref pid) = profile.proxy_id {
                    app_state
                        .storage
                        .get_proxy_secret(pid)
                        .map_err(|e| format!("Failed to load proxy: {e}"))?
                        .map(|s| profile_manager::ProxyBackupEntry {
                            name: s.name,
                            scheme: s.scheme,
                            host: s.host,
                            port: s.port,
                            username: s.username,
                            password: s.password,
                        })
                } else {
                    None
                };
                let payload = profile_manager::ProfileBackupPayload {
                    version: profile_manager::PROFILE_BACKUP_VERSION,
                    profile_name: profile.name.clone(),
                    color: profile.color,
                    tags: profile.tags,
                    notes: profile.notes,
                    fingerprint_seed: profile.fingerprint_seed,
                    fingerprint_json: profile.fingerprint_json,
                    proxy: proxy_entry,
                    cookies: Vec::new(),
                };
                let encrypted = profile_manager::export_profile_backup(&payload, &passphrase)?;
                let trimmed_dest = dest_path.trim();
                if trimmed_dest.is_empty() {
                    return Err("Destination path must not be empty".to_string());
                }
                std::fs::write(trimmed_dest, encrypted)
                    .map_err(|e| format!("Failed to write backup file: {e}"))?;
                Ok(format!("Exported \"{}\" to {trimmed_dest}.", profile.name))
            })();
            if let Some(win) = windows.get(&window_id) {
                match res {
                    Ok(message) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast { ok: true, message },
                    ),
                    Err(message) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast { ok: false, message },
                    ),
                }
            }
            return;
        }
        IpcCommand::ImportProfileBackup {
            src_path,
            passphrase,
        } => {
            let res: Result<String, String> = (|| {
                let trimmed_src = src_path.trim();
                if trimmed_src.is_empty() {
                    return Err("Source backup path must not be empty".to_string());
                }
                let bytes = std::fs::read(trimmed_src)
                    .map_err(|e| format!("Failed to read backup file: {e}"))?;
                let payload = profile_manager::import_profile_backup(&bytes, &passphrase)?;
                let restored_proxy_id = if let Some(ref p) = payload.proxy {
                    let created_proxy = app_state
                        .storage
                        .create_proxy(
                            &p.name,
                            &p.scheme,
                            &p.host,
                            p.port,
                            &p.username,
                            if p.password.is_empty() {
                                None
                            } else {
                                Some(p.password.as_str())
                            },
                        )
                        .map_err(|e| format!("Failed to restore proxy: {e}"))?;
                    Some(created_proxy.id)
                } else {
                    None
                };
                let created = app_state
                    .storage
                    .create_profile(&storage::NewProfileInput {
                        name: payload.profile_name,
                        group_id: None,
                        tags: payload.tags,
                        color: Some(payload.color),
                        notes: Some(payload.notes),
                        proxy_id: restored_proxy_id,
                        fingerprint_seed: Some(payload.fingerprint_seed),
                        fingerprint_json: Some(payload.fingerprint_json),
                        sync_enabled: false,
                    })
                    .map_err(|e| format!("Failed to restore profile: {e}"))?;
                Ok(format!("Imported profile \"{}\".", created.name))
            })();
            if res.is_ok() {
                if let Ok(evt) = app_state.build_profiles_list_event() {
                    broadcast_event(windows, &evt);
                }
                if let Ok(proxies) = app_state.storage.list_proxies_public() {
                    broadcast_event(windows, &IpcEvent::ProxiesList { proxies });
                }
            }
            if let Some(win) = windows.get(&window_id) {
                match res {
                    Ok(message) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast { ok: true, message },
                    ),
                    Err(message) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast { ok: false, message },
                    ),
                }
            }
            return;
        }
        IpcCommand::GetSyncStatus => {
            if let Some(win) = windows.get(&window_id) {
                let status = sync_manager::current_sync_status(
                    &app_state.storage,
                    app_state.sync_in_progress,
                    app_state.sync_last_error.clone(),
                );
                emit_event(&win.chrome_webview, &IpcEvent::SyncStatusUpdated { status });
            }
            return;
        }
        IpcCommand::SetGoogleClientId { client_id } => {
            let save_res = app_state.set_google_client_id(&client_id);
            let status = sync_manager::current_sync_status(
                &app_state.storage,
                app_state.sync_in_progress,
                app_state.sync_last_error.clone(),
            );
            broadcast_event(windows, &IpcEvent::SyncStatusUpdated { status });
            if let Some(win) = windows.get(&window_id) {
                match save_res {
                    Ok(()) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast {
                            ok: true,
                            message: "Saved Google OAuth Client ID.".to_string(),
                        },
                    ),
                    Err(err) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast {
                            ok: false,
                            message: format!("Failed to save Google Client ID: {err}"),
                        },
                    ),
                }
            }
            return;
        }
        IpcCommand::StartGoogleSignIn => {
            let client_id = app_state.google_client_id.clone();
            let bg_storage = Arc::clone(&app_state.storage);
            let bg_proxy = proxy.clone();
            app_state.sync_runtime.spawn(async move {
                let result = sync_manager::run_google_sign_in(client_id, bg_storage).await;
                let _ = bg_proxy.send_event(UserEvent::GoogleSignInCompleted { window_id, result });
            });
            return;
        }
        IpcCommand::SignOutGoogle => {
            let bg_storage = Arc::clone(&app_state.storage);
            let bg_proxy = proxy.clone();
            app_state.sync_runtime.spawn(async move {
                let result = sync_manager::run_google_sign_out(bg_storage).await;
                let _ =
                    bg_proxy.send_event(UserEvent::GoogleSignOutCompleted { window_id, result });
            });
            return;
        }
        IpcCommand::RunSyncNow { passphrase } => {
            if app_state.sync_in_progress {
                return;
            }
            app_state.sync_in_progress = true;
            app_state.sync_last_error = None;
            let status = sync_manager::current_sync_status(&app_state.storage, true, None);
            broadcast_event(windows, &IpcEvent::SyncStatusUpdated { status });

            let bg_storage = Arc::clone(&app_state.storage);
            let client_id = app_state.google_client_id.clone();
            let bg_proxy = proxy.clone();
            app_state.sync_runtime.spawn(async move {
                let result = sync_manager::run_sync_now(bg_storage, passphrase, client_id).await;
                let _ = bg_proxy.send_event(UserEvent::SyncNowCompleted { window_id, result });
            });
            return;
        }
        IpcCommand::ListImportSources => {
            if let Some(win) = windows.get(&window_id) {
                let sources = sync_manager::list_browser_import_sources();
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ImportSourcesList { sources },
                );
            }
            return;
        }
        IpcCommand::PreviewBrowserImport { profile_path } => {
            if let Some(win) = windows.get(&window_id) {
                match sync_manager::preview_browser_source(Path::new(&profile_path)) {
                    Ok(preview) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportPreviewReady {
                            preview: Some(preview),
                            error: None,
                        },
                    ),
                    Err(err) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportPreviewReady {
                            preview: None,
                            error: Some(err),
                        },
                    ),
                }
            }
            return;
        }
        IpcCommand::CommitBrowserImport { profile_path } => {
            if let Some(win) = windows.get(&window_id) {
                if win.is_incognito {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportCommitted {
                            ok: false,
                            result: None,
                            error: Some("Cannot import data into a Private window.".to_string()),
                        },
                    );
                    return;
                }
                match sync_manager::commit_browser_source(
                    &app_state.storage,
                    &win.profile_id,
                    Path::new(&profile_path),
                ) {
                    Ok(result) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportCommitted {
                            ok: true,
                            result: Some(result),
                            error: None,
                        },
                    ),
                    Err(err) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportCommitted {
                            ok: false,
                            result: None,
                            error: Some(err),
                        },
                    ),
                }
            }
            return;
        }
        IpcCommand::ImportGoogleTakeout { json_path } => {
            if let Some(win) = windows.get(&window_id) {
                if win.is_incognito {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportCommitted {
                            ok: false,
                            result: None,
                            error: Some("Cannot import data into a Private window.".to_string()),
                        },
                    );
                    return;
                }
                match sync_manager::import_takeout_history_file(
                    &app_state.storage,
                    &win.profile_id,
                    Path::new(&json_path),
                ) {
                    Ok(result) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportCommitted {
                            ok: true,
                            result: Some(result),
                            error: None,
                        },
                    ),
                    Err(err) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ImportCommitted {
                            ok: false,
                            result: None,
                            error: Some(err),
                        },
                    ),
                }
            }
            return;
        }
        IpcCommand::GetLocalApiStatus => {
            if let Some(win) = windows.get(&window_id) {
                let evt = app_state.build_local_api_status_event(false);
                emit_event(&win.chrome_webview, &evt);
            }
            return;
        }
        IpcCommand::SetLocalApiConfig { enabled, port } => {
            let res = app_state.set_local_api_config(enabled, port, proxy);
            let status_evt = app_state.build_local_api_status_event(false);
            broadcast_event(windows, &status_evt);
            if let Some(win) = windows.get(&window_id) {
                match res {
                    Ok(()) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast {
                            ok: true,
                            message: if app_state.local_api_enabled {
                                format!(
                                    "Local API running on http://127.0.0.1:{}",
                                    app_state.local_api_port
                                )
                            } else {
                                "Local API stopped.".to_string()
                            },
                        },
                    ),
                    Err(message) => emit_event(
                        &win.chrome_webview,
                        &IpcEvent::V5ActionToast { ok: false, message },
                    ),
                }
            }
            return;
        }
        IpcCommand::RotateLocalApiToken => {
            match app_state
                .storage
                .rotate_dpapi_token(local_api::LOCAL_API_TOKEN_ID)
            {
                Ok(_) => {
                    if app_state.local_api_enabled {
                        app_state.stop_local_api_server();
                        let _ = app_state.start_local_api_server(proxy);
                    }
                    if let Some(win) = windows.get(&window_id) {
                        let status_evt = app_state.build_local_api_status_event(true);
                        emit_event(&win.chrome_webview, &status_evt);
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: true,
                                message: "Rotated Local API bearer token.".to_string(),
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::V5ActionToast {
                                ok: false,
                                message: format!("Failed to rotate token: {err}"),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::UpdateAdblockFilters => {
            if app_state.filters_updating {
                return;
            }
            app_state.filters_updating = true;
            broadcast_event(
                windows,
                &IpcEvent::FilterUpdateStatus {
                    updating: true,
                    rule_count: app_state.filters_rule_count,
                    last_updated: app_state.filters_last_updated.clone(),
                    message: Some("Downloading EasyList & EasyPrivacy...".to_string()),
                },
            );
            filter_updater::spawn_filter_update(Arc::clone(adblock_engine), proxy.clone());
            return;
        }
        IpcCommand::LoadCustomFiltersFile { path } => {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: "Please enter a filter file path.".to_string(),
                        },
                    );
                }
                return;
            }
            match adblock_engine.load_custom_filter_file(Path::new(trimmed)) {
                Ok(rule_count) => {
                    let updated_at = Some(filter_updater::current_utc_timestamp());
                    if let Err(err) = app_state.set_filter_metadata(updated_at.clone(), rule_count)
                    {
                        eprintln!("Warning: failed to persist filter metadata: {err}");
                    }
                    broadcast_event(
                        windows,
                        &IpcEvent::FilterUpdateStatus {
                            updating: false,
                            rule_count,
                            last_updated: updated_at,
                            message: Some(format!(
                                "Loaded custom filter file ({rule_count} total rules)."
                            )),
                        },
                    );
                    broadcast_state_updates(windows, app_state);
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to load filter file: {err}"),
                            },
                        );
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::FilterUpdateStatus {
                                updating: false,
                                rule_count: app_state.filters_rule_count,
                                last_updated: app_state.filters_last_updated.clone(),
                                message: Some(format!("Failed to load custom filter file: {err}")),
                            },
                        );
                    }
                }
            }
            return;
        }
        IpcCommand::ToggleAdblock { scope } => {
            if let Err(err) = app_state.toggle_adblock(scope, adblock_engine) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save adblock setting: {err}"),
                        },
                    );
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetSearchEngine { engine } => {
            if let Err(err) = app_state.set_search_engine(engine) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save search engine: {err}"),
                        },
                    );
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetDownloadThreads { threads } => {
            if let Err(err) = app_state.set_download_threads(threads) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save download threads: {err}"),
                        },
                    );
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetMinImageBytes { bytes } => {
            if let Err(err) = app_state.set_min_image_bytes(bytes) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save minimum image size filter: {err}"),
                        },
                    );
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetUnlockCopyDefault { enabled } => {
            if let Err(err) = app_state.set_unlock_copy_default(enabled) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save default Unlock Copy setting: {err}"),
                        },
                    );
                }
            } else {
                for win in windows.values_mut() {
                    win.tab_manager.set_default_unlock_copy(enabled);
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetFloatingVideoButton { enabled } => {
            if let Err(err) = app_state.set_floating_video_button(enabled) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!(
                                "Failed to save floating video button setting: {err}"
                            ),
                        },
                    );
                }
            } else {
                for win in windows.values() {
                    win.tab_manager.set_floating_video_button_all_tabs(enabled);
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetTranslateTargetLang { lang } => {
            if let Err(err) = app_state.set_translate_target_lang(&lang) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save translation language: {err}"),
                        },
                    );
                }
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::SetRestoreSessionOnStartup { enabled } => {
            if let Err(err) = app_state.set_restore_session_on_startup(enabled) {
                if let Some(win) = windows.get(&window_id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to save session restore setting: {err}"),
                        },
                    );
                }
            } else if enabled {
                if let Some(active_win) = windows.get(&window_id).filter(|w| !w.is_incognito) {
                    persist_window_session(active_win, app_state);
                } else if let Some(non_incog) = windows.values().find(|w| !w.is_incognito) {
                    persist_window_session(non_incog, app_state);
                }
            } else if let Some(active_win) = windows.get(&window_id).filter(|w| !w.is_incognito) {
                if let Err(err) = app_state.clear_session_tabs_for_profile(&active_win.profile_id) {
                    eprintln!("Warning: failed to clear saved session tabs: {err}");
                }
            } else if let Err(err) = app_state.clear_session_tabs() {
                eprintln!("Warning: failed to clear saved session tabs: {err}");
            }
            broadcast_state_updates(windows, app_state);
            return;
        }
        IpcCommand::ShortcutAction { action } => {
            handle_shortcut_action(
                action,
                window_id,
                windows,
                app_state,
                adblock_engine,
                target,
                proxy,
            );
            return;
        }
        IpcCommand::ReopenClosedTab => {
            handle_shortcut_action(
                ShortcutActionId::ReopenClosedTab,
                window_id,
                windows,
                app_state,
                adblock_engine,
                target,
                proxy,
            );
            return;
        }
        IpcCommand::AiGetProvidersState => {
            match app_state.get_ai_providers_state() {
                Ok((active_provider, providers)) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiProvidersState {
                                active_provider,
                                providers,
                            },
                        );
                        emit_state_update(win, app_state);
                    }
                }
                Err(message) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
                    }
                }
            }
            return;
        }
        IpcCommand::AiSaveProviderConfig {
            provider,
            base_url,
            api_key,
            model,
            set_active,
        } => {
            match app_state.save_ai_provider_config(
                &provider,
                &base_url,
                api_key.as_deref(),
                &model,
                set_active,
            ) {
                Ok((active_provider, providers)) => {
                    broadcast_event(
                        windows,
                        &IpcEvent::AiProvidersState {
                            active_provider,
                            providers,
                        },
                    );
                    broadcast_state_updates(windows, app_state);
                }
                Err(message) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
                    }
                }
            }
            return;
        }
        IpcCommand::AiClearProviderKey { provider } => {
            match app_state.clear_ai_provider_key(&provider) {
                Ok((active_provider, providers)) => {
                    broadcast_event(
                        windows,
                        &IpcEvent::AiProvidersState {
                            active_provider,
                            providers,
                        },
                    );
                    broadcast_state_updates(windows, app_state);
                }
                Err(message) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
                    }
                }
            }
            return;
        }
        IpcCommand::AiSetActiveProvider { provider } => {
            match app_state.set_active_ai_provider(&provider) {
                Ok((active_provider, providers)) => {
                    broadcast_event(
                        windows,
                        &IpcEvent::AiProvidersState {
                            active_provider,
                            providers,
                        },
                    );
                    broadcast_state_updates(windows, app_state);
                }
                Err(message) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
                    }
                }
            }
            return;
        }
        IpcCommand::AiDiscoverModels {
            provider,
            base_url,
            api_key,
        } => {
            match app_state.prepare_ai_model_discovery(&provider, &base_url, api_key.as_deref()) {
                Ok((provider_kind, validated_url, effective_key)) => {
                    app_state.ai_manager.spawn_discover_models(
                        window_id,
                        provider_kind,
                        validated_url,
                        effective_key,
                        proxy.clone(),
                    );
                }
                Err(err) => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiModelsDiscovered {
                                provider: provider.trim().to_ascii_lowercase(),
                                models: Vec::new(),
                                error: Some(err),
                            },
                        );
                    }
                }
            }
            return;
        }
        _ => {}
    }

    if matches!(cmd, IpcCommand::Ready) {
        app_state.sync_active_ai_state();
    }

    let Some(win) = windows.get_mut(&window_id) else {
        return;
    };

    match cmd {
        IpcCommand::Ready => {
            emit_state_update(win, app_state);
        }
        IpcCommand::NewTab { url } => {
            let resolved = url
                .as_deref()
                .map(|raw| resolve_omnibox_input(raw, app_state.search_engine.as_str()))
                .filter(|s| !s.is_empty());
            if let Some(ref target_url) = resolved
                && is_magnet_uri(target_url)
            {
                match start_torrent_download(window_id, win, app_state, proxy, target_url) {
                    Ok(()) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::OpenPanel {
                                panel: "downloads".to_string(),
                            },
                        );
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Torrent failed: {err}"),
                            },
                        );
                    }
                }
                return;
            }
            if let Err(err) = win.tab_manager.create_tab(&win.window, resolved.as_deref()) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to open tab: {err}"),
                    },
                );
            } else {
                sync_video_fullscreen_after_tab_change(win);
                persist_window_session(win, app_state);
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::SwitchTab { tab_id } => {
            if win.tab_manager.switch_tab(tab_id) {
                sync_video_fullscreen_after_tab_change(win);
                persist_window_session(win, app_state);
            }
            emit_state_update(win, app_state);
            let (active_id, items) = win.tab_manager.active_tab_media();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::TabMediaData {
                    tab_id: active_id,
                    items,
                },
            );
        }
        IpcCommand::CloseTab { tab_id } => {
            if let Err(err) = win.tab_manager.close_tab(&win.window, tab_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to close tab: {err}"),
                    },
                );
            } else {
                sync_video_fullscreen_after_tab_change(win);
                persist_window_session(win, app_state);
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::Navigate { input } => {
            let target_url = resolve_omnibox_input(&input, app_state.search_engine.as_str());
            if target_url.is_empty() {
                return;
            }
            if is_magnet_uri(&target_url) {
                match start_torrent_download(window_id, win, app_state, proxy, &target_url) {
                    Ok(()) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::OpenPanel {
                                panel: "downloads".to_string(),
                            },
                        );
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Torrent failed: {err}"),
                            },
                        );
                    }
                }
                return;
            }
            if let Err(err) = win.tab_manager.navigate_active(&target_url) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Navigation error: {err}"),
                    },
                );
            } else {
                persist_window_session(win, app_state);
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::Back => {
            let _ = win.tab_manager.go_back();
            emit_state_update(win, app_state);
        }
        IpcCommand::Forward => {
            let _ = win.tab_manager.go_forward();
            emit_state_update(win, app_state);
        }
        IpcCommand::Reload => {
            let _ = win.tab_manager.reload_or_stop(false);
            emit_state_update(win, app_state);
        }
        IpcCommand::Stop => {
            let _ = win.tab_manager.reload_or_stop(true);
            emit_state_update(win, app_state);
        }
        IpcCommand::ToggleBookmark => {
            toggle_active_bookmark(win, app_state);
        }
        IpcCommand::GetBookmarks => match app_state.list_bookmarks_for_profile(&win.profile_id) {
            Ok(bookmarks) => {
                emit_event(&win.chrome_webview, &IpcEvent::BookmarksData { bookmarks });
            }
            Err(err) => {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to load bookmarks: {err}"),
                    },
                );
            }
        },
        IpcCommand::DeleteBookmark { id } => {
            match app_state.delete_bookmark_for_profile(&win.profile_id, id) {
                Ok(bookmarks) => {
                    emit_event(&win.chrome_webview, &IpcEvent::BookmarksData { bookmarks });
                }
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to delete bookmark: {err}"),
                        },
                    );
                }
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::GetHistory { query, limit } => {
            match app_state.query_history_for_profile(&win.profile_id, query.as_deref(), limit) {
                Ok(entries) => {
                    emit_event(&win.chrome_webview, &IpcEvent::HistoryData { entries });
                }
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to load history: {err}"),
                        },
                    );
                }
            }
        }
        IpcCommand::ClearHistory => match app_state.clear_history_for_profile(&win.profile_id) {
            Ok(entries) => {
                emit_event(&win.chrome_webview, &IpcEvent::HistoryData { entries });
            }
            Err(err) => {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to clear history: {err}"),
                    },
                );
            }
        },
        IpcCommand::SetDrawerOpen { open, panel_height } => {
            let size = win.tab_manager.window_size();
            win.tab_manager
                .resize_all(size.width, size.height, open, panel_height);
            let _ = win.chrome_webview.set_bounds(win.tab_manager.chrome_rect());
        }
        IpcCommand::SetZoom { direction } => {
            if let Err(err) = win.tab_manager.set_zoom(direction) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Zoom failed: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::FindInPage { query, direction } => {
            win.find_query = query.clone();
            if !win.tab_manager.find_bar_open() {
                win.tab_manager.set_find_bar_open(true);
                let _ = win.chrome_webview.set_bounds(win.tab_manager.chrome_rect());
            }
            if let Err(err) = win.tab_manager.find_in_page_active(&query, direction) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Find failed: {err}"),
                    },
                );
            }
        }
        IpcCommand::CloseFindBar => {
            close_find_bar(win);
        }
        IpcCommand::PinTab { tab_id } => {
            if win.tab_manager.toggle_pin_tab(tab_id) {
                persist_window_session(win, app_state);
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::MuteTab { tab_id } => {
            if let Err(err) = win.tab_manager.toggle_mute_tab(tab_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Mute failed: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::GetDownloads => {
            if win.is_incognito {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::DownloadsData {
                        items: win.incognito_download_views(),
                    },
                );
            } else {
                match app_state.list_download_views(100) {
                    Ok(items) => {
                        emit_event(&win.chrome_webview, &IpcEvent::DownloadsData { items });
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to load downloads: {err}"),
                            },
                        );
                    }
                }
            }
        }
        IpcCommand::ClearDownloads => {
            if win.is_incognito {
                let items = win.clear_incognito_downloads();
                emit_event(&win.chrome_webview, &IpcEvent::DownloadsData { items });
            } else {
                match app_state.clear_downloads() {
                    Ok(items) => {
                        emit_event(&win.chrome_webview, &IpcEvent::DownloadsData { items });
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to clear downloads: {err}"),
                            },
                        );
                    }
                }
            }
        }
        IpcCommand::StartTorrent { source } => {
            if let Err(err) = start_torrent_download(window_id, win, app_state, proxy, &source) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to start torrent: {err}"),
                    },
                );
            }
        }
        IpcCommand::PauseDownload { id } => {
            if win.is_incognito {
                if let Some(&torrent_id) = win.incognito_torrent_ids.get(&id) {
                    match app_state.torrent_manager.pause(torrent_id) {
                        Ok(snap) => {
                            win.incognito_download_telemetry
                                .insert(id, apply_torrent_snapshot_to_telemetry(&snap));
                            if let Some(entry) = win
                                .incognito_downloads
                                .iter_mut()
                                .find(|d| d.id == id)
                                .map(|d| {
                                    d.state = DownloadState::Paused;
                                    d.clone()
                                })
                            {
                                let view = win.to_incognito_download_view(entry);
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item: view },
                                );
                            }
                        }
                        Err(err) => {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Failed to pause torrent: {err}"),
                                },
                            );
                        }
                    }
                } else if let Some(ctrl) = win.incognito_mt_controls.get(&id) {
                    ctrl.pause();
                    if let Some(tel) = win.incognito_download_telemetry.get_mut(&id) {
                        tel.speed_bytes_per_sec = 0;
                    }
                    if let Some(entry) = win
                        .incognito_downloads
                        .iter_mut()
                        .find(|d| d.id == id && d.state == DownloadState::InProgress)
                        .map(|d| {
                            d.state = DownloadState::Paused;
                            d.clone()
                        })
                    {
                        let view = win.to_incognito_download_view(entry);
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::DownloadProgress { item: view },
                        );
                    }
                }
            } else if let Some(&(_, torrent_id)) = app_state.torrent_map.get(&id) {
                match app_state.torrent_manager.pause(torrent_id) {
                    Ok(snap) => {
                        app_state
                            .download_telemetry
                            .insert(id, apply_torrent_snapshot_to_telemetry(&snap));
                        if let Ok(Some(existing)) = app_state.get_download(id)
                            && let Ok(updated) = app_state.storage.update_download_progress(
                                id,
                                existing.received_bytes,
                                existing.total_bytes,
                                DownloadState::Paused,
                            )
                        {
                            let view = app_state.to_download_view(updated);
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::DownloadProgress { item: view },
                            );
                        }
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to pause torrent: {err}"),
                            },
                        );
                    }
                }
            } else if let Some(ctrl) = app_state.mt_controls.get(&id) {
                ctrl.pause();
                if let Some(tel) = app_state.download_telemetry.get_mut(&id) {
                    tel.speed_bytes_per_sec = 0;
                }
                if let Ok(Some(existing)) = app_state.get_download(id)
                    && existing.state == DownloadState::InProgress
                    && let Ok(updated) = app_state.storage.update_download_progress(
                        id,
                        existing.received_bytes,
                        existing.total_bytes,
                        DownloadState::Paused,
                    )
                {
                    let view = app_state.to_download_view(updated);
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::DownloadProgress { item: view },
                    );
                }
            }
        }
        IpcCommand::ResumeDownload { id } => {
            if win.is_incognito {
                if let Some(&torrent_id) = win.incognito_torrent_ids.get(&id) {
                    match app_state.torrent_manager.resume(torrent_id) {
                        Ok(snap) => {
                            win.incognito_download_telemetry
                                .insert(id, apply_torrent_snapshot_to_telemetry(&snap));
                            if let Some(entry) = win
                                .incognito_downloads
                                .iter_mut()
                                .find(|d| d.id == id)
                                .map(|d| {
                                    d.state = map_torrent_status(snap.status);
                                    d.clone()
                                })
                            {
                                let view = win.to_incognito_download_view(entry);
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item: view },
                                );
                            }
                            download_manager::ensure_torrent_poller(
                                Arc::clone(&app_state.torrent_manager),
                                proxy.clone(),
                                Arc::clone(&app_state.torrent_poller_running),
                            );
                        }
                        Err(err) => {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Failed to resume torrent: {err}"),
                                },
                            );
                        }
                    }
                } else if let Some(ctrl) = win.incognito_mt_controls.get(&id) {
                    ctrl.resume();
                    if let Some(entry) = win
                        .incognito_downloads
                        .iter_mut()
                        .find(|d| d.id == id && d.state == DownloadState::Paused)
                        .map(|d| {
                            d.state = DownloadState::InProgress;
                            d.clone()
                        })
                    {
                        let view = win.to_incognito_download_view(entry);
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::DownloadProgress { item: view },
                        );
                    }
                }
            } else if let Some(&(_, torrent_id)) = app_state.torrent_map.get(&id) {
                match app_state.torrent_manager.resume(torrent_id) {
                    Ok(snap) => {
                        app_state
                            .download_telemetry
                            .insert(id, apply_torrent_snapshot_to_telemetry(&snap));
                        if let Ok(Some(existing)) = app_state.get_download(id)
                            && let Ok(updated) = app_state.storage.update_download_progress(
                                id,
                                existing.received_bytes,
                                existing.total_bytes,
                                map_torrent_status(snap.status),
                            )
                        {
                            let view = app_state.to_download_view(updated);
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::DownloadProgress { item: view },
                            );
                        }
                        download_manager::ensure_torrent_poller(
                            Arc::clone(&app_state.torrent_manager),
                            proxy.clone(),
                            Arc::clone(&app_state.torrent_poller_running),
                        );
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to resume torrent: {err}"),
                            },
                        );
                    }
                }
            } else if let Some(ctrl) = app_state.mt_controls.get(&id) {
                ctrl.resume();
                if let Ok(Some(existing)) = app_state.get_download(id)
                    && existing.state == DownloadState::Paused
                    && let Ok(updated) = app_state.storage.update_download_progress(
                        id,
                        existing.received_bytes,
                        existing.total_bytes,
                        DownloadState::InProgress,
                    )
                {
                    let view = app_state.to_download_view(updated);
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::DownloadProgress { item: view },
                    );
                }
            }
        }
        IpcCommand::CancelDownload { id } => {
            if win.is_incognito {
                if let Some(torrent_id) = win.incognito_torrent_ids.remove(&id) {
                    let _ = app_state.torrent_manager.cancel(torrent_id);
                } else if let Some(ctrl) = win.incognito_mt_controls.remove(&id) {
                    ctrl.cancel();
                } else if let Some(token) = win.take_incognito_download_token(id)
                    && let Err(err) = download_manager::cancel_download(token)
                {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to cancel download: {err}"),
                        },
                    );
                }
                if let Some(tel) = win.incognito_download_telemetry.get_mut(&id) {
                    tel.speed_bytes_per_sec = 0;
                    tel.active_threads = 0;
                    if tel.is_torrent {
                        tel.peers = Some(0);
                        tel.seeds = Some(0);
                    }
                }
                if let Some(updated) = win.cancel_incognito_download(id) {
                    let view = win.to_incognito_download_view(updated);
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::DownloadProgress { item: view },
                    );
                }
            } else {
                if let Some((_, torrent_id)) = app_state.torrent_map.remove(&id) {
                    let _ = app_state.torrent_manager.cancel(torrent_id);
                } else if let Some(ctrl) = app_state.mt_controls.remove(&id) {
                    ctrl.cancel();
                } else if let Some(token) = app_state.take_download_token(id)
                    && let Err(err) = download_manager::cancel_download(token)
                {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to cancel download: {err}"),
                        },
                    );
                }
                if let Some(tel) = app_state.download_telemetry.get_mut(&id) {
                    tel.speed_bytes_per_sec = 0;
                    tel.active_threads = 0;
                    if tel.is_torrent {
                        tel.peers = Some(0);
                        tel.seeds = Some(0);
                    }
                }
                if let Ok(Some(existing)) = app_state.get_download(id)
                    && (existing.state == DownloadState::InProgress
                        || existing.state == DownloadState::Paused)
                    && let Ok(updated) = app_state.storage.update_download_progress(
                        id,
                        existing.received_bytes,
                        existing.total_bytes,
                        DownloadState::Cancelled,
                    )
                {
                    let view = app_state.to_download_view(updated);
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::DownloadProgress { item: view },
                    );
                }
            }
        }
        IpcCommand::OpenDownloadFile { id } => {
            let lookup = if win.is_incognito {
                Ok(win
                    .incognito_downloads
                    .iter()
                    .find(|d| d.id == id)
                    .cloned())
            } else {
                app_state.get_download(id)
            };
            match lookup {
                Ok(Some(entry))
                    if entry.state == DownloadState::Completed
                        && !entry.save_path.trim().is_empty()
                        && (Path::new(&entry.save_path).is_file()
                            || Path::new(&entry.save_path).is_dir()) =>
                {
                    let path = Path::new(&entry.save_path);
                    let res = if path.is_dir() {
                        Command::new("explorer")
                            .arg(&entry.save_path)
                            .spawn()
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    } else {
                        open_download_file_with_shell(path)
                    };
                    if let Err(err) = res {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to open file: {err}"),
                            },
                        );
                    }
                }
                Ok(Some(_)) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: "Download is not completed or file does not exist."
                                .to_string(),
                        },
                    );
                }
                Ok(None) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: "Download file path not found.".to_string(),
                        },
                    );
                }
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to look up download: {err}"),
                        },
                    );
                }
            }
        }
        IpcCommand::OpenDownloadFolder { id } => {
            let lookup = if win.is_incognito {
                Ok(win
                    .incognito_downloads
                    .iter()
                    .find(|d| d.id == id)
                    .cloned())
            } else {
                app_state.get_download(id)
            };
            match lookup {
                Ok(Some(entry)) if !entry.save_path.trim().is_empty() => {
                    let spawn_res = if Path::new(&entry.save_path).is_dir() {
                        Command::new("explorer").arg(&entry.save_path).spawn()
                    } else {
                        Command::new("explorer")
                            .arg(format!("/select,{}", entry.save_path))
                            .spawn()
                    };
                    if let Err(err) = spawn_res {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to open folder: {err}"),
                            },
                        );
                    }
                }
                Ok(_) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: "Download folder path not found.".to_string(),
                        },
                    );
                }
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to look up download: {err}"),
                        },
                    );
                }
            }
        }
        IpcCommand::InstallExtension { path } => match app_state.install_extension(&path) {
            Ok(items) => {
                emit_event(&win.chrome_webview, &IpcEvent::ExtensionsData { items });
            }
            Err(message) => {
                emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
            }
        },
        IpcCommand::ToggleExtension { id, enabled } => {
            match app_state.toggle_extension(&id, enabled) {
                Ok(items) => {
                    emit_event(&win.chrome_webview, &IpcEvent::ExtensionsData { items });
                }
                Err(message) => {
                    emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
                }
            }
        }
        IpcCommand::RemoveExtension { id } => match app_state.remove_extension(&id) {
            Ok(items) => {
                emit_event(&win.chrome_webview, &IpcEvent::ExtensionsData { items });
            }
            Err(message) => {
                emit_event(&win.chrome_webview, &IpcEvent::ErrorToast { message });
            }
        },
        IpcCommand::GetExtensions => match app_state.list_extensions() {
            Ok(items) => {
                emit_event(&win.chrome_webview, &IpcEvent::ExtensionsData { items });
            }
            Err(err) => {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to load extensions: {err}"),
                    },
                );
            }
        },
        IpcCommand::GetTabMedia => {
            let (tab_id, items) = win.tab_manager.active_tab_media();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::TabMediaData { tab_id, items },
            );
        }
        IpcCommand::ScanTabDomMedia => {
            if let Err(err) = win.tab_manager.scan_active_tab_dom_media() {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to scan page media: {err}"),
                    },
                );
            }
        }
        IpcCommand::DownloadMedia {
            url,
            filename,
            referer,
            is_hls,
            audio_url,
        } => {
            if let Err(err) = start_media_download(
                window_id, win, app_state, proxy, &url, filename, referer, is_hls, audio_url,
            ) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to start media download: {err}"),
                    },
                );
            }
        }
        IpcCommand::DownloadAllImages { items } => {
            let mut started = 0usize;
            for item in items.into_iter().take(50) {
                if start_media_download(
                    window_id,
                    win,
                    app_state,
                    proxy,
                    &item.url,
                    item.filename,
                    item.referer,
                    false,
                    None,
                )
                .is_ok()
                {
                    started += 1;
                }
            }
            if started == 0 {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: "No valid image URLs to download.".to_string(),
                    },
                );
            }
        }
        IpcCommand::ToggleUnlockCopy => {
            if win.tab_manager.toggle_unlock_copy_active().is_some() {
                let active_id = win.tab_manager.active_tab_id();
                win.tab_manager.inject_unlock_copy(active_id);
                emit_state_update(win, app_state);
            }
        }
        IpcCommand::TranslatePage => {
            let active_id = win.tab_manager.active_tab_id();
            let request_id = app_state.issue_translate_batch_nonce(window_id, active_id);
            if let Err(err) = win.tab_manager.trigger_page_translate(active_id, &request_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to start page translation: {err}"),
                    },
                );
            }
        }
        IpcCommand::RestoreOriginalPage => {
            let active_id = win.tab_manager.active_tab_id();
            match win.tab_manager.restore_page_translation(active_id) {
                Ok(true) => emit_state_update(win, app_state),
                Ok(false) => {}
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to restore original page: {err}"),
                        },
                    );
                }
            }
        }
        IpcCommand::AiSendMessage {
            conversation_id,
            prompt,
            include_page_context,
        } => {
            let trimmed = prompt.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            if include_page_context {
                let request_id = ai_manager::generate_request_nonce();
                match win.tab_manager.extract_active_page_context(&request_id) {
                    Ok(Some(tab_id)) => {
                        app_state.ai_manager.insert_pending_request(
                            request_id,
                            ai_manager::PendingAiRequest {
                                window_id,
                                tab_id,
                                conversation_id,
                                prompt: trimmed,
                            },
                        );
                    }
                    Ok(None) | Err(_) => {
                        execute_ai_turn(
                            window_id,
                            win,
                            app_state,
                            proxy,
                            conversation_id,
                            trimmed,
                            None,
                            false,
                        );
                    }
                }
            } else {
                execute_ai_turn(
                    window_id,
                    win,
                    app_state,
                    proxy,
                    conversation_id,
                    trimmed,
                    None,
                    false,
                );
            }
        }
        IpcCommand::AiSearch { query } => {
            let trimmed = query.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            emit_event(
                &win.chrome_webview,
                &IpcEvent::OpenPanel {
                    panel: "ai".to_string(),
                },
            );
            execute_ai_turn(
                window_id, win, app_state, proxy, None, trimmed, None, true,
            );
        }
        IpcCommand::AiStopStream => {
            app_state.ai_manager.cancel_stream(window_id);
            app_state.ai_manager.cancel_pending_for_window(window_id);
        }
        IpcCommand::AiListConversations => {
            if win.is_incognito {
                let conversations = app_state.ai_manager.list_incognito_conversations(window_id);
                let active_id = conversations.first().map(|c| c.id);
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::AiConversationsUpdated {
                        active_id,
                        conversations,
                    },
                );
                if let Some(cid) = active_id {
                    let messages = app_state.ai_manager.list_incognito_messages(window_id, cid);
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::AiMessagesLoaded {
                            conversation_id: cid,
                            messages,
                        },
                    );
                }
            } else {
                match app_state.storage.list_ai_conversations() {
                    Ok(conversations) => {
                        let active_id = conversations.first().map(|c| c.id);
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiConversationsUpdated {
                                active_id,
                                conversations,
                            },
                        );
                        if let Some(cid) = active_id {
                            let messages = app_state.storage.list_ai_messages(cid).unwrap_or_default();
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::AiMessagesLoaded {
                                    conversation_id: cid,
                                    messages,
                                },
                            );
                        }
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamError {
                                conversation_id: None,
                                error: format!("Failed to list AI conversations: {err}"),
                            },
                        );
                    }
                }
            }
        }
        IpcCommand::AiSelectConversation { id } => {
            if win.is_incognito {
                let messages = app_state.ai_manager.list_incognito_messages(window_id, id);
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::AiMessagesLoaded {
                        conversation_id: id,
                        messages,
                    },
                );
            } else {
                match app_state.storage.list_ai_messages(id) {
                    Ok(messages) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiMessagesLoaded {
                                conversation_id: id,
                                messages,
                            },
                        );
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamError {
                                conversation_id: Some(id),
                                error: format!("Failed to load conversation messages: {err}"),
                            },
                        );
                    }
                }
            }
        }
        IpcCommand::AiNewConversation => {
            app_state.ai_manager.cancel_stream(window_id);
            let provider = app_state.active_ai_provider.clone();
            let model = app_state.active_ai_model.clone();
            if win.is_incognito {
                let created = app_state.ai_manager.create_incognito_conversation(
                    window_id, "New Chat", &provider, &model,
                );
                let conversations = app_state.ai_manager.list_incognito_conversations(window_id);
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::AiConversationsUpdated {
                        active_id: Some(created.id),
                        conversations,
                    },
                );
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::AiMessagesLoaded {
                        conversation_id: created.id,
                        messages: Vec::new(),
                    },
                );
            } else {
                match app_state
                    .storage
                    .create_ai_conversation("New Chat", &provider, &model)
                {
                    Ok(created) => {
                        let conversations =
                            app_state.storage.list_ai_conversations().unwrap_or_default();
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiConversationsUpdated {
                                active_id: Some(created.id),
                                conversations,
                            },
                        );
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiMessagesLoaded {
                                conversation_id: created.id,
                                messages: Vec::new(),
                            },
                        );
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamError {
                                conversation_id: None,
                                error: format!("Failed to create conversation: {err}"),
                            },
                        );
                    }
                }
            }
        }
        IpcCommand::AiDeleteConversation { id } => {
            app_state.ai_manager.cancel_stream(window_id);
            if win.is_incognito {
                app_state.ai_manager.delete_incognito_conversation(window_id, id);
                let conversations = app_state.ai_manager.list_incognito_conversations(window_id);
                let next_id = conversations.first().map(|c| c.id);
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::AiConversationsUpdated {
                        active_id: next_id,
                        conversations,
                    },
                );
                if let Some(cid) = next_id {
                    let messages = app_state.ai_manager.list_incognito_messages(window_id, cid);
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::AiMessagesLoaded {
                            conversation_id: cid,
                            messages,
                        },
                    );
                }
            } else {
                match app_state.storage.delete_ai_conversation(id) {
                    Ok(_) => {
                        let conversations =
                            app_state.storage.list_ai_conversations().unwrap_or_default();
                        let next_id = conversations.first().map(|c| c.id);
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiConversationsUpdated {
                                active_id: next_id,
                                conversations,
                            },
                        );
                        if let Some(cid) = next_id {
                            let messages =
                                app_state.storage.list_ai_messages(cid).unwrap_or_default();
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::AiMessagesLoaded {
                                    conversation_id: cid,
                                    messages,
                                },
                            );
                        }
                    }
                    Err(err) => {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamError {
                                conversation_id: Some(id),
                                error: format!("Failed to delete conversation: {err}"),
                            },
                        );
                    }
                }
            }
        }
        IpcCommand::ToggleSplitView { tab_id } => {
            if let Err(err) = win.tab_manager.toggle_split_view(&win.window, tab_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Split View failed: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::CloseSplitView => {
            win.tab_manager.clear_split();
            emit_state_update(win, app_state);
        }
        IpcCommand::ToggleAdblock { .. }
        | IpcCommand::SetSearchEngine { .. }
        | IpcCommand::SetDownloadThreads { .. }
        | IpcCommand::SetMinImageBytes { .. }
        | IpcCommand::SetUnlockCopyDefault { .. }
        | IpcCommand::SetFloatingVideoButton { .. }
        | IpcCommand::SetTranslateTargetLang { .. }
        | IpcCommand::SetRestoreSessionOnStartup { .. }
        | IpcCommand::SetTabLayout { .. }
        | IpcCommand::SetSidebarCollapsed { .. }
        | IpcCommand::ListProfiles
        | IpcCommand::CreateProfile { .. }
        | IpcCommand::BatchCreateProfiles { .. }
        | IpcCommand::UpdateProfile { .. }
        | IpcCommand::DeleteProfile { .. }
        | IpcCommand::CloneProfile { .. }
        | IpcCommand::LaunchProfile { .. }
        | IpcCommand::StopProfile { .. }
        | IpcCommand::GenerateFingerprint { .. }
        | IpcCommand::CreateProfileGroup { .. }
        | IpcCommand::DeleteProfileGroup { .. }
        | IpcCommand::ListProxies
        | IpcCommand::CreateProxy { .. }
        | IpcCommand::DeleteProxy { .. }
        | IpcCommand::CheckProxy { .. }
        | IpcCommand::ImportProfileCookies { .. }
        | IpcCommand::ExportProfileBackup { .. }
        | IpcCommand::ImportProfileBackup { .. }
        | IpcCommand::GetSyncStatus
        | IpcCommand::SetGoogleClientId { .. }
        | IpcCommand::StartGoogleSignIn
        | IpcCommand::SignOutGoogle
        | IpcCommand::RunSyncNow { .. }
        | IpcCommand::ListImportSources
        | IpcCommand::PreviewBrowserImport { .. }
        | IpcCommand::CommitBrowserImport { .. }
        | IpcCommand::ImportGoogleTakeout { .. }
        | IpcCommand::GetLocalApiStatus
        | IpcCommand::SetLocalApiConfig { .. }
        | IpcCommand::RotateLocalApiToken
        | IpcCommand::ShortcutAction { .. }
        | IpcCommand::ReopenClosedTab
        | IpcCommand::NewIncognitoWindow
        | IpcCommand::UpdateAdblockFilters
        | IpcCommand::LoadCustomFiltersFile { .. }
        | IpcCommand::AiGetProvidersState
        | IpcCommand::AiSaveProviderConfig { .. }
        | IpcCommand::AiClearProviderKey { .. }
        | IpcCommand::AiSetActiveProvider { .. }
        | IpcCommand::AiDiscoverModels { .. } => {}
        IpcCommand::YtDlpCheckStatus => {
            let ytdlp_path = find_yt_dlp();
            let ffmpeg_available = find_ffmpeg().is_some();
            emit_event(
                &win.chrome_webview,
                &IpcEvent::YtDlpStatus {
                    available: ytdlp_path.is_some(),
                    ytdlp_path: ytdlp_path.map(|p| p.to_string_lossy().to_string()),
                    ffmpeg_available,
                },
            );
        }
        IpcCommand::YtDlpProbe { url, referer } => {
            let effective_referer = referer.or_else(|| {
                win.tab_manager
                    .active_tab()
                    .map(|t| t.url.clone())
                    .filter(|u| validate_http_url(u).is_ok())
            });
            spawn_yt_dlp_probe_task(window_id, proxy, url, effective_referer);
        }
        IpcCommand::YtDlpDownload {
            url,
            quality,
            referer,
            title,
        } => {
            match start_yt_dlp_download(
                window_id,
                win,
                app_state,
                proxy,
                &url,
                quality,
                referer,
                title,
            ) {
                Ok(()) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::OpenPanel {
                            panel: "downloads".to_string(),
                        },
                    );
                }
                Err(err) => {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to start yt-dlp download: {err}"),
                        },
                    );
                }
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let adblock_engine = Arc::new(AdblockEngine::new());
    let filters_dir = adblock_core::default_filters_dir();
    let loaded_rule_count = adblock_engine.reload_from_dir_or_default(&filters_dir);

    let storage = open_storage()?;
    let mut app_state = AppState::new(storage, &adblock_engine);
    app_state.filters_rule_count = loaded_rule_count;

    let mut windows: HashMap<WindowId, BrowserWindowState> = HashMap::new();
    launch_profile_window(
        storage::DEFAULT_PROFILE_ID,
        None,
        &event_loop,
        &proxy,
        &adblock_engine,
        &mut windows,
        &mut app_state,
    )
    .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;

    if app_state.local_api_enabled
        && let Err(err) = app_state.start_local_api_server(&proxy)
    {
        eprintln!("Warning: failed to auto-start local automation API: {err}");
    }

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                window_id, event, ..
            } => match event {
                WindowEvent::CloseRequested => {
                    close_window_and_cleanup(window_id, &mut windows, &mut app_state);
                    if windows.is_empty() {
                        app_state.profile_registry.shutdown_all();
                        app_state.stop_local_api_server();
                        *control_flow = ControlFlow::Exit;
                    }
                }
                WindowEvent::Resized(physical_size) => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        let logical = physical_size.to_logical::<f64>(win.window.scale_factor());
                        win.tab_manager.resize_all(
                            logical.width,
                            logical.height,
                            win.tab_manager.drawer_open(),
                            win.tab_manager.drawer_height(),
                        );
                        let _ = win.chrome_webview.set_bounds(win.tab_manager.chrome_rect());
                    }
                }
                _ => {}
            },
            Event::UserEvent(user_event) => match user_event {
                UserEvent::IpcCommand { window_id, cmd } => {
                    handle_ipc_command(
                        cmd,
                        window_id,
                        &mut windows,
                        &mut app_state,
                        &adblock_engine,
                        target,
                        &proxy,
                    );
                }
                UserEvent::ShortcutAction { window_id, action } => {
                    handle_shortcut_action(
                        action,
                        window_id,
                        &mut windows,
                        &mut app_state,
                        &adblock_engine,
                        target,
                        &proxy,
                    );
                }
                UserEvent::ContentIpc {
                    window_id,
                    tab_id,
                    source_url,
                    msg,
                } => match msg {
                    ContentIpcMessage::FindResult {
                        active_match,
                        total_matches,
                    } => {
                        if let Some(win) = windows.get_mut(&window_id)
                            && tab_id == win.tab_manager.active_tab_id()
                        {
                            win.find_active_match = active_match;
                            win.find_total_matches = total_matches;
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::FindBarState {
                                    open: win.tab_manager.find_bar_open(),
                                    query: win.find_query.clone(),
                                    active_match,
                                    total_matches,
                                },
                            );
                        }
                    }
                    ContentIpcMessage::ExtensionStorageGet {
                        request_id,
                        extension_id,
                        auth_token,
                        keys,
                    } => {
                        if let Some(win) = windows.get(&window_id) {
                            let result = if win
                                .tab_manager
                                .verify_extension_token(tab_id, &extension_id, &auth_token)
                            {
                                handle_extension_storage_get(
                                    win.is_incognito,
                                    &win.incognito_extension_storage,
                                    &app_state.storage,
                                    &app_state.extension_manager,
                                    Some(source_url.as_str()),
                                    &extension_id,
                                    keys.as_deref(),
                                )
                            } else {
                                serde_json::json!({})
                            };
                            win.tab_manager.resolve_extension_storage_callback(
                                tab_id,
                                &request_id,
                                &result,
                            );
                        }
                    }
                    ContentIpcMessage::ExtensionStorageSet {
                        request_id,
                        extension_id,
                        auth_token,
                        items,
                    } => {
                        if let Some(win) = windows.get_mut(&window_id) {
                            let result = if win
                                .tab_manager
                                .verify_extension_token(tab_id, &extension_id, &auth_token)
                            {
                                handle_extension_storage_set(
                                    win.is_incognito,
                                    &mut win.incognito_extension_storage,
                                    &app_state.storage,
                                    &app_state.extension_manager,
                                    Some(source_url.as_str()),
                                    &extension_id,
                                    &items,
                                )
                            } else {
                                serde_json::Value::Bool(false)
                            };
                            win.tab_manager.resolve_extension_storage_callback(
                                tab_id,
                                &request_id,
                                &result,
                            );
                        }
                    }
                    ContentIpcMessage::MediaDetected { item } => {
                        if let Some(win) = windows.get_mut(&window_id) {
                            handle_detected_media_items(
                                window_id,
                                tab_id,
                                vec![item],
                                win,
                                &app_state,
                                &proxy,
                                false,
                            );
                        }
                    }
                    ContentIpcMessage::DomMediaScanResult { items } => {
                        if let Some(win) = windows.get_mut(&window_id) {
                            handle_detected_media_items(
                                window_id, tab_id, items, win, &app_state, &proxy, false,
                            );
                        }
                    }
                    ContentIpcMessage::TranslateSelectionRequest {
                        request_id,
                        text,
                        rect_x,
                        rect_y,
                    } => {
                        if app_state.take_translate_selection_nonce(&request_id, window_id, tab_id) {
                            let trimmed = text.trim().to_string();
                            if !trimmed.is_empty() {
                                let target_lang = app_state.translate_target_lang.clone();
                                let bg_proxy = proxy.clone();
                                std::thread::spawn(move || {
                                    let (translated_text, error) =
                                        match translator::translate_text(&trimmed, &target_lang) {
                                            Ok(res) => (res, None),
                                            Err(err) => (String::new(), Some(err)),
                                        };
                                    let _ = bg_proxy.send_event(UserEvent::SelectionTranslationReady {
                                        window_id,
                                        tab_id,
                                        translated_text,
                                        rect_x,
                                        rect_y,
                                        error,
                                    });
                                });
                            }
                        }
                    }
                    ContentIpcMessage::TranslateBatchRequest { request_id, texts } => {
                        if !app_state.take_translate_batch_nonce(&request_id, window_id, tab_id) {
                            // Ignore unsolicited translation requests from untrusted page JS.
                        } else if texts.is_empty() {
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::ErrorToast {
                                        message: "No translatable text found on this page."
                                            .to_string(),
                                    },
                                );
                            }
                        } else {
                            let target_lang = app_state.translate_target_lang.clone();
                            let bg_proxy = proxy.clone();
                            std::thread::spawn(move || {
                                let (translations, error) =
                                    match translator::translate_batch(&texts, &target_lang) {
                                        Ok(res) => (res, None),
                                        Err(err) => (Vec::new(), Some(err)),
                                    };
                                let _ = bg_proxy.send_event(UserEvent::BatchTranslationReady {
                                    window_id,
                                    tab_id,
                                    request_id,
                                    translations,
                                    error,
                                });
                            });
                        }
                    }
                    ContentIpcMessage::PageContextExtracted {
                        request_id,
                        title,
                        url,
                        text,
                    } => {
                        if let Some(pending) =
                            app_state
                                .ai_manager
                                .take_pending_request(&request_id, window_id, tab_id)
                            && let Some(win) = windows.get(&window_id)
                        {
                            let ctx = ai_manager::PageContextPayload {
                                title: ai_manager::truncate_page_context(&title, 300),
                                url: ai_manager::truncate_page_context(&url, 1000),
                                text: ai_manager::truncate_page_context(
                                    &text,
                                    ai_manager::MAX_PAGE_CONTEXT_CHARS,
                                ),
                            };
                            execute_ai_turn(
                                window_id,
                                win,
                                &mut app_state,
                                &proxy,
                                pending.conversation_id,
                                pending.prompt,
                                Some(ctx),
                                false,
                            );
                        }
                    }
                    ContentIpcMessage::FloatingDownloadRequested {
                        page_url: _,
                        video_url: _,
                    } => {
                        if app_state.floating_video_button
                            && let Some(win) = windows.get(&window_id)
                        {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::OpenPanel {
                                    panel: "media".to_string(),
                                },
                            );
                        }
                    }
                },
                UserEvent::PageLoadStarted {
                    window_id,
                    tab_id,
                    url,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        win.tab_manager.on_page_load_started(tab_id, url);
                        emit_state_update(win, &app_state);
                        if tab_id == win.tab_manager.active_tab_id() {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::TabMediaData {
                                    tab_id,
                                    items: Vec::new(),
                                },
                            );
                        }
                    }
                }
                UserEvent::PageLoadFinished {
                    window_id,
                    tab_id,
                    url,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        win.tab_manager.on_page_load_finished(tab_id, url.clone());
                        if win.tab_manager.tab(tab_id).is_some_and(|t| t.unlock_copy) {
                            win.tab_manager.inject_unlock_copy(tab_id);
                        }
                        win.tab_manager
                            .inject_floating_video_button(tab_id, app_state.floating_video_button);
                        win.tab_manager.inject_cosmetic_css(tab_id, &url);
                        win.tab_manager
                            .inject_extensions(tab_id, &url, &app_state.extension_manager);
                        let title = win
                            .tab_manager
                            .tab(tab_id)
                            .map(|t| t.title.clone())
                            .unwrap_or_else(|| url.clone());
                        if let Err(err) = app_state.record_visit_for_profile_window(
                            win.is_incognito,
                            &win.profile_id,
                            &url,
                            &title,
                        ) {
                            eprintln!("Warning: failed to record history visit for {url}: {err}");
                        } else if !win.is_incognito
                            && win.tab_manager.drawer_open()
                            && let Ok(entries) =
                                app_state.current_history_snapshot_for_profile(&win.profile_id)
                        {
                            emit_event(&win.chrome_webview, &IpcEvent::HistoryData { entries });
                        }
                        persist_window_session(win, &app_state);
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::TitleChanged {
                    window_id,
                    tab_id,
                    title,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        win.tab_manager.on_title_changed(tab_id, title);
                        persist_window_session(win, &app_state);
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::NavigationRequested {
                    window_id,
                    tab_id,
                    url,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        win.tab_manager.on_navigation_requested(tab_id, url);
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::SourceChanged {
                    window_id,
                    tab_id,
                    url,
                    is_new_document,
                    can_go_back,
                    can_go_forward,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        let url_changed = win.tab_manager.on_source_changed(
                            tab_id,
                            url.clone(),
                            is_new_document,
                            can_go_back,
                            can_go_forward,
                        );
                        if url_changed {
                            if !is_new_document {
                                let title = win
                                    .tab_manager
                                    .tab(tab_id)
                                    .map(|t| t.title.clone())
                                    .unwrap_or_else(|| url.clone());
                                if let Err(err) = app_state.record_visit_for_profile_window(
                                    win.is_incognito,
                                    &win.profile_id,
                                    &url,
                                    &title,
                                ) {
                                    eprintln!(
                                        "Warning: failed to record SPA history visit for {url}: {err}"
                                    );
                                } else if !win.is_incognito
                                    && win.tab_manager.drawer_open()
                                    && let Ok(entries) = app_state
                                        .current_history_snapshot_for_profile(&win.profile_id)
                                {
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::HistoryData { entries },
                                    );
                                }
                            }
                            persist_window_session(win, &app_state);
                        }
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::HistoryChanged {
                    window_id,
                    tab_id,
                    can_go_back,
                    can_go_forward,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        win.tab_manager
                            .on_history_changed(tab_id, can_go_back, can_go_forward);
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::OpenUrlInNewTab { window_id, url } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        if let Err(err) = win.tab_manager.create_tab(&win.window, Some(&url)) {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Failed to open tab: {err}"),
                                },
                            );
                        } else {
                            sync_video_fullscreen_after_tab_change(win);
                            persist_window_session(win, &app_state);
                        }
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::AdBlocked { window_id, tab_id } => {
                    if adblock_engine.is_enabled()
                        && let Some(win) = windows.get_mut(&window_id)
                        && win.tab_manager.on_ad_blocked(tab_id)
                    {
                        win.window_blocked_count += 1;
                        if !win.is_incognito {
                            app_state.global_blocked_count += 1;
                        }
                        emit_state_update(win, &app_state);
                    }
                }
                UserEvent::DownloadStarted {
                    window_id,
                    token,
                    url,
                    filename,
                    save_path,
                    total_bytes,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        if win.is_incognito {
                            let item = win.record_incognito_download_started(
                                token,
                                &url,
                                &filename,
                                &save_path,
                                total_bytes,
                            );
                            let view = win.to_incognito_download_view(item);
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::DownloadProgress { item: view },
                            );
                        } else {
                            match app_state.record_download_started(
                                token,
                                &url,
                                &filename,
                                &save_path,
                                total_bytes,
                            ) {
                                Ok(item) => {
                                    let view = app_state.to_download_view(item);
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::DownloadProgress { item: view },
                                    );
                                }
                                Err(err) => {
                                    eprintln!("Warning: failed to persist download start: {err}");
                                }
                            }
                        }
                    }
                }
                UserEvent::DownloadUpdated {
                    window_id,
                    token,
                    received_bytes,
                    total_bytes,
                    state,
                } => {
                    let mut auto_torrent_path: Option<String> = None;
                    if let Some(win) = windows.get_mut(&window_id) {
                        if win.is_incognito {
                            if let Some(item) = win.update_incognito_download_progress(
                                token,
                                received_bytes,
                                total_bytes,
                                state,
                            ) {
                                if state == DownloadState::Completed
                                    && download_manager::is_torrent_file_path(&item.save_path)
                                    && Path::new(&item.save_path).is_file()
                                {
                                    auto_torrent_path = Some(item.save_path.clone());
                                }
                                let view = win.to_incognito_download_view(item);
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item: view },
                                );
                            }
                        } else {
                            match app_state.update_download_progress(
                                token,
                                received_bytes,
                                total_bytes,
                                state,
                            ) {
                                Ok(Some(item)) => {
                                    if state == DownloadState::Completed
                                        && download_manager::is_torrent_file_path(&item.save_path)
                                        && Path::new(&item.save_path).is_file()
                                    {
                                        auto_torrent_path = Some(item.save_path.clone());
                                    }
                                    let view = app_state.to_download_view(item);
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::DownloadProgress { item: view },
                                    );
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    eprintln!("Warning: failed to update download progress: {err}");
                                }
                            }
                        }

                        if let Some(torrent_path) = auto_torrent_path {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::PrefillTorrentSource {
                                    source: torrent_path,
                                },
                            );
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::OpenPanel {
                                    panel: "downloads".to_string(),
                                },
                            );
                        }
                    }
                }
                UserEvent::MediaDetected {
                    window_id,
                    tab_id,
                    item,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        handle_detected_media_items(
                            window_id,
                            tab_id,
                            vec![item],
                            win,
                            &app_state,
                            &proxy,
                            true,
                        );
                    }
                }
                UserEvent::HlsVariantsResolved {
                    window_id,
                    tab_id,
                    url,
                    variants,
                } => {
                    if let Some(win) = windows.get_mut(&window_id)
                        && win.tab_manager.apply_hls_variants(tab_id, &url, variants)
                        && tab_id == win.tab_manager.active_tab_id()
                    {
                        let (active_id, items) = win.tab_manager.active_tab_media();
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::TabMediaData {
                                tab_id: active_id,
                                items,
                            },
                        );
                    }
                }
                UserEvent::MultiThreadDownloadProgress {
                    window_id,
                    download_id,
                    received_bytes,
                    total_bytes,
                    speed_bytes_per_sec,
                    active_threads,
                    state,
                    save_path,
                    error,
                } => {
                    let is_terminal = matches!(
                        state,
                        DownloadState::Completed
                            | DownloadState::Interrupted
                            | DownloadState::Cancelled
                    );
                    if let Some(win) = windows.get_mut(&window_id) {
                        if win.is_incognito {
                            if is_terminal {
                                win.incognito_mt_controls.remove(&download_id);
                            }
                            let prev_is_ytdlp = win
                                .incognito_download_telemetry
                                .get(&download_id)
                                .is_some_and(|t| t.is_ytdlp);
                            win.incognito_download_telemetry.insert(
                                download_id,
                                DownloadTelemetry {
                                    speed_bytes_per_sec: if is_terminal {
                                        0
                                    } else {
                                        speed_bytes_per_sec
                                    },
                                    active_threads: if is_terminal { 0 } else { active_threads },
                                    peers: None,
                                    seeds: None,
                                    is_torrent: false,
                                    is_ytdlp: prev_is_ytdlp,
                                },
                            );
                            if let Some(entry) = win
                                .incognito_downloads
                                .iter_mut()
                                .find(|d| d.id == download_id)
                                .map(|d| {
                                    if received_bytes > 0 || state == DownloadState::Completed {
                                        d.received_bytes = received_bytes;
                                    }
                                    if total_bytes > 0 || state == DownloadState::Completed {
                                        d.total_bytes = total_bytes;
                                    }
                                    if let Some(ref sp) = save_path {
                                        d.save_path = sp.clone();
                                        d.filename = download_manager::derive_filename(sp, &d.url);
                                    }
                                    d.state = state;
                                    d.clone()
                                })
                            {
                                let view = win.to_incognito_download_view(entry);
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item: view },
                                );
                            }
                        } else {
                            if is_terminal {
                                app_state.mt_controls.remove(&download_id);
                            }
                            let prev_is_ytdlp = app_state
                                .download_telemetry
                                .get(&download_id)
                                .is_some_and(|t| t.is_ytdlp);
                            app_state.download_telemetry.insert(
                                download_id,
                                DownloadTelemetry {
                                    speed_bytes_per_sec: if is_terminal {
                                        0
                                    } else {
                                        speed_bytes_per_sec
                                    },
                                    active_threads: if is_terminal { 0 } else { active_threads },
                                    peers: None,
                                    seeds: None,
                                    is_torrent: false,
                                    is_ytdlp: prev_is_ytdlp,
                                },
                            );
                            if let Ok(Some(existing)) = app_state.get_download(download_id) {
                                let eff_received = if received_bytes > 0
                                    || state == DownloadState::Completed
                                {
                                    received_bytes
                                } else {
                                    existing.received_bytes
                                };
                                let eff_total = if total_bytes > 0
                                    || state == DownloadState::Completed
                                {
                                    total_bytes
                                } else {
                                    existing.total_bytes
                                };
                                if let Some(ref sp) = save_path {
                                    let fname =
                                        download_manager::derive_filename(sp, &existing.url);
                                    let _ =
                                        app_state.storage.update_download_path(download_id, &fname, sp);
                                }
                                if let Ok(updated) = app_state.storage.update_download_progress(
                                    download_id,
                                    eff_received,
                                    eff_total,
                                    state,
                                ) {
                                    let view = app_state.to_download_view(updated);
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::DownloadProgress { item: view },
                                    );
                                }
                            }
                        }
                        if let Some(err_msg) = error {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Download failed: {err_msg}"),
                                },
                            );
                        }
                    }
                }
                UserEvent::FiltersUpdated {
                    success,
                    rule_count,
                    updated_at,
                    message,
                } => {
                    app_state.filters_updating = false;
                    if success {
                        if let Err(err) = app_state.set_filter_metadata(updated_at, rule_count) {
                            eprintln!("Warning: failed to persist filter metadata: {err}");
                        }
                    }
                    broadcast_event(
                        &windows,
                        &IpcEvent::FilterUpdateStatus {
                            updating: false,
                            rule_count: app_state.filters_rule_count,
                            last_updated: app_state.filters_last_updated.clone(),
                            message: Some(message),
                        },
                    );
                    broadcast_state_updates(&windows, &app_state);
                }
                UserEvent::ContextTranslateSelection { window_id, tab_id } => {
                    let request_id = app_state.issue_translate_selection_nonce(window_id, tab_id);
                    if let Some(win) = windows.get(&window_id)
                        && let Err(err) =
                            win.tab_manager.trigger_selection_translate(tab_id, &request_id)
                    {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Selection translate failed: {err}"),
                            },
                        );
                    }
                }
                UserEvent::ContextTranslatePage { window_id, tab_id } => {
                    let request_id = app_state.issue_translate_batch_nonce(window_id, tab_id);
                    if let Some(win) = windows.get(&window_id)
                        && let Err(err) =
                            win.tab_manager.trigger_page_translate(tab_id, &request_id)
                    {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Page translate failed: {err}"),
                            },
                        );
                    }
                }
                UserEvent::ContextRestoreTranslation { window_id, tab_id } => {
                    if let Some(win) = windows.get(&window_id) {
                        match win.tab_manager.restore_page_translation(tab_id) {
                            Ok(true) => emit_state_update(win, &app_state),
                            Ok(false) => {}
                            Err(err) => emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Restore original page failed: {err}"),
                                },
                            ),
                        }
                    }
                }
                UserEvent::SelectionTranslationReady {
                    window_id,
                    tab_id,
                    translated_text,
                    rect_x,
                    rect_y,
                    error,
                } => {
                    if let Some(win) = windows.get(&window_id) {
                        if let Some(err) = error {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Translation failed: {err}"),
                                },
                            );
                        } else if let Err(err) = win.tab_manager.show_selection_translation_popup(
                            tab_id,
                            &translated_text,
                            rect_x,
                            rect_y,
                        ) {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Failed to show translation popup: {err}"),
                                },
                            );
                        }
                    }
                }
                UserEvent::BatchTranslationReady {
                    window_id,
                    tab_id,
                    request_id,
                    translations,
                    error,
                } => {
                    if let Some(win) = windows.get(&window_id) {
                        if let Some(err) = error {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::ErrorToast {
                                    message: format!("Page translation failed: {err}"),
                                },
                            );
                        } else {
                            match win.tab_manager.apply_page_translation(
                                tab_id,
                                &request_id,
                                &translations,
                            ) {
                                Ok(true) => emit_state_update(win, &app_state),
                                Ok(false) => {}
                                Err(err) => emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::ErrorToast {
                                        message: format!(
                                            "Failed to apply page translation: {err}"
                                        ),
                                    },
                                ),
                            }
                        }
                    }
                }
                UserEvent::MagnetLinkRequested { window_id, uri } => {
                    if let Some(win) = windows.get(&window_id) {
                        match torrent_core::validate_magnet_uri(&uri) {
                            Ok(clean_uri) => {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::PrefillTorrentSource { source: clean_uri },
                                );
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::OpenPanel {
                                        panel: "downloads".to_string(),
                                    },
                                );
                            }
                            Err(err) => {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::ErrorToast {
                                        message: format!("Invalid magnet link: {err}"),
                                    },
                                );
                            }
                        }
                    }
                }
                UserEvent::VideoFullscreenChanged {
                    window_id,
                    tab_id,
                    is_fullscreen,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        if is_fullscreen {
                            if tab_id == win.tab_manager.active_tab_id() {
                                if !win.video_fullscreen_active {
                                    win.was_fullscreen_before_video =
                                        win.window.fullscreen().is_some();
                                    win.video_fullscreen_active = true;
                                }
                                win.tab_manager.set_html5_fullscreen(tab_id, true);
                                if win.window.fullscreen().is_none() {
                                    win.window
                                        .set_fullscreen(Some(Fullscreen::Borderless(None)));
                                }
                                let _ = win.chrome_webview.set_visible(false);
                                sync_window_layout(win);
                            }
                        } else {
                            win.tab_manager.set_html5_fullscreen(tab_id, false);
                            if tab_id == win.tab_manager.active_tab_id()
                                || !win.tab_manager.html5_fullscreen_active()
                            {
                                exit_video_fullscreen_ui(win);
                            }
                        }
                    }
                }
                UserEvent::AiStreamChunk {
                    window_id,
                    conversation_id,
                    delta,
                } => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamChunk {
                                conversation_id,
                                delta,
                            },
                        );
                    }
                }
                UserEvent::AiStreamDone {
                    window_id,
                    stream_id,
                    conversation_id,
                    full_text,
                    is_incognito,
                } => {
                    app_state.ai_manager.finish_stream(window_id, stream_id);
                    if let Some(win) = windows.get(&window_id) {
                        let effective_incognito = is_incognito || win.is_incognito;
                        if let Err(err) = app_state.ai_manager.record_assistant_reply(
                            &app_state.storage,
                            window_id,
                            effective_incognito,
                            conversation_id,
                            &full_text,
                        ) {
                            eprintln!("Warning: failed to persist AI reply: {err}");
                        }
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamDone {
                                conversation_id,
                                full_text,
                            },
                        );
                    }
                }
                UserEvent::AiStreamError {
                    window_id,
                    stream_id,
                    conversation_id,
                    error,
                } => {
                    app_state.ai_manager.finish_stream(window_id, stream_id);
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiStreamError {
                                conversation_id,
                                error,
                            },
                        );
                    }
                }
                UserEvent::AiModelsDiscovered {
                    window_id,
                    provider,
                    models,
                    error,
                } => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::AiModelsDiscovered {
                                provider,
                                models,
                                error,
                            },
                        );
                    }
                }
                UserEvent::YtDlpProbeReady {
                    window_id,
                    url,
                    result,
                    error,
                } => {
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::YtDlpProbeResult { url, result, error },
                        );
                    }
                }
                UserEvent::ProxyCheckCompleted {
                    window_id,
                    proxy_id,
                    ok,
                    ip,
                    country,
                    timezone,
                    latency_ms,
                    error,
                } => {
                    if let Ok(proxies) = app_state.storage.list_proxies_public() {
                        broadcast_event(&windows, &IpcEvent::ProxiesList { proxies });
                    }
                    if let Some(win) = windows.get(&window_id) {
                        emit_event(
                            &win.chrome_webview,
                            &IpcEvent::ProxyChecked {
                                proxy_id,
                                ok,
                                ip,
                                country,
                                timezone,
                                latency_ms,
                                error,
                            },
                        );
                    }
                }
                UserEvent::GoogleSignInCompleted { window_id, result } => match result {
                    Ok(status) => {
                        app_state.sync_last_error = None;
                        broadcast_event(&windows, &IpcEvent::SyncStatusUpdated { status });
                        if let Some(win) = windows.get(&window_id) {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::V5ActionToast {
                                    ok: true,
                                    message: "Signed in to Google Sync.".to_string(),
                                },
                            );
                        }
                    }
                    Err(err) => {
                        app_state.sync_last_error = Some(err.clone());
                        let status = sync_manager::current_sync_status(
                            &app_state.storage,
                            app_state.sync_in_progress,
                            app_state.sync_last_error.clone(),
                        );
                        broadcast_event(&windows, &IpcEvent::SyncStatusUpdated { status });
                        if let Some(win) = windows.get(&window_id) {
                            emit_event(
                                &win.chrome_webview,
                                &IpcEvent::V5ActionToast {
                                    ok: false,
                                    message: err,
                                },
                            );
                        }
                    }
                },
                UserEvent::GoogleSignOutCompleted { window_id, result } => {
                    app_state.sync_in_progress = false;
                    match result {
                        Ok(()) => {
                            app_state.sync_last_error = None;
                            let status =
                                sync_manager::current_sync_status(&app_state.storage, false, None);
                            broadcast_event(&windows, &IpcEvent::SyncStatusUpdated { status });
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::V5ActionToast {
                                        ok: true,
                                        message: "Signed out of Google Sync.".to_string(),
                                    },
                                );
                            }
                        }
                        Err(err) => {
                            app_state.sync_last_error = Some(err.clone());
                            let status = sync_manager::current_sync_status(
                                &app_state.storage,
                                false,
                                Some(err.clone()),
                            );
                            broadcast_event(&windows, &IpcEvent::SyncStatusUpdated { status });
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::V5ActionToast {
                                        ok: false,
                                        message: err,
                                    },
                                );
                            }
                        }
                    }
                }
                UserEvent::SyncNowCompleted { window_id, result } => {
                    app_state.sync_in_progress = false;
                    match result {
                        Ok(outcome) => {
                            app_state.sync_last_error = None;
                            let status =
                                sync_manager::current_sync_status(&app_state.storage, false, None);
                            broadcast_event(&windows, &IpcEvent::SyncStatusUpdated { status });
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::SyncCompleted {
                                        ok: true,
                                        outcome: Some(outcome),
                                        error: None,
                                    },
                                );
                            }
                        }
                        Err(err) => {
                            app_state.sync_last_error = Some(err.clone());
                            let status = sync_manager::current_sync_status(
                                &app_state.storage,
                                false,
                                Some(err.clone()),
                            );
                            broadcast_event(&windows, &IpcEvent::SyncStatusUpdated { status });
                            if let Some(win) = windows.get(&window_id) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::SyncCompleted {
                                        ok: false,
                                        outcome: None,
                                        error: Some(err),
                                    },
                                );
                            }
                        }
                    }
                }
                UserEvent::LocalApiStartProfile { profile_id, reply } => {
                    let res = (|| {
                        let requested_port = allocate_ephemeral_local_port()?;
                        let (_wid, actual_port) = launch_profile_window(
                            &profile_id,
                            Some(requested_port),
                            target,
                            &proxy,
                            &adblock_engine,
                            &mut windows,
                            &mut app_state,
                        )?;
                        let port = actual_port.unwrap_or(requested_port);
                        Ok(local_api::ProfileLaunchInfo {
                            profile_id: profile_id.clone(),
                            cdp_port: port,
                            ws_endpoint: format!("ws://127.0.0.1:{port}"),
                            http_endpoint: format!("http://127.0.0.1:{port}"),
                        })
                    })();
                    let _ = reply.send(res);
                }
                UserEvent::LocalApiStopProfile { profile_id, reply } => {
                    let res = stop_profile_window(&profile_id, &mut windows, &mut app_state);
                    let _ = reply.send(res);
                }
                UserEvent::LocalApiListRunning { reply } => {
                    let list = app_state
                        .profile_registry
                        .list_running()
                        .into_iter()
                        .map(|r| {
                            let port = r.cdp_port.unwrap_or(0);
                            local_api::ProfileLaunchInfo {
                                profile_id: r.profile_id,
                                cdp_port: port,
                                ws_endpoint: if port > 0 {
                                    format!("ws://127.0.0.1:{port}")
                                } else {
                                    String::new()
                                },
                                http_endpoint: if port > 0 {
                                    format!("http://127.0.0.1:{port}")
                                } else {
                                    String::new()
                                },
                            }
                        })
                        .collect();
                    let _ = reply.send(list);
                }
                UserEvent::TorrentProgressTick => {
                    // 1. Update persistent (non-incognito) torrents
                    let normal_ids: Vec<(i64, WindowId, u64)> = app_state
                        .torrent_map
                        .iter()
                        .map(|(&dl_id, &(win_id, tid))| (dl_id, win_id, tid))
                        .collect();
                    for (dl_id, win_id, tid) in normal_ids {
                        let Some(snap) = app_state.torrent_manager.snapshot(tid) else {
                            app_state.torrent_map.remove(&dl_id);
                            continue;
                        };
                        let new_state = map_torrent_status(snap.status);
                        let is_terminal = matches!(
                            snap.status,
                            TorrentStatus::Completed | TorrentStatus::Cancelled | TorrentStatus::Error
                        );
                        let new_tel = apply_torrent_snapshot_to_telemetry(&snap);
                        let save_path_str = snap.save_path.to_string_lossy().to_string();
                        let received_i64 = snap.downloaded_bytes.min(i64::MAX as u64) as i64;
                        let total_i64 = snap.total_bytes.min(i64::MAX as u64) as i64;

                        if let Ok(Some(existing)) = app_state.get_download(dl_id) {
                            let prev_tel = app_state.download_telemetry.get(&dl_id).cloned();
                            let changed = existing.received_bytes != received_i64
                                || existing.total_bytes != total_i64
                                || existing.state != new_state
                                || existing.filename != snap.name
                                || existing.save_path != save_path_str
                                || prev_tel.as_ref().map(|t| (t.speed_bytes_per_sec, t.peers, t.seeds))
                                    != Some((new_tel.speed_bytes_per_sec, new_tel.peers, new_tel.seeds));

                            app_state.download_telemetry.insert(dl_id, new_tel);
                            if existing.filename != snap.name || existing.save_path != save_path_str
                            {
                                let _ = app_state.storage.update_download_path(
                                    dl_id,
                                    &snap.name,
                                    &save_path_str,
                                );
                            }
                            if let Ok(updated) = app_state.storage.update_download_progress(
                                dl_id,
                                received_i64,
                                total_i64,
                                new_state,
                            ) && changed
                                && let Some(win) = windows.get(&win_id)
                            {
                                let view = app_state.to_download_view(updated);
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item: view },
                                );
                            }
                        }

                        if is_terminal {
                            app_state.torrent_map.remove(&dl_id);
                            if let Some(err_msg) = snap.error
                                && let Some(win) = windows.get(&win_id)
                            {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::ErrorToast {
                                        message: format!("Torrent error: {err_msg}"),
                                    },
                                );
                            }
                        }
                    }

                    // 2. Update incognito (in-memory only) torrents
                    for win in windows.values_mut() {
                        if !win.is_incognito || win.incognito_torrent_ids.is_empty() {
                            continue;
                        }
                        let inc_ids: Vec<(i64, u64)> = win
                            .incognito_torrent_ids
                            .iter()
                            .map(|(&dl_id, &tid)| (dl_id, tid))
                            .collect();
                        for (dl_id, tid) in inc_ids {
                            let Some(snap) = app_state.torrent_manager.snapshot(tid) else {
                                win.incognito_torrent_ids.remove(&dl_id);
                                continue;
                            };
                            let new_state = map_torrent_status(snap.status);
                            let is_terminal = matches!(
                                snap.status,
                                TorrentStatus::Completed
                                    | TorrentStatus::Cancelled
                                    | TorrentStatus::Error
                            );
                            let new_tel = apply_torrent_snapshot_to_telemetry(&snap);
                            let save_path_str = snap.save_path.to_string_lossy().to_string();
                            let received_i64 = snap.downloaded_bytes.min(i64::MAX as u64) as i64;
                            let total_i64 = snap.total_bytes.min(i64::MAX as u64) as i64;

                            let prev_tel = win.incognito_download_telemetry.get(&dl_id).cloned();
                            win.incognito_download_telemetry.insert(dl_id, new_tel.clone());

                            let mut changed = prev_tel
                                .as_ref()
                                .map(|t| (t.speed_bytes_per_sec, t.peers, t.seeds))
                                != Some((
                                    new_tel.speed_bytes_per_sec,
                                    new_tel.peers,
                                    new_tel.seeds,
                                ));

                            if let Some(entry) = win
                                .incognito_downloads
                                .iter_mut()
                                .find(|d| d.id == dl_id)
                                .map(|d| {
                                    if d.received_bytes != received_i64
                                        || d.total_bytes != total_i64
                                        || d.state != new_state
                                        || d.filename != snap.name
                                        || d.save_path != save_path_str
                                    {
                                        changed = true;
                                    }
                                    d.received_bytes = received_i64;
                                    d.total_bytes = total_i64;
                                    d.state = new_state;
                                    d.filename = snap.name.clone();
                                    d.save_path = save_path_str.clone();
                                    d.clone()
                                })
                                && changed
                            {
                                let view = win.to_incognito_download_view(entry);
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item: view },
                                );
                            }

                            if is_terminal {
                                win.incognito_torrent_ids.remove(&dl_id);
                                if let Some(err_msg) = snap.error {
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::ErrorToast {
                                            message: format!("Torrent error: {err_msg}"),
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
            },
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_db_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "browserrust_app_{name}_{}_{nanos}.db",
            std::process::id()
        ))
    }

    #[test]
    fn startup_loads_persisted_settings_and_applies_to_adblock_engine() {
        let db_path = temp_db_path("startup_settings");
        {
            let storage = Storage::open(&db_path).expect("open db");
            storage.set_adblock_enabled(false).expect("disable adblock");
            storage
                .set_default_search_engine(SearchEngineId::Brave)
                .expect("set search engine");
            storage
                .set_translate_target_lang("ja")
                .expect("set translate target lang");
        }

        let engine = AdblockEngine::new();
        assert!(engine.is_enabled());

        let reopened = Storage::open(&db_path).expect("reopen db");
        let state = AppState::new(reopened, &engine);

        assert!(!state.adblock_global_enabled);
        assert!(!state.adblock_enabled);
        assert!(!engine.is_enabled());
        assert_eq!(state.search_engine, SearchEngineId::Brave);
        assert_eq!(state.translate_target_lang, "ja");

        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn v3_settings_persist_across_storage_reopen_and_app_state_init() {
        let db_path = temp_db_path("v3_app_state");
        {
            let storage = Storage::open(&db_path).expect("open db");
            let engine = AdblockEngine::new();
            let mut state = AppState::new(storage, &engine);

            // Defaults on fresh DB
            assert_eq!(state.download_threads, 8);
            assert_eq!(state.min_image_bytes, 4096);
            assert!(!state.unlock_copy_default);
            assert!(state.floating_video_button);
            assert_eq!(state.translate_target_lang, "vi");

            // Update all 5 v3 settings, including out-of-range clamping
            state.set_download_threads(99).expect("clamp high threads");
            assert_eq!(state.download_threads, 16);
            state.set_download_threads(0).expect("clamp low threads");
            assert_eq!(state.download_threads, 1);
            state.set_download_threads(12).expect("set threads 12");

            state
                .set_min_image_bytes(99_999_999)
                .expect("clamp high image bytes");
            assert_eq!(state.min_image_bytes, 10_485_760);
            state
                .set_min_image_bytes(32_768)
                .expect("set image bytes 32KB");

            state
                .set_unlock_copy_default(true)
                .expect("enable unlock_copy_default");
            state
                .set_floating_video_button(false)
                .expect("disable floating_video_button");
            state
                .set_translate_target_lang("zh-CN")
                .expect("set translate lang");
        }

        let reopened = Storage::open(&db_path).expect("reopen db");
        let engine = AdblockEngine::new();
        let reloaded = AppState::new(reopened, &engine);
        assert_eq!(reloaded.download_threads, 12);
        assert_eq!(reloaded.min_image_bytes, 32_768);
        assert!(reloaded.unlock_copy_default);
        assert!(!reloaded.floating_video_button);
        assert_eq!(reloaded.translate_target_lang, "zh-CN");

        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn v3_security_validation_blocks_unsafe_torrent_paths_and_media_schemes() {
        // Non-.torrent local files must be rejected even if they exist on disk.
        let non_torrent_path = temp_db_path("not_a_torrent");
        std::fs::write(&non_torrent_path, b"dummy").expect("write dummy file");
        let path_str = non_torrent_path.to_string_lossy().to_string();
        assert!(validate_local_torrent_file(&path_str).is_err());
        let _ = std::fs::remove_file(&non_torrent_path);

        // Missing .torrent file must be rejected.
        assert!(validate_local_torrent_file("C:\\nonexistent\\missing.torrent").is_err());

        // Floating video button script strictly passes boolean literal.
        assert_eq!(
            tab_manager::build_floating_video_button_script(false),
            "if (typeof window.__browserRustSetFloatingVideoBtn === 'function') { window.__browserRustSetFloatingVideoBtn(false); }"
        );

        // Dangerous schemes rejected before download or media tracking.
        for bad_url in [
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "data:text/plain,hello",
            "--output=/tmp/pwn",
        ] {
            assert!(validate_http_url(bad_url).is_err());
        }
    }

    #[test]
    fn bookmark_toggle_and_delete_persist_in_sqlite() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        let engine = AdblockEngine::new();
        let state = AppState::new(storage, &engine);

        assert!(!state.is_bookmarked("https://example.com/"));

        let added = state
            .toggle_bookmark("https://example.com/", "Example")
            .expect("add bookmark");
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].url, "https://example.com/");
        assert_eq!(added[0].title, "Example");
        assert!(state.is_bookmarked("https://example.com/"));

        // Toggling same URL removes it
        let removed = state
            .toggle_bookmark("https://example.com/", "Example")
            .expect("remove bookmark");
        assert!(removed.is_empty());
        assert!(!state.is_bookmarked("https://example.com/"));

        // Add and delete by id
        let readded = state
            .toggle_bookmark("https://www.rust-lang.org/", "")
            .expect("readd bookmark");
        assert_eq!(readded.len(), 1);
        assert_eq!(readded[0].title, "https://www.rust-lang.org/");

        let after_delete = state.delete_bookmark(readded[0].id).expect("delete by id");
        assert!(after_delete.is_empty());
        assert!(!state.is_bookmarked("https://www.rust-lang.org/"));
    }

    #[test]
    fn history_records_http_and_https_only_and_supports_search_and_clear() {
        let storage = Storage::open_in_memory().expect("in-memory db");
        let engine = AdblockEngine::new();
        let mut state = AppState::new(storage, &engine);

        state
            .record_visit("about:blank", "Blank")
            .expect("skip about:blank");
        state
            .record_visit("https://example.com/", "Example Domain")
            .expect("record https");
        state
            .record_visit("http://localhost:8080/docs", "Local Docs")
            .expect("record http");

        let all = state.query_history(None, Some(50)).expect("list history");
        assert_eq!(all.len(), 2);

        let filtered = state
            .query_history(Some("local"), Some(50))
            .expect("search history");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].url, "http://localhost:8080/docs");

        let cleared = state.clear_history().expect("clear history");
        assert!(cleared.is_empty());
        assert!(
            state
                .query_history(None, Some(50))
                .expect("empty after clear")
                .is_empty()
        );
    }

    #[test]
    fn adblock_global_vs_session_toggle_and_search_engine_persistence_across_reopen() {
        let db_path = temp_db_path("settings_reopen");
        {
            let storage = Storage::open(&db_path).expect("open db");
            let engine = AdblockEngine::new();
            let mut state = AppState::new(storage, &engine);

            // Session toggle only changes runtime state, not persisted global setting.
            state
                .toggle_adblock(AdblockToggleScope::Session, &engine)
                .expect("session toggle");
            assert!(!state.adblock_enabled);
            assert!(state.adblock_global_enabled);
            assert!(!engine.is_enabled());

            // Global toggle persists to SQLite and updates both flags + engine.
            state
                .toggle_adblock(AdblockToggleScope::Global, &engine)
                .expect("global toggle off");
            assert!(!state.adblock_global_enabled);
            assert!(!state.adblock_enabled);
            assert!(!engine.is_enabled());

            state
                .set_search_engine(SearchEngineId::Google)
                .expect("set search engine");
            assert_eq!(state.search_engine, SearchEngineId::Google);
        }

        // Reopen DB in a fresh AppState + AdblockEngine instance.
        let reopened = Storage::open(&db_path).expect("reopen db");
        let new_engine = AdblockEngine::new();
        let reloaded = AppState::new(reopened, &new_engine);
        assert!(!reloaded.adblock_global_enabled);
        assert!(!reloaded.adblock_enabled);
        assert!(!new_engine.is_enabled());
        assert_eq!(reloaded.search_engine, SearchEngineId::Google);

        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn incognito_window_suppresses_history_recording_and_filter_metadata_persists() {
        let db_path = temp_db_path("incognito_and_filters");
        {
            let storage = Storage::open(&db_path).expect("open db");
            let engine = AdblockEngine::new();
            let mut state = AppState::new(storage, &engine);

            state
                .record_visit_for_window(true, "https://secret.example/", "Secret")
                .expect("skip incognito visit");
            assert!(
                state
                    .query_history(None, Some(50))
                    .expect("query history")
                    .is_empty()
            );

            state
                .record_visit_for_window(false, "https://public.example/", "Public")
                .expect("record normal visit");
            assert_eq!(
                state
                    .query_history(None, Some(50))
                    .expect("query history")
                    .len(),
                1
            );

            state
                .set_filter_metadata(Some("2026-11-29 12:00:00 UTC".to_string()), 81_234)
                .expect("persist filter metadata");
        }

        let reopened = Storage::open(&db_path).expect("reopen db");
        let engine = AdblockEngine::new();
        let reloaded = AppState::new(reopened, &engine);
        assert_eq!(
            reloaded.filters_last_updated.as_deref(),
            Some("2026-11-29 12:00:00 UTC")
        );
        // Live engine rule count is used when > 0, and DB still holds the persisted value.
        assert_eq!(reloaded.filters_rule_count, engine.rule_count());
        assert_eq!(
            reloaded.storage.get_settings().unwrap().filters_rule_count,
            81_234
        );

        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn incognito_extension_storage_does_not_persist_and_unscoped_extension_is_rejected() {
        let db_path = temp_db_path("ext_storage_security");
        let ext_dir = std::env::temp_dir().join(format!(
            "browserrust_app_ext_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&ext_dir).expect("create ext dir");
        std::fs::write(
            ext_dir.join("manifest.json"),
            r#"{
                "manifest_version": 3,
                "name": "Scoped Ext",
                "version": "1.0.0",
                "content_scripts": [
                    {
                        "matches": ["https://allowed.example/*"],
                        "js": ["content.js"]
                    }
                ]
            }"#,
        )
        .expect("write manifest");
        std::fs::write(ext_dir.join("content.js"), "console.log('ok');").expect("write js");

        {
            let storage = Storage::open(&db_path).expect("open db");
            let engine = AdblockEngine::new();
            let mut state = AppState::new(storage, &engine);
            let installed = state
                .extension_manager
                .install_from_path(&ext_dir)
                .expect("install mv3 ext");
            let ext_id = installed.id.clone();

            let mut incognito_map: HashMap<(String, String), serde_json::Value> = HashMap::new();

            // 1. Unscoped/non-matching URL must be rejected for both Set and Get.
            let denied_set = handle_extension_storage_set(
                false,
                &mut incognito_map,
                &state.storage,
                &state.extension_manager,
                Some("https://evil.example/page"),
                &ext_id,
                &serde_json::json!({ "token": "secret" }),
            );
            assert_eq!(denied_set, serde_json::Value::Bool(false));

            let denied_get = handle_extension_storage_get(
                false,
                &incognito_map,
                &state.storage,
                &state.extension_manager,
                Some("https://evil.example/page"),
                &ext_id,
                None,
            );
            assert_eq!(denied_get, serde_json::json!({}));

            // Unknown extension ID on matching URL must also be rejected.
            let unknown_ext_set = handle_extension_storage_set(
                false,
                &mut incognito_map,
                &state.storage,
                &state.extension_manager,
                Some("https://allowed.example/page"),
                "mv3_nonexistent",
                &serde_json::json!({ "token": "secret" }),
            );
            assert_eq!(unknown_ext_set, serde_json::Value::Bool(false));

            // 2. Incognito ExtensionStorageSet writes to ephemeral map and NOT to SQLite.
            let incog_set = handle_extension_storage_set(
                true,
                &mut incognito_map,
                &state.storage,
                &state.extension_manager,
                Some("https://allowed.example/page"),
                &ext_id,
                &serde_json::json!({ "theme": "dark" }),
            );
            assert_eq!(incog_set, serde_json::Value::Bool(true));

            let incog_get = handle_extension_storage_get(
                true,
                &incognito_map,
                &state.storage,
                &state.extension_manager,
                Some("https://allowed.example/page"),
                &ext_id,
                Some(&["theme".to_string()]),
            );
            assert_eq!(incog_get, serde_json::json!({ "theme": "dark" }));

            // Persistent SQLite storage must remain empty.
            let persisted = state
                .storage
                .get_extension_storage(&ext_id, None)
                .expect("query sqlite ext storage");
            assert!(persisted.is_empty());
        }

        let _ = std::fs::remove_file(db_path);
        let _ = std::fs::remove_dir_all(ext_dir);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn app_state_byok_config_dpapi_url_guards_key_preservation_and_discovery_prep() {
        let db_path = temp_db_path("byok_security");
        let secret_key = "sk-ant-api03-supersecret9876";

        {
            let storage = Storage::open(&db_path).expect("open db");
            let engine = AdblockEngine::new();
            let mut state = AppState::new(storage, &engine);

            // Reject unsafe base URLs before touching SQLite.
            for bad_url in [
                "",
                "file:///C:/Windows/System32/drivers/etc/hosts",
                "javascript:alert(1)",
                "http://api.openai.com/v1",
                "http://192.168.1.50:8080/v1",
                "https://user:pass@api.openai.com/v1",
                "https://api.openai.com/v1?leak=1",
                "https://api.openai.com/v1#frag",
            ] {
                assert!(
                    state
                        .save_ai_provider_config(
                            "openai",
                            bad_url,
                            Some(secret_key),
                            "gpt-4o",
                            true,
                        )
                        .is_err(),
                    "must reject unsafe base_url: {bad_url}"
                );
                assert!(
                    state
                        .prepare_ai_model_discovery("openai", bad_url, Some(secret_key))
                        .is_err(),
                    "discovery prep must reject unsafe base_url: {bad_url}"
                );
            }

            // Allow https:// and loopback http://localhost:11434/v1.
            let (active_after_loopback, providers_loopback) = state
                .save_ai_provider_config(
                    "agnes",
                    "http://localhost:11434/v1/",
                    None,
                    "llama3.2",
                    true,
                )
                .expect("loopback http localhost should be allowed");
            assert_eq!(active_after_loopback, "agnes");
            assert_eq!(state.active_ai_provider, "agnes");
            assert_eq!(state.active_ai_model, "llama3.2");
            let agnes_cfg = providers_loopback
                .iter()
                .find(|p| p.provider == "agnes")
                .expect("agnes entry");
            assert_eq!(agnes_cfg.base_url, "http://localhost:11434/v1");
            assert!(!agnes_cfg.has_key);

            // Save Claude key via DPAPI and verify masked-only UI DTO + StateUpdate never leak plaintext.
            let (active_provider, providers) = state
                .save_ai_provider_config(
                    "claude",
                    "https://api.anthropic.com/v1/",
                    Some(secret_key),
                    "claude-sonnet-4-20250514",
                    true,
                )
                .expect("save claude config");
            assert_eq!(active_provider, "claude");
            assert_eq!(state.active_ai_provider, "claude");
            assert_eq!(state.active_ai_model, "claude-sonnet-4-20250514");

            let claude_cfg = providers
                .iter()
                .find(|p| p.provider == "claude")
                .expect("claude entry");
            assert!(claude_cfg.has_key);
            assert_eq!(claude_cfg.masked_key, "sk-ant-\u{2022}\u{2022}\u{2022}\u{2022}9876");

            let event_json = serde_json::to_string(&IpcEvent::AiProvidersState {
                active_provider: active_provider.clone(),
                providers: providers.clone(),
            })
            .expect("serialize AiProvidersState");
            assert!(
                !event_json.contains(secret_key),
                "AiProvidersState JSON must NEVER contain raw API key"
            );
            assert!(event_json.contains("sk-ant-\u{2022}\u{2022}\u{2022}\u{2022}9876"));

            // Saving updated model/path on the SAME origin with None/whitespace preserves existing DPAPI key.
            let (_, same_origin_providers) = state
                .save_ai_provider_config(
                    "claude",
                    "https://api.anthropic.com/v1/messages",
                    Some("   "),
                    "claude-opus-4-20250514",
                    false,
                )
                .expect("update claude on same origin without re-entering key");
            let updated_claude = same_origin_providers
                .iter()
                .find(|p| p.provider == "claude")
                .expect("claude entry");
            assert!(updated_claude.has_key);
            assert_eq!(updated_claude.masked_key, "sk-ant-••••9876");
            assert_eq!(
                updated_claude.base_url,
                "https://api.anthropic.com/v1/messages"
            );
            assert_eq!(updated_claude.selected_model, "claude-opus-4-20250514");
            assert_eq!(state.active_ai_model, "claude-opus-4-20250514");

            // Discovery prep falls back to DPAPI-decrypted key when origin matches.
            let (kind, disc_url, disc_key) = state
                .prepare_ai_model_discovery("claude", "https://api.anthropic.com/v1/", None)
                .expect("discovery prep with stored DPAPI key");
            assert_eq!(kind, AiProviderKind::Claude);
            assert_eq!(disc_url, "https://api.anthropic.com/v1");
            assert_eq!(disc_key, secret_key);

            // Discovery prep MUST NOT leak stored DPAPI key to a different origin when api_key is None.
            let (_, cross_url, cross_key) = state
                .prepare_ai_model_discovery("claude", "https://attacker.example/v1", None)
                .expect("cross-origin discovery prep succeeds with empty key");
            assert_eq!(cross_url, "https://attacker.example/v1");
            assert_eq!(cross_key, "");

            // Saving a different base_url origin with None clears the old origin's DPAPI key.
            let (_, cross_saved_providers) = state
                .save_ai_provider_config(
                    "claude",
                    "https://custom-claude.example/v1",
                    Some("   "),
                    "claude-opus-4-20250514",
                    false,
                )
                .expect("cross-origin update clears previous origin key");
            let cleared_cross = cross_saved_providers
                .iter()
                .find(|p| p.provider == "claude")
                .expect("claude entry");
            assert!(!cleared_cross.has_key);

            // Re-save key on new origin so subsequent candidate & clear tests proceed cleanly.
            state
                .save_ai_provider_config(
                    "claude",
                    "https://custom-claude.example/v1",
                    Some(secret_key),
                    "claude-opus-4-20250514",
                    false,
                )
                .expect("save key on custom origin");

            // Candidate key in UI overrides stored key for discovery without persisting.
            let (_, _, cand_key) = state
                .prepare_ai_model_discovery(
                    "claude",
                    "https://custom-claude.example/v1",
                    Some("  sk-ant-candidate-0000  "),
                )
                .expect("discovery prep with candidate key");
            assert_eq!(cand_key, "sk-ant-candidate-0000");

            // Clear key wipes DPAPI key while preserving URL and model.
            let (_, after_clear) = state
                .clear_ai_provider_key("claude")
                .expect("clear claude key");
            let cleared_claude = after_clear
                .iter()
                .find(|p| p.provider == "claude")
                .expect("claude entry");
            assert!(!cleared_claude.has_key);
            assert_eq!(cleared_claude.masked_key, "");
            assert_eq!(cleared_claude.base_url, "https://custom-claude.example/v1");
            assert_eq!(cleared_claude.selected_model, "claude-opus-4-20250514");

            // Re-save key before reopen check, and switch active provider.
            state
                .save_ai_provider_config(
                    "claude",
                    "https://api.anthropic.com/v1",
                    Some(secret_key),
                    "claude-sonnet-4-20250514",
                    false,
                )
                .expect("resave claude key");
            state
                .set_active_ai_provider("agnes")
                .expect("switch active provider to agnes");
            assert_eq!(state.active_ai_provider, "agnes");
            assert_eq!(state.active_ai_model, "llama3.2");
            state
                .set_active_ai_provider("claude")
                .expect("switch active provider back to claude");
            assert_eq!(state.active_ai_provider, "claude");
            assert_eq!(state.active_ai_model, "claude-sonnet-4-20250514");
        }

        // Reopen DB and verify AppState stays synced with SQLite + DPAPI.
        let reopened = Storage::open(&db_path).expect("reopen db");
        let engine = AdblockEngine::new();
        let mut reloaded = AppState::new(reopened, &engine);
        assert_eq!(reloaded.active_ai_provider, "claude");
        assert_eq!(reloaded.active_ai_model, "claude-sonnet-4-20250514");
        let (active_prov, providers) = reloaded
            .get_ai_providers_state()
            .expect("get_ai_providers_state");
        assert_eq!(active_prov, "claude");
        let claude = providers
            .iter()
            .find(|p| p.provider == "claude")
            .expect("claude");
        assert!(claude.has_key);
        assert_eq!(claude.masked_key, "sk-ant-••••9876");

        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn session_restore_app_state_and_toggle_persistence() {
        let mut db_path = std::env::temp_dir();
        db_path.push(format!(
            "browser_rust_session_restore_test_{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&db_path);

        {
            let storage = Storage::open(&db_path).expect("open db");
            let engine = AdblockEngine::new();
            let mut state = AppState::new(storage, &engine);
            assert!(state.restore_session_on_startup);

            let tabs = vec![
                storage::SessionTab {
                    url: "https://example.com/one".to_string(),
                    title: "One".to_string(),
                    pinned: true,
                    is_active: false,
                },
                storage::SessionTab {
                    url: "https://rust-lang.org".to_string(),
                    title: "Rust".to_string(),
                    pinned: false,
                    is_active: true,
                },
            ];
            state.save_session_tabs(&tabs).unwrap();
            assert_eq!(state.load_session_tabs().unwrap().len(), 2);

            state.set_restore_session_on_startup(false).unwrap();
            assert!(!state.restore_session_on_startup);
            state.clear_session_tabs().unwrap();
            assert!(state.load_session_tabs().unwrap().is_empty());

            state.set_restore_session_on_startup(true).unwrap();
            state.save_session_tabs(&tabs).unwrap();
        }

        let reopened = Storage::open(&db_path).expect("reopen db");
        let engine = AdblockEngine::new();
        let state = AppState::new(reopened, &engine);
        assert!(state.restore_session_on_startup);
        let restored = state.load_session_tabs().unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0].url, "https://example.com/one");
        assert!(restored[0].pinned);
        assert_eq!(restored[1].url, "https://rust-lang.org");
        assert!(restored[1].is_active);

        let _ = std::fs::remove_file(db_path);
    }
}
