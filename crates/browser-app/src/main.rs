#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock_interceptor;
mod ipc;
mod tab_manager;

use std::borrow::Cow;
use std::sync::Arc;

use adblock_core::AdblockEngine;

use storage::{Bookmark, HistoryEntry, SearchEngineId, Storage, StorageError};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::{
    WebView, WebViewBuilder,
    http::{Response, StatusCode, header::CONTENT_TYPE},
};

use ipc::{
    AdblockToggleScope, BrowserStatePayload, IpcCommand, IpcEvent, resolve_omnibox_input,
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
    last_history_query: Option<String>,
    last_history_limit: usize,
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

        Self {
            storage,
            search_engine: settings.default_search_engine,
            adblock_enabled: settings.adblock_enabled,
            adblock_global_enabled: settings.adblock_enabled,
            global_blocked_count: 0,
            last_history_query: None,
            last_history_limit: 100,
        }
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
}

fn emit_event(chrome_webview: &WebView, event: &IpcEvent) {
    if let Ok(json) = serde_json::to_string(event) {
        let script = format!("window.__browserRust.onMessage({json});");
        let _ = chrome_webview.evaluate_script(&script);
    }
}

fn emit_state_update(chrome_webview: &WebView, tab_manager: &TabManager, app_state: &AppState) {
    let active = tab_manager.active_tab();
    let current_url = active.map(|t| t.url.clone()).unwrap_or_default();
    let payload = BrowserStatePayload {
        tabs: tab_manager.tab_summaries(),
        active_tab_id: tab_manager.active_tab_id(),
        is_bookmarked: app_state.is_bookmarked(&current_url),
        current_url,
        can_go_back: active.map(|t| t.can_go_back).unwrap_or(false),
        can_go_forward: active.map(|t| t.can_go_forward).unwrap_or(false),
        is_loading: active.map(|t| t.is_loading).unwrap_or(false),
        adblock_enabled: app_state.adblock_enabled,
        adblock_global_enabled: app_state.adblock_global_enabled,
        global_blocked_count: app_state.global_blocked_count,
        per_tab_blocked_count: active.map(|t| t.blocked_count).unwrap_or(0),
        search_engine: app_state.search_engine,
    };
    emit_event(chrome_webview, &IpcEvent::StateUpdate(payload));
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

fn handle_ipc_command(
    cmd: IpcCommand,
    window: &tao::window::Window,
    chrome_webview: &WebView,
    tab_manager: &mut TabManager,
    app_state: &mut AppState,
    adblock_engine: &AdblockEngine,
) {
    match cmd {
        IpcCommand::Ready => {
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::NewTab { url } => {
            let resolved = url
                .as_deref()
                .map(|raw| resolve_omnibox_input(raw, app_state.search_engine.as_str()))
                .filter(|s| !s.is_empty());
            if let Err(err) = tab_manager.create_tab(window, resolved.as_deref()) {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to open tab: {err}"),
                    },
                );
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::SwitchTab { tab_id } => {
            tab_manager.switch_tab(tab_id);
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::CloseTab { tab_id } => {
            if let Err(err) = tab_manager.close_tab(window, tab_id) {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to close tab: {err}"),
                    },
                );
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::Navigate { input } => {
            let target = resolve_omnibox_input(&input, app_state.search_engine.as_str());
            if target.is_empty() {
                return;
            }
            if let Err(err) = tab_manager.navigate_active(&target) {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Navigation error: {err}"),
                    },
                );
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::Back => {
            let _ = tab_manager.go_back();
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::Forward => {
            let _ = tab_manager.go_forward();
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::Reload => {
            let _ = tab_manager.reload_or_stop(false);
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::Stop => {
            let _ = tab_manager.reload_or_stop(true);
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::ToggleBookmark => {
            if let Some(tab) = tab_manager.active_tab() {
                let url = tab.url.clone();
                let title = tab.title.clone();
                match app_state.toggle_bookmark(&url, &title) {
                    Ok(bookmarks) => {
                        emit_event(chrome_webview, &IpcEvent::BookmarksData { bookmarks });
                    }
                    Err(err) => {
                        emit_event(
                            chrome_webview,
                            &IpcEvent::ErrorToast {
                                message: format!("Failed to update bookmark: {err}"),
                            },
                        );
                    }
                }
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::ToggleAdblock { scope } => {
            if let Err(err) = app_state.toggle_adblock(scope, adblock_engine) {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to save adblock setting: {err}"),
                    },
                );
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::SetSearchEngine { engine } => {
            if let Err(err) = app_state.set_search_engine(engine) {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to save search engine: {err}"),
                    },
                );
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::GetBookmarks => match app_state.list_bookmarks() {
            Ok(bookmarks) => {
                emit_event(chrome_webview, &IpcEvent::BookmarksData { bookmarks });
            }
            Err(err) => {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to load bookmarks: {err}"),
                    },
                );
            }
        },
        IpcCommand::DeleteBookmark { id } => {
            match app_state.delete_bookmark(id) {
                Ok(bookmarks) => {
                    emit_event(chrome_webview, &IpcEvent::BookmarksData { bookmarks });
                }
                Err(err) => {
                    emit_event(
                        chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to delete bookmark: {err}"),
                        },
                    );
                }
            }
            emit_state_update(chrome_webview, tab_manager, app_state);
        }
        IpcCommand::GetHistory { query, limit } => {
            match app_state.query_history(query.as_deref(), limit) {
                Ok(entries) => {
                    emit_event(chrome_webview, &IpcEvent::HistoryData { entries });
                }
                Err(err) => {
                    emit_event(
                        chrome_webview,
                        &IpcEvent::ErrorToast {
                            message: format!("Failed to load history: {err}"),
                        },
                    );
                }
            }
        }
        IpcCommand::ClearHistory => match app_state.clear_history() {
            Ok(entries) => {
                emit_event(chrome_webview, &IpcEvent::HistoryData { entries });
            }
            Err(err) => {
                emit_event(
                    chrome_webview,
                    &IpcEvent::ErrorToast {
                        message: format!("Failed to clear history: {err}"),
                    },
                );
            }
        },
        IpcCommand::SetDrawerOpen { open, panel_height } => {
            let size = tab_manager.window_size();
            tab_manager.resize_all(size.width, size.height, open, panel_height);
            let _ = chrome_webview.set_bounds(tab_manager.chrome_rect());
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("BrowserRust")
        .with_inner_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
        .with_min_inner_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT))
        .build(&event_loop)?;

    let initial_size = window
        .inner_size()
        .to_logical::<f64>(window.scale_factor());

    let adblock_engine = Arc::new(AdblockEngine::new());
    let storage = open_storage()?;
    let mut app_state = AppState::new(storage, &adblock_engine);

    let mut tab_manager = TabManager::new(
        &window,
        initial_size,
        proxy.clone(),
        Arc::clone(&adblock_engine),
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
                let _ = ipc_proxy.send_event(UserEvent::IpcCommand(cmd));
            }
        })
        .build_as_child(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    *control_flow = ControlFlow::Exit;
                }
                WindowEvent::Resized(physical_size) => {
                    let logical = physical_size.to_logical::<f64>(window.scale_factor());
                    tab_manager.resize_all(
                        logical.width,
                        logical.height,
                        tab_manager.drawer_open(),
                        tab_manager.drawer_height(),
                    );
                    let _ = chrome_webview.set_bounds(tab_manager.chrome_rect());
                }
                _ => {}
            },
            Event::UserEvent(user_event) => match user_event {
                UserEvent::IpcCommand(cmd) => {
                    handle_ipc_command(
                        cmd,
                        &window,
                        &chrome_webview,
                        &mut tab_manager,
                        &mut app_state,
                        &adblock_engine,
                    );
                }
                UserEvent::PageLoadStarted { tab_id, url } => {
                    tab_manager.on_page_load_started(tab_id, url);
                    emit_state_update(&chrome_webview, &tab_manager, &app_state);
                }
                UserEvent::PageLoadFinished { tab_id, url } => {
                    tab_manager.on_page_load_finished(tab_id, url.clone());
                    tab_manager.inject_cosmetic_css(tab_id, &url);
                    let title = tab_manager
                        .tab(tab_id)
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| url.clone());
                    if let Err(err) = app_state.record_visit(&url, &title) {
                        eprintln!("Warning: failed to record history visit for {url}: {err}");
                    } else if tab_manager.drawer_open()
                        && let Ok(entries) = app_state.current_history_snapshot()
                    {
                        emit_event(&chrome_webview, &IpcEvent::HistoryData { entries });
                    }
                    emit_state_update(&chrome_webview, &tab_manager, &app_state);
                }
                UserEvent::TitleChanged { tab_id, title } => {
                    tab_manager.on_title_changed(tab_id, title);
                    emit_state_update(&chrome_webview, &tab_manager, &app_state);
                }
                UserEvent::NavigationRequested { tab_id, url } => {
                    tab_manager.on_navigation_requested(tab_id, url);
                    emit_state_update(&chrome_webview, &tab_manager, &app_state);
                }
                UserEvent::AdBlocked { tab_id } => {
                    if adblock_engine.is_enabled() && tab_manager.on_ad_blocked(tab_id) {
                        app_state.global_blocked_count += 1;
                        emit_state_update(&chrome_webview, &tab_manager, &app_state);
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
}
