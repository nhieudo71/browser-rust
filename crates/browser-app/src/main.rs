#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock_interceptor;
mod download_manager;
mod filter_updater;
mod ipc;
mod tab_manager;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use adblock_core::AdblockEngine;
use extensions::ExtensionManager;

use storage::{
    Bookmark, DownloadEntry, DownloadState, ExtensionKind, ExtensionRecord, HistoryEntry,
    SearchEngineId, Storage, StorageError,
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
    AdblockToggleScope, BrowserStatePayload, ContentIpcMessage, IpcCommand, IpcEvent,
    ShortcutActionId, ZoomDirection, resolve_omnibox_input,
};
use tab_manager::{DEFAULT_NEW_TAB_URL, TabManager, UserEvent};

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

struct AppState {
    storage: Storage,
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
    extension_manager: ExtensionManager,
}

impl AppState {
    fn new(storage: Storage, adblock_engine: &AdblockEngine) -> Self {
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
            extension_manager,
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

    fn is_bookmarked(&self, url: &str) -> bool {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.storage.is_bookmarked(trimmed).unwrap_or(false)
    }

    fn toggle_bookmark(&self, url: &str, title: &str) -> Result<Vec<Bookmark>, StorageError> {
        let trimmed = url.trim();
        if !trimmed.is_empty() && trimmed != "about:blank" {
            if self.storage.is_bookmarked(trimmed)? {
                self.storage.remove_bookmark_by_url(trimmed)?;
            } else {
                let entry_title = if title.trim().is_empty() {
                    trimmed
                } else {
                    title.trim()
                };
                self.storage.add_bookmark(trimmed, entry_title)?;
            }
        }
        self.storage.list_bookmarks()
    }

    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        self.storage.list_bookmarks()
    }

    fn delete_bookmark(&self, id: i64) -> Result<Vec<Bookmark>, StorageError> {
        self.storage.remove_bookmark_by_id(id)?;
        self.storage.list_bookmarks()
    }

    fn record_visit(&self, url: &str, title: &str) -> Result<(), StorageError> {
        if !is_http_url(url) {
            return Ok(());
        }
        let entry_title = if title.trim().is_empty() {
            url
        } else {
            title.trim()
        };
        self.storage.record_visit(url, entry_title)
    }

    fn record_visit_for_window(
        &self,
        is_incognito: bool,
        url: &str,
        title: &str,
    ) -> Result<(), StorageError> {
        if is_incognito {
            return Ok(());
        }
        self.record_visit(url, title)
    }

    fn query_history(
        &mut self,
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
        match normalized_query.as_deref() {
            Some(q) => self.storage.search_history(q, max_items),
            None => self.storage.list_recent_history(max_items),
        }
    }

    fn current_history_snapshot(&self) -> Result<Vec<HistoryEntry>, StorageError> {
        match self.last_history_query.as_deref() {
            Some(q) => self.storage.search_history(q, self.last_history_limit),
            None => self.storage.list_recent_history(self.last_history_limit),
        }
    }

    fn clear_history(&self) -> Result<Vec<HistoryEntry>, StorageError> {
        self.storage.clear_history()?;
        Ok(Vec::new())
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

    fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadEntry>, StorageError> {
        self.storage.list_downloads(limit)
    }

    fn get_download(&self, id: i64) -> Result<Option<DownloadEntry>, StorageError> {
        self.storage.get_download(id)
    }

    fn clear_downloads(&self) -> Result<Vec<DownloadEntry>, StorageError> {
        self.storage.clear_downloads()?;
        self.storage.list_downloads(100)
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
}

fn open_download_file_with_shell(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;

        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = path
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
        let _ = path;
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
        .any(|p| p.extension_id == extension_id)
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

struct BrowserWindowState {
    window: Window,
    chrome_webview: WebView,
    tab_manager: TabManager,
    is_incognito: bool,
    window_blocked_count: u64,
    find_query: String,
    find_active_match: usize,
    find_total_matches: usize,
    incognito_downloads: Vec<DownloadEntry>,
    incognito_download_tokens: HashMap<u64, i64>,
    incognito_id_to_token: HashMap<i64, u64>,
    next_incognito_download_id: i64,
    incognito_extension_storage: HashMap<(String, String), serde_json::Value>,
}

impl BrowserWindowState {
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
            .find(|d| d.id == id && d.state == DownloadState::InProgress)
            .map(|d| {
                d.state = DownloadState::Cancelled;
                d.clone()
            })
    }

    fn clear_incognito_downloads(&mut self) -> Vec<DownloadEntry> {
        self.incognito_downloads
            .retain(|d| d.state == DownloadState::InProgress);
        self.incognito_downloads.clone()
    }
}

fn spawn_browser_window(
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
    adblock_engine: &Arc<AdblockEngine>,
    windows: &mut HashMap<WindowId, BrowserWindowState>,
    is_incognito: bool,
) -> Result<WindowId, Box<dyn std::error::Error>> {
    let title = if is_incognito {
        "BrowserRust (Private)"
    } else {
        "BrowserRust"
    };
    let window_icon = tao::window::Icon::from_rgba(
        include_bytes!("../../../assets/icon_64x64.rgba").to_vec(),
        64,
        64,
    )
    .ok();
    let window = WindowBuilder::new()
        .with_title(title)
        .with_window_icon(window_icon)
        .with_inner_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
        .with_min_inner_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT))
        .build(target)?;

    let window_id = window.id();
    let initial_size = window
        .inner_size()
        .to_logical::<f64>(window.scale_factor());

    let tab_manager = TabManager::new(
        &window,
        initial_size,
        proxy.clone(),
        Arc::clone(adblock_engine),
        is_incognito,
        Some(DEFAULT_NEW_TAB_URL),
    )?;

    let ipc_proxy = proxy.clone();
    let chrome_webview = WebViewBuilder::new()
        .with_custom_protocol("app".to_string(), |_id, request| {
            chrome_protocol_response(request.uri().path())
        })
        .with_url("http://app.localhost/index.html")
        .with_bounds(tab_manager.chrome_rect())
        .with_ipc_handler(move |request| {
            if let Ok(cmd) = serde_json::from_str::<IpcCommand>(request.body()) {
                let _ = ipc_proxy.send_event(UserEvent::IpcCommand { window_id, cmd });
            }
        })
        .build_as_child(&window)?;

    windows.insert(
        window_id,
        BrowserWindowState {
            window,
            chrome_webview,
            tab_manager,
            is_incognito,
            window_blocked_count: 0,
            find_query: String::new(),
            find_active_match: 0,
            find_total_matches: 0,
            incognito_downloads: Vec::new(),
            incognito_download_tokens: HashMap::new(),
            incognito_id_to_token: HashMap::new(),
            next_incognito_download_id: -1,
            incognito_extension_storage: HashMap::new(),
        },
    );

    Ok(window_id)
}

fn emit_event(chrome_webview: &WebView, event: &IpcEvent) {
    if let Ok(json) = serde_json::to_string(event) {
        let script = format!("window.__browserRust.onMessage({json});");
        let _ = chrome_webview.evaluate_script(&script);
    }
}

fn emit_state_update(win: &BrowserWindowState, app_state: &AppState) {
    let active = win.tab_manager.active_tab();
    let current_url = active.map(|t| t.url.clone()).unwrap_or_default();
    let payload = BrowserStatePayload {
        tabs: win.tab_manager.tab_summaries(),
        active_tab_id: win.tab_manager.active_tab_id(),
        is_bookmarked: app_state.is_bookmarked(&current_url),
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
    };
    emit_event(&win.chrome_webview, &IpcEvent::StateUpdate(payload));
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
        match app_state.toggle_bookmark(&url, &title) {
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
        if let Err(err) = spawn_browser_window(target, proxy, adblock_engine, windows, true) {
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

    match action {
        ShortcutActionId::NewTab => {
            if let Err(err) = win.tab_manager.create_tab(&win.window, None) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to open tab: {err}"),
                    },
                );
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
            }
            emit_state_update(win, app_state);
        }
        ShortcutActionId::ReopenClosedTab => {
            match win.tab_manager.reopen_closed_tab(&win.window) {
                Ok(Some(_)) => emit_state_update(win, app_state),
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
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::PrevTab => {
            if win.tab_manager.switch_tab_relative(-1) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab1 => {
            if win.tab_manager.select_tab_by_index(0) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab2 => {
            if win.tab_manager.select_tab_by_index(1) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab3 => {
            if win.tab_manager.select_tab_by_index(2) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab4 => {
            if win.tab_manager.select_tab_by_index(3) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab5 => {
            if win.tab_manager.select_tab_by_index(4) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab6 => {
            if win.tab_manager.select_tab_by_index(5) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab7 => {
            if win.tab_manager.select_tab_by_index(6) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectTab8 => {
            if win.tab_manager.select_tab_by_index(7) {
                emit_state_update(win, app_state);
            }
        }
        ShortcutActionId::SelectLastTab => {
            if win.tab_manager.select_last_tab() {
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
            if win.window.fullscreen().is_some() {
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
        ShortcutActionId::NewIncognitoWindow => {}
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
            if let Err(err) = spawn_browser_window(target, proxy, adblock_engine, windows, true) {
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
        _ => {}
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
            if let Err(err) = win.tab_manager.create_tab(&win.window, resolved.as_deref()) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to open tab: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::SwitchTab { tab_id } => {
            win.tab_manager.switch_tab(tab_id);
            emit_state_update(win, app_state);
        }
        IpcCommand::CloseTab { tab_id } => {
            if let Err(err) = win.tab_manager.close_tab(&win.window, tab_id) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to close tab: {err}"),
                    },
                );
            }
            emit_state_update(win, app_state);
        }
        IpcCommand::Navigate { input } => {
            let target_url = resolve_omnibox_input(&input, app_state.search_engine.as_str());
            if target_url.is_empty() {
                return;
            }
            if let Err(err) = win.tab_manager.navigate_active(&target_url) {
                emit_event(
                    &win.chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Navigation error: {err}"),
                    },
                );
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
        IpcCommand::GetBookmarks => match app_state.list_bookmarks() {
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
            match app_state.delete_bookmark(id) {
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
            match app_state.query_history(query.as_deref(), limit) {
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
        IpcCommand::ClearHistory => match app_state.clear_history() {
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
            win.tab_manager.toggle_pin_tab(tab_id);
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
                        items: win.incognito_downloads.clone(),
                    },
                );
            } else {
                match app_state.list_downloads(100) {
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
        IpcCommand::CancelDownload { id } => {
            if win.is_incognito {
                if let Some(token) = win.take_incognito_download_token(id)
                    && let Err(err) = download_manager::cancel_download(token)
                {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to cancel download: {err}"),
                        },
                    );
                }
                if let Some(updated) = win.cancel_incognito_download(id) {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::DownloadProgress { item: updated },
                    );
                }
            } else {
                if let Some(token) = app_state.take_download_token(id)
                    && let Err(err) = download_manager::cancel_download(token)
                {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to cancel download: {err}"),
                        },
                    );
                }
                if let Ok(Some(existing)) = app_state.get_download(id)
                    && existing.state == DownloadState::InProgress
                    && let Ok(updated) = app_state.storage.update_download_progress(
                        id,
                        existing.received_bytes,
                        existing.total_bytes,
                        DownloadState::Cancelled,
                    )
                {
                    emit_event(
                        &win.chrome_webview,
                        &IpcEvent::DownloadProgress { item: updated },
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
                        && Path::new(&entry.save_path).is_file() =>
                {
                    if let Err(err) = open_download_file_with_shell(Path::new(&entry.save_path)) {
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
                    if let Err(err) = Command::new("explorer")
                        .arg(format!("/select,{}", entry.save_path))
                        .spawn()
                    {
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
        IpcCommand::ToggleAdblock { .. }
        | IpcCommand::SetSearchEngine { .. }
        | IpcCommand::ShortcutAction { .. }
        | IpcCommand::ReopenClosedTab
        | IpcCommand::NewIncognitoWindow
        | IpcCommand::UpdateAdblockFilters
        | IpcCommand::LoadCustomFiltersFile { .. } => {}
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
    spawn_browser_window(&event_loop, &proxy, &adblock_engine, &mut windows, false)?;

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                window_id, event, ..
            } => match event {
                WindowEvent::CloseRequested => {
                    windows.remove(&window_id);
                    if windows.is_empty() {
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
                        keys,
                    } => {
                        if let Some(win) = windows.get(&window_id) {
                            let tab_url = win.tab_manager.tab(tab_id).map(|t| t.url.as_str());
                            let result = handle_extension_storage_get(
                                win.is_incognito,
                                &win.incognito_extension_storage,
                                &app_state.storage,
                                &app_state.extension_manager,
                                tab_url,
                                &extension_id,
                                keys.as_deref(),
                            );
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
                        items,
                    } => {
                        if let Some(win) = windows.get_mut(&window_id) {
                            let tab_url = win
                                .tab_manager
                                .tab(tab_id)
                                .map(|t| t.url.clone());
                            let result = handle_extension_storage_set(
                                win.is_incognito,
                                &mut win.incognito_extension_storage,
                                &app_state.storage,
                                &app_state.extension_manager,
                                tab_url.as_deref(),
                                &extension_id,
                                &items,
                            );
                            win.tab_manager.resolve_extension_storage_callback(
                                tab_id,
                                &request_id,
                                &result,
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
                    }
                }
                UserEvent::PageLoadFinished {
                    window_id,
                    tab_id,
                    url,
                } => {
                    if let Some(win) = windows.get_mut(&window_id) {
                        win.tab_manager.on_page_load_finished(tab_id, url.clone());
                        win.tab_manager.inject_cosmetic_css(tab_id, &url);
                        win.tab_manager
                            .inject_extensions(tab_id, &url, &app_state.extension_manager);
                        let title = win
                            .tab_manager
                            .tab(tab_id)
                            .map(|t| t.title.clone())
                            .unwrap_or_else(|| url.clone());
                        if let Err(err) =
                            app_state.record_visit_for_window(win.is_incognito, &url, &title)
                        {
                            eprintln!("Warning: failed to record history visit for {url}: {err}");
                        } else if !win.is_incognito
                            && win.tab_manager.drawer_open()
                            && let Ok(entries) = app_state.current_history_snapshot()
                        {
                            emit_event(&win.chrome_webview, &IpcEvent::HistoryData { entries });
                        }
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
                            emit_event(&win.chrome_webview, &IpcEvent::DownloadProgress { item });
                        } else {
                            match app_state.record_download_started(
                                token,
                                &url,
                                &filename,
                                &save_path,
                                total_bytes,
                            ) {
                                Ok(item) => {
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::DownloadProgress { item },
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
                    if let Some(win) = windows.get_mut(&window_id) {
                        if win.is_incognito {
                            if let Some(item) = win.update_incognito_download_progress(
                                token,
                                received_bytes,
                                total_bytes,
                                state,
                            ) {
                                emit_event(
                                    &win.chrome_webview,
                                    &IpcEvent::DownloadProgress { item },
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
                                    emit_event(
                                        &win.chrome_webview,
                                        &IpcEvent::DownloadProgress { item },
                                    );
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    eprintln!("Warning: failed to update download progress: {err}");
                                }
                            }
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
        }

        let engine = AdblockEngine::new();
        assert!(engine.is_enabled());

        let reopened = Storage::open(&db_path).expect("reopen db");
        let state = AppState::new(reopened, &engine);

        assert!(!state.adblock_global_enabled);
        assert!(!state.adblock_enabled);
        assert!(!engine.is_enabled());
        assert_eq!(state.search_engine, SearchEngineId::Brave);

        let _ = std::fs::remove_file(db_path);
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
}
