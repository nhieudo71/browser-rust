use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use adblock_core::AdblockEngine;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event_loop::EventLoopProxy,
    window::Window,
};
use wry::{PageLoadEvent, Rect, WebView, WebViewBuilder};

use crate::adblock_interceptor::{attach_adblock_interceptor, build_cosmetic_injection_script};
use crate::ipc::{IpcCommand, TabSummary};

pub const DEFAULT_NEW_TAB_URL: &str = "https://duckduckgo.com";
pub const CHROME_HEIGHT: f64 = 76.0;

/// Events dispatched to the `tao` main event loop from WebView callbacks.
#[derive(Debug)]
pub enum UserEvent {
    IpcCommand(IpcCommand),
    PageLoadStarted { tab_id: u64, url: String },
    PageLoadFinished { tab_id: u64, url: String },
    TitleChanged { tab_id: u64, title: String },
    NavigationRequested { tab_id: u64, url: String },
    AdBlocked { tab_id: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryDirection {
    Back,
    Forward,
}

/// Represents a single browser tab and its underlying `wry::WebView`.
pub struct Tab {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub blocked_count: u64,
    pub webview: WebView,
    shared_url: Arc<RwLock<String>>,
    history_stack: Vec<String>,
    history_index: usize,
    pending_history_move: Option<HistoryDirection>,
}

impl Tab {
    fn set_url(&mut self, url: &str) {
        self.url = url.to_string();
        if let Ok(mut guard) = self.shared_url.write() {
            *guard = self.url.clone();
        }
    }

    fn sync_history_flags(&mut self) {
        self.can_go_back = self.history_index > 0;
        self.can_go_forward = self.history_index + 1 < self.history_stack.len();
    }

    fn record_committed_url(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        match self.pending_history_move.take() {
            Some(HistoryDirection::Back) | Some(HistoryDirection::Forward) => {
                self.set_url(url);
                self.sync_history_flags();
            }
            None => {
                if self.history_stack.get(self.history_index).map(String::as_str) != Some(url) {
                    self.history_stack.truncate(self.history_index + 1);
                    self.history_stack.push(url.to_string());
                    self.history_index = self.history_stack.len() - 1;
                }
                self.set_url(url);
                self.sync_history_flags();
            }
        }
    }
}

/// Computes `(chrome_rect, content_rect)` in logical pixels for the 2-layer WebView layout.
pub fn compute_layout_rects(
    window_width: f64,
    window_height: f64,
    drawer_open: bool,
    drawer_height: u32,
) -> (Rect, Rect) {
    let w = window_width.max(0.0);
    let h = window_height.max(0.0);
    let available_for_drawer = (h - CHROME_HEIGHT).max(0.0);
    let effective_drawer = if drawer_open {
        (drawer_height as f64).min(available_for_drawer)
    } else {
        0.0
    };
    let chrome_h = (CHROME_HEIGHT + effective_drawer).min(h);
    let content_h = (h - chrome_h).max(0.0);

    let chrome_rect = Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(w, chrome_h).into(),
    };
    let content_rect = Rect {
        position: LogicalPosition::new(0.0, chrome_h).into(),
        size: LogicalSize::new(w, content_h).into(),
    };
    (chrome_rect, content_rect)
}

/// Manages the lifecycle, visibility, and bounds of all Content WebView tabs.
pub struct TabManager {
    tabs: HashMap<u64, Tab>,
    tab_order: Vec<u64>,
    active_tab_id: u64,
    next_tab_id: u64,
    window_size: LogicalSize<f64>,
    drawer_open: bool,
    drawer_height: u32,
    proxy: EventLoopProxy<UserEvent>,
    adblock_engine: Arc<AdblockEngine>,
}

impl TabManager {
    /// Initializes `TabManager` with one initial visible tab.
    pub fn new(
        window: &Window,
        window_size: LogicalSize<f64>,
        proxy: EventLoopProxy<UserEvent>,
        adblock_engine: Arc<AdblockEngine>,
        initial_url: Option<&str>,
    ) -> wry::Result<Self> {
        let mut manager = Self {
            tabs: HashMap::new(),
            tab_order: Vec::new(),
            active_tab_id: 0,
            next_tab_id: 1,
            window_size,
            drawer_open: false,
            drawer_height: 0,
            proxy,
            adblock_engine,
        };
        let first_id = manager.create_tab(window, initial_url)?;
        manager.active_tab_id = first_id;
        Ok(manager)
    }

    pub fn active_tab_id(&self) -> u64 {
        self.active_tab_id
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(&self.active_tab_id)
    }

    pub fn tab(&self, tab_id: u64) -> Option<&Tab> {
        self.tabs.get(&tab_id)
    }

    pub fn chrome_rect(&self) -> Rect {
        compute_layout_rects(
            self.window_size.width,
            self.window_size.height,
            self.drawer_open,
            self.drawer_height,
        )
        .0
    }

    pub fn content_rect(&self) -> Rect {
        compute_layout_rects(
            self.window_size.width,
            self.window_size.height,
            self.drawer_open,
            self.drawer_height,
        )
        .1
    }

    /// Creates a new tab, hides the previously active tab, and makes the new tab active.
    pub fn create_tab(&mut self, window: &Window, url: Option<&str>) -> wry::Result<u64> {
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        let target_url = url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_NEW_TAB_URL)
            .to_string();

        if let Some(prev) = self.tabs.get(&self.active_tab_id) {
            let _ = prev.webview.set_visible(false);
        }

        let bounds = self.content_rect();
        let proxy_load = self.proxy.clone();
        let proxy_title = self.proxy.clone();
        let proxy_nav = self.proxy.clone();

        let webview = WebViewBuilder::new()
            .with_url(&target_url)
            .with_bounds(bounds)
            .with_visible(true)
            .with_on_page_load_handler(move |event, loaded_url| match event {
                PageLoadEvent::Started => {
                    let _ = proxy_load.send_event(UserEvent::PageLoadStarted {
                        tab_id,
                        url: loaded_url,
                    });
                }
                PageLoadEvent::Finished => {
                    let _ = proxy_load.send_event(UserEvent::PageLoadFinished {
                        tab_id,
                        url: loaded_url,
                    });
                }
            })
            .with_document_title_changed_handler(move |title| {
                let _ = proxy_title.send_event(UserEvent::TitleChanged { tab_id, title });
            })
            .with_navigation_handler(move |nav_url| {
                let _ = proxy_nav.send_event(UserEvent::NavigationRequested {
                    tab_id,
                    url: nav_url,
                });
                true
            })
            .build_as_child(window)?;

        let shared_url = Arc::new(RwLock::new(target_url.clone()));
        if let Err(err) = attach_adblock_interceptor(
            &webview,
            tab_id,
            Arc::clone(&shared_url),
            Arc::clone(&self.adblock_engine),
            self.proxy.clone(),
        ) {
            eprintln!("Warning: failed to attach adblock interceptor for tab {tab_id}: {err}");
        }

        let tab = Tab {
            id: tab_id,
            title: "New Tab".to_string(),
            url: target_url.clone(),
            is_loading: true,
            can_go_back: false,
            can_go_forward: false,
            blocked_count: 0,
            webview,
            shared_url,
            history_stack: vec![target_url],
            history_index: 0,
            pending_history_move: None,
        };

        self.tabs.insert(tab_id, tab);
        self.tab_order.push(tab_id);
        self.active_tab_id = tab_id;
        Ok(tab_id)
    }

    /// Switches visibility to `tab_id` and synchronizes its bounds.
    pub fn switch_tab(&mut self, tab_id: u64) -> bool {
        if !self.tabs.contains_key(&tab_id) {
            return false;
        }
        if self.active_tab_id == tab_id {
            return true;
        }

        if let Some(prev) = self.tabs.get(&self.active_tab_id) {
            let _ = prev.webview.set_visible(false);
        }

        let rect = self.content_rect();
        if let Some(next) = self.tabs.get(&tab_id) {
            let _ = next.webview.set_bounds(rect);
            let _ = next.webview.set_visible(true);
        }

        self.active_tab_id = tab_id;
        true
    }

    /// Closes `tab_id`. If it was the last tab, opens a fresh default tab so at least one remains.
    pub fn close_tab(&mut self, window: &Window, tab_id: u64) -> wry::Result<()> {
        let Some(pos) = self.tab_order.iter().position(|&id| id == tab_id) else {
            return Ok(());
        };

        self.tab_order.remove(pos);
        self.tabs.remove(&tab_id);

        if self.tab_order.is_empty() {
            self.create_tab(window, None)?;
            return Ok(());
        }

        if self.active_tab_id == tab_id {
            let next_idx = pos.min(self.tab_order.len() - 1);
            let next_id = self.tab_order[next_idx];
            self.active_tab_id = next_id;
            let rect = self.content_rect();
            if let Some(next_tab) = self.tabs.get(&next_id) {
                let _ = next_tab.webview.set_bounds(rect);
                let _ = next_tab.webview.set_visible(true);
            }
        }

        Ok(())
    }

    /// Updates stored window/drawer dimensions and resizes the active Content WebView.
    pub fn resize_all(
        &mut self,
        window_width: f64,
        window_height: f64,
        drawer_open: bool,
        drawer_height: u32,
    ) {
        self.window_size = LogicalSize::new(window_width, window_height);
        self.drawer_open = drawer_open;
        self.drawer_height = drawer_height;

        let rect = self.content_rect();
        if let Some(active) = self.tabs.get(&self.active_tab_id) {
            let _ = active.webview.set_bounds(rect);
        }
    }

    pub fn window_size(&self) -> LogicalSize<f64> {
        self.window_size
    }

    pub fn drawer_open(&self) -> bool {
        self.drawer_open
    }

    pub fn drawer_height(&self) -> u32 {
        self.drawer_height
    }

    /// Navigates the active tab to `url`.
    pub fn navigate_active(&mut self, url: &str) -> wry::Result<()> {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            tab.set_url(url);
            tab.is_loading = true;
            tab.blocked_count = 0;
            tab.pending_history_move = None;
            tab.webview.load_url(url)?;
        }
        Ok(())
    }

    /// Navigates the active tab backward in history if possible.
    pub fn go_back(&mut self) -> wry::Result<()> {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id)
            && tab.can_go_back
        {
            tab.history_index -= 1;
            tab.sync_history_flags();
            tab.pending_history_move = Some(HistoryDirection::Back);
            tab.webview.evaluate_script("window.history.back();")?;
        }
        Ok(())
    }

    /// Navigates the active tab forward in history if possible.
    pub fn go_forward(&mut self) -> wry::Result<()> {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id)
            && tab.can_go_forward
        {
            tab.history_index += 1;
            tab.sync_history_flags();
            tab.pending_history_move = Some(HistoryDirection::Forward);
            tab.webview.evaluate_script("window.history.forward();")?;
        }
        Ok(())
    }

    /// Reloads the active tab or stops an in-progress load.
    pub fn reload_or_stop(&mut self, stop: bool) -> wry::Result<()> {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            if stop {
                tab.is_loading = false;
                tab.webview.evaluate_script("window.stop();")?;
            } else {
                tab.is_loading = true;
                tab.webview.reload()?;
            }
        }
        Ok(())
    }

    pub fn on_page_load_started(&mut self, tab_id: u64, url: String) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.is_loading = true;
            tab.blocked_count = 0;
            if !url.is_empty() {
                tab.set_url(&url);
            }
        }
    }

    pub fn on_page_load_finished(&mut self, tab_id: u64, url: String) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.is_loading = false;
            tab.record_committed_url(&url);
        }
    }

    pub fn on_title_changed(&mut self, tab_id: u64, title: String) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            let trimmed = title.trim();
            tab.title = if trimmed.is_empty() {
                tab.url.clone()
            } else {
                trimmed.to_string()
            };
        }
    }

    pub fn on_navigation_requested(&mut self, tab_id: u64, url: String) {
        if let Some(tab) = self.tabs.get_mut(&tab_id)
            && !url.is_empty()
        {
            tab.set_url(&url);
        }
    }

    /// Increments the per-tab blocked request counter. Returns `true` if the tab exists.
    pub fn on_ad_blocked(&mut self, tab_id: u64) -> bool {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.blocked_count += 1;
            true
        } else {
            false
        }
    }

    /// Injects cosmetic hiding CSS into `tab_id` when ad-blocking is enabled.
    pub fn inject_cosmetic_css(&self, tab_id: u64, url: &str) {
        if !self.adblock_engine.is_enabled() {
            return;
        }
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        if let Some(css) = self.adblock_engine.cosmetic_css_for_url(url) {
            let script = build_cosmetic_injection_script(&css);
            let _ = tab.webview.evaluate_script(&script);
        }
    }

    pub fn tab_summaries(&self) -> Vec<TabSummary> {
        self.tab_order
            .iter()
            .filter_map(|id| self.tabs.get(id))
            .map(|t| TabSummary {
                id: t.id,
                title: t.title.clone(),
                url: t.url.clone(),
                is_loading: t.is_loading,
                blocked_count: t.blocked_count,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_rects_collapsed_drawer() {
        let (chrome, content) = compute_layout_rects(1280.0, 800.0, false, 360);
        assert_eq!(chrome.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(chrome.size, LogicalSize::new(1280.0, 76.0).into());
        assert_eq!(content.position, LogicalPosition::new(0.0, 76.0).into());
        assert_eq!(content.size, LogicalSize::new(1280.0, 724.0).into());
    }

    #[test]
    fn layout_rects_expanded_and_clamped_drawer() {
        let (chrome, content) = compute_layout_rects(1000.0, 600.0, true, 360);
        assert_eq!(chrome.size, LogicalSize::new(1000.0, 436.0).into());
        assert_eq!(content.position, LogicalPosition::new(0.0, 436.0).into());
        assert_eq!(content.size, LogicalSize::new(1000.0, 164.0).into());

        // Clamp when drawer_height exceeds available window height below chrome bar
        let (chrome_clamped, content_clamped) = compute_layout_rects(800.0, 300.0, true, 500);
        assert_eq!(chrome_clamped.size, LogicalSize::new(800.0, 300.0).into());
        assert_eq!(content_clamped.size, LogicalSize::new(800.0, 0.0).into());
    }
}
