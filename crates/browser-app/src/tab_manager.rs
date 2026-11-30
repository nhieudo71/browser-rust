use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};

use adblock_core::AdblockEngine;
use ai_core::DiscoveredModel;
use downloader_core::{HlsVariant, YtDlpProbeResult};
use storage::{DownloadState, MAX_SESSION_TABS, SessionTab};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event_loop::EventLoopProxy,
    window::{Window, WindowId},
};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};
#[cfg(target_os = "windows")]
use webview2_com::{
    HistoryChangedEventHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2_8,
    SourceChangedEventHandler, take_pwstr,
};
#[cfg(target_os = "windows")]
use windows::core::PWSTR;
#[cfg(target_os = "windows")]
use windows_core::{BOOL, Interface};
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::adblock_interceptor::{attach_adblock_interceptor, build_cosmetic_injection_script};
use crate::ipc::{
    ContentIpcMessage, FindDirection, IpcCommand, ShortcutActionId, TabSummary, ZoomDirection,
};
use crate::media_sniffer::{
    CONTENT_MEDIA_HOOK_INIT_JS, MediaItem, MediaKind, attach_media_sniffer, normalize_media_item,
    normalize_media_url, upsert_media_item,
};
#[cfg(target_os = "windows")]
use crate::translator::attach_context_menu;
use crate::translator::{
    CONTENT_TRANSLATE_INIT_JS, build_apply_page_translation_script,
    build_collect_page_text_nodes_script, build_restore_translation_script,
    build_selection_popup_script, build_selection_translate_trigger_script,
};

pub const DEFAULT_NEW_TAB_URL: &str = "about:blank";
pub const CHROME_HEIGHT: f64 = 76.0;
pub const VERTICAL_TOP_HEIGHT: f64 = 44.0;
pub const SIDEBAR_WIDTH_EXPANDED: f64 = 240.0;
pub const SIDEBAR_WIDTH_COLLAPSED: f64 = 56.0;
pub const FIND_BAR_HEIGHT: f64 = 40.0;
pub const MAX_CLOSED_TABS: usize = 25;
pub const ZOOM_STEPS: &[f64] = &[0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// Initialization script injected into every Content WebView for Find-in-Page highlighting.
pub const CONTENT_FIND_IN_PAGE_INIT_JS: &str = r#"(() => {
  if (window.__browserRustFindInit) return;
  window.__browserRustFindInit = true;

  const state = { query: '', marks: [], activeIndex: -1 };

  function postFindResult(activeMatch, totalMatches) {
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      window.ipc.postMessage(JSON.stringify({
        type: 'FindResult',
        payload: { active_match: activeMatch, total_matches: totalMatches }
      }));
    }
  }

  function clearHighlights() {
    const existing = document.querySelectorAll('mark[data-br-find="1"]');
    const parents = new Set();
    for (const mark of existing) {
      const parent = mark.parentNode;
      if (!parent) continue;
      parents.add(parent);
      const textNode = document.createTextNode(mark.textContent || '');
      parent.replaceChild(textNode, mark);
    }
    for (const parent of parents) {
      parent.normalize();
    }
    state.query = '';
    state.marks = [];
    state.activeIndex = -1;
  }

  function applyActiveStyle() {
    for (let i = 0; i < state.marks.length; i++) {
      const mark = state.marks[i];
      if (i === state.activeIndex) {
        mark.style.backgroundColor = '#f97316';
        mark.style.color = '#ffffff';
      } else {
        mark.style.backgroundColor = '#fde047';
        mark.style.color = '#111827';
      }
    }
    const active = state.marks[state.activeIndex];
    if (active && typeof active.scrollIntoView === 'function') {
      active.scrollIntoView({ block: 'center', inline: 'nearest' });
    }
  }

  function collectMatches(query) {
    clearHighlights();
    const qLower = query.toLowerCase();
    if (!qLower || !document.body) {
      return;
    }

    const walker = document.createTreeWalker(
      document.body,
      NodeFilter.SHOW_TEXT,
      {
        acceptNode(node) {
          if (!node.nodeValue || !node.nodeValue.trim()) {
            return NodeFilter.FILTER_REJECT;
          }
          const parent = node.parentElement;
          if (!parent) return NodeFilter.FILTER_REJECT;
          const tag = parent.tagName;
          if (
            tag === 'SCRIPT' ||
            tag === 'STYLE' ||
            tag === 'NOSCRIPT' ||
            tag === 'TEXTAREA' ||
            tag === 'INPUT' ||
            tag === 'SELECT' ||
            parent.closest('mark[data-br-find="1"]')
          ) {
            return NodeFilter.FILTER_REJECT;
          }
          return NodeFilter.FILTER_ACCEPT;
        }
      }
    );

    const textNodes = [];
    let current;
    while ((current = walker.nextNode())) {
      if (current.nodeValue.toLowerCase().includes(qLower)) {
        textNodes.push(current);
      }
    }

    const marks = [];
    for (const node of textNodes) {
      const text = node.nodeValue;
      const lower = text.toLowerCase();
      let idx = 0;
      let matchIdx = lower.indexOf(qLower, idx);
      if (matchIdx === -1) continue;

      const frag = document.createDocumentFragment();
      while (matchIdx !== -1) {
        if (matchIdx > idx) {
          frag.appendChild(document.createTextNode(text.slice(idx, matchIdx)));
        }
        const mark = document.createElement('mark');
        mark.setAttribute('data-br-find', '1');
        mark.style.padding = '0';
        mark.style.borderRadius = '2px';
        mark.style.backgroundColor = '#fde047';
        mark.style.color = '#111827';
        mark.textContent = text.slice(matchIdx, matchIdx + query.length);
        frag.appendChild(mark);
        marks.push(mark);
        idx = matchIdx + query.length;
        matchIdx = lower.indexOf(qLower, idx);
      }
      if (idx < text.length) {
        frag.appendChild(document.createTextNode(text.slice(idx)));
      }
      if (node.parentNode) {
        node.parentNode.replaceChild(frag, node);
      }
    }

    state.query = query;
    state.marks = marks;
  }

  window.__browserRustFind = (query, backward) => {
    const q = typeof query === 'string' ? query : '';
    if (!q) {
      clearHighlights();
      postFindResult(0, 0);
      return;
    }

    const canReuse =
      state.query === q &&
      state.marks.length > 0 &&
      state.marks[0].isConnected;

    if (canReuse) {
      const len = state.marks.length;
      state.activeIndex = (state.activeIndex + (backward ? -1 : 1) + len) % len;
    } else {
      collectMatches(q);
      if (state.marks.length > 0) {
        state.activeIndex = backward ? state.marks.length - 1 : 0;
      } else {
        state.activeIndex = -1;
      }
    }

    if (state.marks.length > 0 && state.activeIndex >= 0) {
      applyActiveStyle();
      postFindResult(state.activeIndex + 1, state.marks.length);
    } else {
      postFindResult(0, 0);
    }
  };

  window.__browserRustClearFind = () => {
    clearHighlights();
  };
})();"#;

/// Builds the JavaScript snippet that enables or disables Unlock Copy in a Content WebView.
pub fn build_unlock_copy_script(enabled: bool) -> String {
    if enabled {
        r#"(() => {
  const styleId = 'browserrust-unlock-copy';
  let style = document.getElementById(styleId);
  if (!style) {
    style = document.createElement('style');
    style.id = styleId;
    style.textContent = '*, *::before, *::after { user-select: text !important; -webkit-user-select: text !important; } body, p, span, div, article, section { cursor: auto; }';
    const root = document.head || document.documentElement;
    if (root) root.appendChild(style);
  }
  const events = ['copy', 'cut', 'contextmenu', 'selectstart', 'dragstart'];
  if (!window.__browserRustUnlockCopyHandler) {
    const handler = (e) => {
      e.stopImmediatePropagation();
    };
    window.__browserRustUnlockCopyHandler = handler;
    for (const evt of events) {
      window.addEventListener(evt, handler, true);
      document.addEventListener(evt, handler, true);
    }
  }
  const inlineProps = ['oncopy', 'oncut', 'oncontextmenu', 'onselectstart', 'ondragstart'];
  const targets = [document, document.documentElement, document.body];
  for (const target of targets) {
    if (!target) continue;
    for (const prop of inlineProps) {
      try { target[prop] = null; } catch (_) {}
      if (typeof target.removeAttribute === 'function') {
        target.removeAttribute(prop);
      }
    }
  }
  if (typeof document.querySelectorAll === 'function') {
    const nodes = document.querySelectorAll('[oncopy],[oncut],[oncontextmenu],[onselectstart],[ondragstart]');
    for (const node of nodes) {
      for (const prop of inlineProps) {
        try { node[prop] = null; } catch (_) {}
        if (typeof node.removeAttribute === 'function') {
          node.removeAttribute(prop);
        }
      }
    }
  }
})();"#
            .to_string()
    } else {
        r#"(() => {
  const style = document.getElementById('browserrust-unlock-copy');
  if (style && style.parentNode) {
    style.parentNode.removeChild(style);
  }
  const handler = window.__browserRustUnlockCopyHandler;
  if (handler) {
    const events = ['copy', 'cut', 'contextmenu', 'selectstart', 'dragstart'];
    for (const evt of events) {
      window.removeEventListener(evt, handler, true);
      document.removeEventListener(evt, handler, true);
    }
    delete window.__browserRustUnlockCopyHandler;
  }
})();"#
            .to_string()
    }
}

/// Builds the JavaScript snippet that enables or disables the Floating Video Download Button.
pub fn build_floating_video_button_script(enabled: bool) -> String {
    format!(
        "if (typeof window.__browserRustSetFloatingVideoBtn === 'function') {{ window.__browserRustSetFloatingVideoBtn({enabled}); }}"
    )
}

/// Returns `true` if `raw` is a `magnet:` URI (case-insensitive, ignoring leading whitespace).
pub fn is_magnet_uri(raw: &str) -> bool {
    raw.trim_start().to_ascii_lowercase().starts_with("magnet:")
}

/// Returns the persistent WebView2 profile folder under `%LOCALAPPDATA%\BrowserRust\webview2_profile`.
pub fn default_webview_profile_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("BrowserRust").join("webview2_profile")
}

/// Returns `true` for `about:blank`, `about:srcdoc`, `http:`, `https:`, and `blob:http(s)://...` URLs.
pub fn is_allowed_navigation_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("about:blank")
        || trimmed.eq_ignore_ascii_case("about:srcdoc")
    {
        return true;
    }
    match url::Url::parse(trimmed) {
        Ok(parsed) => match parsed.scheme() {
            "http" | "https" => true,
            "blob" => {
                let Some((_, inner)) = trimmed.split_once(':') else {
                    return false;
                };
                match url::Url::parse(inner.trim_start()) {
                    Ok(inner_url) => matches!(inner_url.scheme(), "http" | "https"),
                    Err(_) => false,
                }
            }
            _ => false,
        },
        Err(_) => false,
    }
}

/// Returns `true` only for valid `http:` or `https:` URLs suitable for session persistence/restore.
pub fn is_restorable_session_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    match url::Url::parse(trimmed) {
        Ok(parsed) => matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
        Err(_) => false,
    }
}

/// Maps a native Windows virtual-key code and modifier state to a browser `ShortcutActionId`.
pub fn map_accelerator_key_to_shortcut(
    vk: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> Option<ShortcutActionId> {
    const VK_TAB: u32 = 0x09;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_LEFT: u32 = 0x25;
    const VK_RIGHT: u32 = 0x27;
    const VK_NUMPAD0: u32 = 0x60;
    const VK_ADD: u32 = 0x6B;
    const VK_SUBTRACT: u32 = 0x6D;
    const VK_F4: u32 = 0x73;
    const VK_F5: u32 = 0x74;
    const VK_F11: u32 = 0x7A;
    const VK_F12: u32 = 0x7B;
    const VK_OEM_PLUS: u32 = 0xBB;
    const VK_OEM_MINUS: u32 = 0xBD;

    if !ctrl && !alt && !shift {
        return match vk {
            VK_F5 => Some(ShortcutActionId::Reload),
            VK_F11 => Some(ShortcutActionId::ToggleFullscreen),
            VK_F12 => Some(ShortcutActionId::OpenDevTools),
            VK_ESCAPE => Some(ShortcutActionId::StopOrEscape),
            _ => None,
        };
    }

    if ctrl && !alt && !shift {
        return match vk {
            VK_F5 => Some(ShortcutActionId::HardReload),
            0x54 => Some(ShortcutActionId::NewTab),          // T
            0x57 | VK_F4 => Some(ShortcutActionId::CloseTab), // W / F4
            VK_TAB => Some(ShortcutActionId::NextTab),
            0x4C => Some(ShortcutActionId::FocusOmnibox),     // L
            0x52 => Some(ShortcutActionId::Reload),           // R
            0x44 => Some(ShortcutActionId::BookmarkPage),     // D
            0x48 => Some(ShortcutActionId::OpenHistory),      // H
            0x4A => Some(ShortcutActionId::OpenDownloads),    // J
            0x46 => Some(ShortcutActionId::FindInPage),       // F
            VK_OEM_PLUS | VK_ADD => Some(ShortcutActionId::ZoomIn),
            VK_OEM_MINUS | VK_SUBTRACT => Some(ShortcutActionId::ZoomOut),
            0x30 | VK_NUMPAD0 => Some(ShortcutActionId::ZoomReset), // 0
            0x31 => Some(ShortcutActionId::SelectTab1),
            0x32 => Some(ShortcutActionId::SelectTab2),
            0x33 => Some(ShortcutActionId::SelectTab3),
            0x34 => Some(ShortcutActionId::SelectTab4),
            0x35 => Some(ShortcutActionId::SelectTab5),
            0x36 => Some(ShortcutActionId::SelectTab6),
            0x37 => Some(ShortcutActionId::SelectTab7),
            0x38 => Some(ShortcutActionId::SelectTab8),
            0x39 => Some(ShortcutActionId::SelectLastTab),
            _ => None,
        };
    }

    if ctrl && shift && !alt {
        return match vk {
            0x54 => Some(ShortcutActionId::ReopenClosedTab),   // T
            VK_TAB => Some(ShortcutActionId::PrevTab),
            0x52 => Some(ShortcutActionId::HardReload),        // R
            0x49 => Some(ShortcutActionId::OpenDevTools),      // I
            0x4E => Some(ShortcutActionId::NewIncognitoWindow), // N
            0x41 => Some(ShortcutActionId::ToggleAiPanel),     // A
            VK_OEM_PLUS => Some(ShortcutActionId::ZoomIn),
            _ => None,
        };
    }

    if alt && !ctrl && !shift {
        return match vk {
            VK_LEFT => Some(ShortcutActionId::Back),
            VK_RIGHT => Some(ShortcutActionId::Forward),
            0x44 => Some(ShortcutActionId::FocusOmnibox), // D
            _ => None,
        };
    }

    None
}

/// Returns `true` when bare `Esc` should pass straight through to WebView2 to exit HTML5 fullscreen.
pub fn should_passthrough_escape(
    vk: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
    html5_fullscreen_active: bool,
) -> bool {
    const VK_ESCAPE: u32 = 0x1B;
    vk == VK_ESCAPE && !ctrl && !shift && !alt && html5_fullscreen_active
}

#[cfg(target_os = "windows")]
fn attach_accelerator_key_handler(
    webview: &WebView,
    window_id: WindowId,
    proxy: EventLoopProxy<UserEvent>,
    html5_fullscreen_active: Arc<AtomicBool>,
) -> wry::Result<()> {
    use webview2_com::{
        AcceleratorKeyPressedEventHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
        },
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT,
    };

    let controller = webview.controller();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_ctrl, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        unsafe { args.KeyEventKind(&mut kind)? };
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }

        let mut vk = 0u32;
        unsafe { args.VirtualKey(&mut vk)? };

        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;

        if should_passthrough_escape(
            vk,
            ctrl,
            shift,
            alt,
            html5_fullscreen_active.load(Ordering::Relaxed),
        ) {
            unsafe { args.SetHandled(false)? };
            return Ok(());
        }

        if let Some(action) = map_accelerator_key_to_shortcut(vk, ctrl, shift, alt) {
            if action != ShortcutActionId::StopOrEscape {
                unsafe { args.SetHandled(true)? };
            }
            let _ = proxy.send_event(UserEvent::ShortcutAction { window_id, action });
        }
        Ok(())
    }));

    let mut token = 0i64;
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
        .map_err(|e| wry::Error::from(windows::core::Error::from(e)))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn attach_fullscreen_handler(
    webview: &WebView,
    window_id: WindowId,
    tab_id: u64,
    proxy: EventLoopProxy<UserEvent>,
) -> wry::Result<()> {
    use webview2_com::ContainsFullScreenElementChangedEventHandler;
    use windows_core::BOOL;

    let core_webview = webview.webview();
    let handler = ContainsFullScreenElementChangedEventHandler::create(Box::new(
        move |sender, _args| {
            let Some(sender) = sender else {
                return Ok(());
            };
            let mut is_full = BOOL::default();
            unsafe { sender.ContainsFullScreenElement(&mut is_full)? };
            let _ = proxy.send_event(UserEvent::VideoFullscreenChanged {
                window_id,
                tab_id,
                is_fullscreen: is_full.as_bool(),
            });
            Ok(())
        },
    ));

    let mut token = 0i64;
    unsafe { core_webview.add_ContainsFullScreenElementChanged(&handler, &mut token) }
        .map_err(|e| wry::Error::from(windows::core::Error::from(e)))?;
    Ok(())
}

/// Attaches WebView2 `SourceChanged` and `HistoryChanged` handlers so the Top Chrome
/// omnibox and Back/Forward buttons update immediately for both full navigations and
/// SPA client-side (`history.pushState` / hash) transitions.
#[cfg(target_os = "windows")]
fn attach_navigation_state_handlers(
    webview: &WebView,
    window_id: WindowId,
    tab_id: u64,
    proxy: EventLoopProxy<UserEvent>,
) -> wry::Result<()> {
    let core_webview = webview.webview();

    let source_proxy = proxy.clone();
    let source_handler = SourceChangedEventHandler::create(Box::new(move |sender, args| {
        let Some(sender) = sender else {
            return Ok(());
        };
        let mut uri_pwstr = PWSTR::null();
        let url = if unsafe { sender.Source(&mut uri_pwstr) }.is_ok() {
            take_pwstr(uri_pwstr)
        } else {
            String::new()
        };

        let mut is_new_doc = BOOL::default();
        if let Some(args) = args {
            let _ = unsafe { args.IsNewDocument(&mut is_new_doc) };
        }

        let mut can_back = BOOL::default();
        let mut can_fwd = BOOL::default();
        let _ = unsafe { sender.CanGoBack(&mut can_back) };
        let _ = unsafe { sender.CanGoForward(&mut can_fwd) };

        let _ = source_proxy.send_event(UserEvent::SourceChanged {
            window_id,
            tab_id,
            url,
            is_new_document: is_new_doc.as_bool(),
            can_go_back: can_back.as_bool(),
            can_go_forward: can_fwd.as_bool(),
        });
        Ok(())
    }));

    let mut source_token = 0i64;
    unsafe { core_webview.add_SourceChanged(&source_handler, &mut source_token) }
        .map_err(|e| wry::Error::from(windows::core::Error::from(e)))?;

    let history_proxy = proxy;
    let history_handler = HistoryChangedEventHandler::create(Box::new(move |sender, _args| {
        let Some(sender) = sender else {
            return Ok(());
        };
        let mut can_back = BOOL::default();
        let mut can_fwd = BOOL::default();
        let _ = unsafe { sender.CanGoBack(&mut can_back) };
        let _ = unsafe { sender.CanGoForward(&mut can_fwd) };

        let _ = history_proxy.send_event(UserEvent::HistoryChanged {
            window_id,
            tab_id,
            can_go_back: can_back.as_bool(),
            can_go_forward: can_fwd.as_bool(),
        });
        Ok(())
    }));

    let mut history_token = 0i64;
    unsafe { core_webview.add_HistoryChanged(&history_handler, &mut history_token) }
        .map_err(|e| wry::Error::from(windows::core::Error::from(e)))?;

    Ok(())
}

/// Events dispatched to the `tao` main event loop from WebView callbacks.
#[derive(Debug)]
pub enum UserEvent {
    IpcCommand {
        window_id: WindowId,
        cmd: IpcCommand,
    },
    ShortcutAction {
        window_id: WindowId,
        action: ShortcutActionId,
    },
    ContentIpc {
        window_id: WindowId,
        tab_id: u64,
        source_url: String,
        msg: ContentIpcMessage,
    },
    PageLoadStarted {
        window_id: WindowId,
        tab_id: u64,
        url: String,
    },
    PageLoadFinished {
        window_id: WindowId,
        tab_id: u64,
        url: String,
    },
    TitleChanged {
        window_id: WindowId,
        tab_id: u64,
        title: String,
    },
    NavigationRequested {
        window_id: WindowId,
        tab_id: u64,
        url: String,
    },
    SourceChanged {
        window_id: WindowId,
        tab_id: u64,
        url: String,
        is_new_document: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    HistoryChanged {
        window_id: WindowId,
        tab_id: u64,
        can_go_back: bool,
        can_go_forward: bool,
    },
    OpenUrlInNewTab {
        window_id: WindowId,
        url: String,
    },
    AdBlocked {
        window_id: WindowId,
        tab_id: u64,
    },
    DownloadStarted {
        window_id: WindowId,
        token: u64,
        url: String,
        filename: String,
        save_path: String,
        total_bytes: i64,
    },
    DownloadUpdated {
        window_id: WindowId,
        token: u64,
        received_bytes: i64,
        total_bytes: i64,
        state: DownloadState,
    },
    FiltersUpdated {
        success: bool,
        rule_count: usize,
        updated_at: Option<String>,
        message: String,
    },
    MediaDetected {
        window_id: WindowId,
        tab_id: u64,
        item: MediaItem,
    },
    HlsVariantsResolved {
        window_id: WindowId,
        tab_id: u64,
        url: String,
        variants: Vec<HlsVariant>,
    },
    MultiThreadDownloadProgress {
        window_id: WindowId,
        download_id: i64,
        received_bytes: i64,
        total_bytes: i64,
        speed_bytes_per_sec: u64,
        active_threads: u8,
        state: DownloadState,
        save_path: Option<String>,
        error: Option<String>,
    },
    ContextTranslateSelection {
        window_id: WindowId,
        tab_id: u64,
    },
    ContextTranslatePage {
        window_id: WindowId,
        tab_id: u64,
    },
    ContextRestoreTranslation {
        window_id: WindowId,
        tab_id: u64,
    },
    SelectionTranslationReady {
        window_id: WindowId,
        tab_id: u64,
        translated_text: String,
        rect_x: f64,
        rect_y: f64,
        error: Option<String>,
    },
    BatchTranslationReady {
        window_id: WindowId,
        tab_id: u64,
        request_id: String,
        translations: Vec<String>,
        error: Option<String>,
    },
    MagnetLinkRequested {
        window_id: WindowId,
        uri: String,
    },
    VideoFullscreenChanged {
        window_id: WindowId,
        tab_id: u64,
        is_fullscreen: bool,
    },
    AiStreamChunk {
        window_id: WindowId,
        conversation_id: i64,
        delta: String,
    },
    AiStreamDone {
        window_id: WindowId,
        stream_id: u64,
        conversation_id: i64,
        full_text: String,
        is_incognito: bool,
    },
    AiStreamError {
        window_id: WindowId,
        stream_id: u64,
        conversation_id: Option<i64>,
        error: String,
    },
    AiModelsDiscovered {
        window_id: WindowId,
        provider: String,
        models: Vec<DiscoveredModel>,
        error: Option<String>,
    },
    TorrentProgressTick,
    YtDlpProbeReady {
        window_id: WindowId,
        url: String,
        result: Option<YtDlpProbeResult>,
        error: Option<String>,
    },
    // v5 async completions & Local API bridge
    ProxyCheckCompleted {
        window_id: WindowId,
        proxy_id: String,
        ok: bool,
        ip: Option<String>,
        country: Option<String>,
        timezone: Option<String>,
        latency_ms: Option<u64>,
        error: Option<String>,
    },
    GoogleSignInCompleted {
        window_id: WindowId,
        result: Result<crate::sync_manager::SyncStatusView, String>,
    },
    GoogleSignOutCompleted {
        window_id: WindowId,
        result: Result<(), String>,
    },
    SyncNowCompleted {
        window_id: WindowId,
        result: Result<crate::sync_manager::SyncOutcome, String>,
    },
    LocalApiStartProfile {
        profile_id: String,
        reply: std::sync::mpsc::Sender<Result<crate::local_api::ProfileLaunchInfo, String>>,
    },
    LocalApiStopProfile {
        profile_id: String,
        reply: std::sync::mpsc::Sender<Result<(), String>>,
    },
    LocalApiListRunning {
        reply: std::sync::mpsc::Sender<Vec<crate::local_api::ProfileLaunchInfo>>,
    },
}

/// Entry stored in the LIFO closed-tabs stack for `Ctrl+Shift+T` (`ReopenClosedTab`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedTabEntry {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Default)]
pub struct ClosedTabStack {
    entries: Vec<ClosedTabEntry>,
}

impl ClosedTabStack {
    pub fn push(&mut self, url: String, title: String) {
        let lower = url.trim().to_ascii_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return;
        }
        if self.entries.len() >= MAX_CLOSED_TABS {
            self.entries.remove(0);
        }
        self.entries.push(ClosedTabEntry { url, title });
    }

    pub fn pop(&mut self) -> Option<ClosedTabEntry> {
        self.entries.pop()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Computes the target tab ID when cycling relative to `active_tab_id` with wrap-around.
pub fn compute_relative_tab_id(
    tab_order: &[u64],
    active_tab_id: u64,
    delta: isize,
) -> Option<u64> {
    if tab_order.is_empty() {
        return None;
    }
    let len = tab_order.len() as isize;
    let current = tab_order
        .iter()
        .position(|&id| id == active_tab_id)
        .unwrap_or(0) as isize;
    let next = (current + delta).rem_euclid(len) as usize;
    tab_order.get(next).copied()
}

/// Computes the target tab ID at 0-based `idx` in `tab_order`.
pub fn compute_tab_id_at_index(tab_order: &[u64], idx: usize) -> Option<u64> {
    tab_order.get(idx).copied()
}

/// Computes the next zoom factor given `current` and `direction`, clamped to `ZOOM_STEPS`.
pub fn compute_next_zoom(current: f64, direction: ZoomDirection) -> f64 {
    match direction {
        ZoomDirection::Reset => 1.0,
        ZoomDirection::In => ZOOM_STEPS
            .iter()
            .copied()
            .find(|&step| step > current + 1e-6)
            .unwrap_or_else(|| *ZOOM_STEPS.last().unwrap_or(&2.0)),
        ZoomDirection::Out => ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&step| step < current - 1e-6)
            .unwrap_or_else(|| *ZOOM_STEPS.first().unwrap_or(&0.5)),
    }
}

/// Stably reorders `tab_order` so all pinned tabs remain contiguous at the left.
pub fn reorder_tabs_for_pins(tab_order: &mut [u64], is_pinned: impl Fn(u64) -> bool) {
    tab_order.sort_by_key(|&id| !is_pinned(id));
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
    pub zoom_factor: f64,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub unlock_copy: bool,
    pub is_translated: Arc<AtomicBool>,
    pub is_html5_fullscreen: bool,
    pub detected_media: Vec<MediaItem>,
    pub webview: WebView,
    shared_url: Arc<RwLock<String>>,
    hls_enrichment_requested: HashSet<String>,
    extension_tokens: HashMap<String, String>,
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

/// Computes `(chrome_rect, content_rect)` in logical pixels for BrowserRust v5 layouts:
/// - `"horizontal"`: top bar `76.0` (+ find bar / drawer), sidebar `0.0`, chrome covers `(0, 0, W, chrome_h)`.
/// - `"vertical"` (default): top bar `44.0` (+ find bar / drawer), left sidebar `240.0` (or `56.0` when collapsed),
///   chrome covers `(0, 0, W, H)` underneath and content sits at `(sidebar_w, top_h, W - sidebar_w, H - top_h)`.
/// - `html5_fullscreen == true`: chrome collapses to `(0, 0, W, 0)` and content fills `(0, 0, W, H)`.
#[allow(clippy::too_many_arguments)]
pub fn compute_v5_layout_rects(
    window_width: f64,
    window_height: f64,
    tab_layout: &str,
    sidebar_collapsed: bool,
    drawer_open: bool,
    drawer_height: u32,
    find_bar_open: bool,
    html5_fullscreen: bool,
) -> (Rect, Rect) {
    let w = window_width.max(0.0);
    let h = window_height.max(0.0);
    if html5_fullscreen {
        let chrome_rect = Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: LogicalSize::new(w, 0.0).into(),
        };
        let content_rect = Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: LogicalSize::new(w, h).into(),
        };
        return (chrome_rect, content_rect);
    }

    if tab_layout.trim().eq_ignore_ascii_case("horizontal") {
        let base_chrome = CHROME_HEIGHT + if find_bar_open { FIND_BAR_HEIGHT } else { 0.0 };
        let available_for_drawer = (h - base_chrome).max(0.0);
        let effective_drawer = if drawer_open {
            (drawer_height as f64).min(available_for_drawer)
        } else {
            0.0
        };
        let chrome_h = (base_chrome + effective_drawer).min(h);
        let content_h = (h - chrome_h).max(0.0);

        let chrome_rect = Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: LogicalSize::new(w, chrome_h).into(),
        };
        let content_rect = Rect {
            position: LogicalPosition::new(0.0, chrome_h).into(),
            size: LogicalSize::new(w, content_h).into(),
        };
        return (chrome_rect, content_rect);
    }

    // Default: "vertical" layout (sidebar on left + slim top bar, chrome WebView spans full window underneath)
    let sidebar_w = if sidebar_collapsed {
        SIDEBAR_WIDTH_COLLAPSED
    } else {
        SIDEBAR_WIDTH_EXPANDED
    }
    .min(w);
    let base_top = VERTICAL_TOP_HEIGHT + if find_bar_open { FIND_BAR_HEIGHT } else { 0.0 };
    let available_for_drawer = (h - base_top).max(0.0);
    let effective_drawer = if drawer_open {
        (drawer_height as f64).min(available_for_drawer)
    } else {
        0.0
    };
    let top_h = (base_top + effective_drawer).min(h);
    let content_w = (w - sidebar_w).max(0.0);
    let content_h = (h - top_h).max(0.0);

    let chrome_rect = Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(w, h).into(),
    };
    let content_rect = Rect {
        position: LogicalPosition::new(sidebar_w, top_h).into(),
        size: LogicalSize::new(content_w, content_h).into(),
    };
    (chrome_rect, content_rect)
}

/// Splits a logical `content_rect` into `(left_rect, right_rect)` with a 4px center divider gap:
/// - Left pane: `(cx, cy, cw / 2 - 2, ch)`
/// - Right pane: `(cx + cw / 2 + 2, cy, cw - cw / 2 - 2, ch)`
pub fn compute_split_content_rects(content_rect: Rect) -> (Rect, Rect) {
    let pos = content_rect.position.to_logical::<f64>(1.0);
    let size = content_rect.size.to_logical::<f64>(1.0);
    let cx = pos.x;
    let cy = pos.y;
    let cw = size.width.max(0.0);
    let ch = size.height.max(0.0);

    let half = cw / 2.0;
    let left_w = (half - 2.0).max(0.0);
    let right_x = cx + half + 2.0;
    let right_w = (cw - half - 2.0).max(0.0);

    let left = Rect {
        position: LogicalPosition::new(cx, cy).into(),
        size: LogicalSize::new(left_w, ch).into(),
    };
    let right = Rect {
        position: LogicalPosition::new(right_x, cy).into(),
        size: LogicalSize::new(right_w, ch).into(),
    };
    (left, right)
}

/// Computes `(chrome_rect, content_rect)` in logical pixels, collapsing Top Chrome when `html5_fullscreen` is `true`.
pub fn compute_layout_rects_with_fullscreen(
    window_width: f64,
    window_height: f64,
    drawer_open: bool,
    drawer_height: u32,
    find_bar_open: bool,
    html5_fullscreen: bool,
) -> (Rect, Rect) {
    compute_v5_layout_rects(
        window_width,
        window_height,
        "horizontal",
        false,
        drawer_open,
        drawer_height,
        find_bar_open,
        html5_fullscreen,
    )
}

/// Places the Chrome WebView child HWND at the bottom of the window's child z-order on Windows
/// so Content WebViews render cleanly on top of the full-window vertical-sidebar Chrome WebView.
#[cfg(target_os = "windows")]
pub fn send_chrome_webview_to_bottom(chrome_webview: &WebView, window: &Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetParent, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    let top_hwnd = HWND(window.hwnd() as *mut core::ffi::c_void);
    let controller = chrome_webview.controller();
    let mut ctrl_parent = HWND::default();
    if unsafe { controller.ParentWindow(&mut ctrl_parent) }.is_ok()
        && !ctrl_parent.0.is_null()
        && ctrl_parent != top_hwnd
        && unsafe { GetParent(ctrl_parent) } == Ok(top_hwnd)
    {
        let _ = unsafe {
            SetWindowPos(
                ctrl_parent,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }
}

#[cfg(not(target_os = "windows"))]
pub fn send_chrome_webview_to_bottom(_chrome_webview: &WebView, _window: &Window) {}

/// Computes `(chrome_rect, content_rect)` in logical pixels for the 2-layer WebView layout.
#[allow(dead_code)]
pub fn compute_layout_rects(
    window_width: f64,
    window_height: f64,
    find_bar_open: bool,
    drawer_open: bool,
    drawer_height: u32,
) -> (Rect, Rect) {
    compute_layout_rects_with_fullscreen(
        window_width,
        window_height,
        drawer_open,
        drawer_height,
        find_bar_open,
        false,
    )
}

/// Returns `true` when a `SourceChanged` transition points to a new document URL.
pub fn should_reset_state_on_source_change(
    old_url: &str,
    new_url: &str,
    is_new_document: bool,
) -> bool {
    is_new_document && old_url != new_url
}

fn apply_source_url_change(tab: &mut Tab, url: &str, is_new_document: bool) -> bool {
    let changed = tab.url != url;
    if should_reset_state_on_source_change(&tab.url, url, is_new_document) {
        tab.is_translated.store(false, Ordering::Relaxed);
        tab.detected_media.clear();
        tab.hls_enrichment_requested.clear();
        tab.extension_tokens.clear();
    }
    if changed {
        tab.set_url(url);
    }
    changed
}

fn sync_webview_history_flags(tab: &mut Tab) {
    #[cfg(target_os = "windows")]
    {
        let core = tab.webview.webview();
        let mut can_back = BOOL::default();
        let mut can_fwd = BOOL::default();
        if unsafe { core.CanGoBack(&mut can_back) }.is_ok() {
            tab.can_go_back = can_back.as_bool();
        }
        if unsafe { core.CanGoForward(&mut can_fwd) }.is_ok() {
            tab.can_go_forward = can_fwd.as_bool();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        tab.sync_history_flags();
    }
}

/// Profile and layout configuration passed when constructing a [`TabManager`] for a browser window.
#[derive(Debug, Clone)]
pub struct TabManagerProfileConfig {
    pub profile_id: String,
    pub profile_name: String,
    pub profile_color: String,
    pub profile_data_dir: Option<PathBuf>,
    pub fingerprint: Option<fingerprint_core::FingerprintProfile>,
    pub browser_args: String,
    pub tab_layout: String,
    pub sidebar_collapsed: bool,
}

impl Default for TabManagerProfileConfig {
    fn default() -> Self {
        Self {
            profile_id: storage::DEFAULT_PROFILE_ID.to_string(),
            profile_name: "Default".to_string(),
            profile_color: storage::DEFAULT_PROFILE_COLOR.to_string(),
            profile_data_dir: None,
            fingerprint: None,
            browser_args: String::new(),
            tab_layout: storage::DEFAULT_TAB_LAYOUT.to_string(),
            sidebar_collapsed: false,
        }
    }
}

/// RAII guard that temporarily sets `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` around
/// `WebViewBuilder` creation and restores the previous environment variable on drop.
struct ScopedBrowserArgsEnv {
    prev: Option<std::ffi::OsString>,
    active: bool,
}

impl ScopedBrowserArgsEnv {
    fn enter(args: &str) -> Self {
        let trimmed = args.trim();
        if trimmed.is_empty() {
            return Self {
                prev: None,
                active: false,
            };
        }
        let prev = std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
        // SAFETY: Called only on the main UI event-loop thread around WebView2 creation.
        unsafe {
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", trimmed);
        }
        Self { prev, active: true }
    }
}

impl Drop for ScopedBrowserArgsEnv {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        // SAFETY: Restores the previous environment value on the main UI thread.
        unsafe {
            match self.prev.take() {
                Some(v) => std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", v),
                None => std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"),
            }
        }
    }
}

/// Manages the lifecycle, visibility, and bounds of all Content WebView tabs.
pub struct TabManager {
    window_id: WindowId,
    is_incognito: bool,
    #[allow(dead_code)]
    profile_id: String,
    #[allow(dead_code)]
    profile_name: String,
    #[allow(dead_code)]
    profile_color: String,
    fingerprint: Option<fingerprint_core::FingerprintProfile>,
    browser_args: String,
    tab_layout: String,
    sidebar_collapsed: bool,
    split_tab_id: Option<u64>,
    tabs: HashMap<u64, Tab>,
    tab_order: Vec<u64>,
    closed_tabs: ClosedTabStack,
    active_tab_id: u64,
    next_tab_id: u64,
    window_size: LogicalSize<f64>,
    find_bar_open: bool,
    drawer_open: bool,
    drawer_height: u32,
    html5_fullscreen_active: Arc<AtomicBool>,
    proxy: EventLoopProxy<UserEvent>,
    adblock_engine: Arc<AdblockEngine>,
    web_context: WebContext,
    default_unlock_copy: bool,
}

impl TabManager {
    /// Initializes `TabManager` from restored `initial_tabs` or one initial visible tab.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        window: &Window,
        window_size: LogicalSize<f64>,
        proxy: EventLoopProxy<UserEvent>,
        adblock_engine: Arc<AdblockEngine>,
        is_incognito: bool,
        initial_url: Option<&str>,
        initial_tabs: &[SessionTab],
        default_unlock_copy: bool,
        profile_cfg: TabManagerProfileConfig,
    ) -> wry::Result<Self> {
        let web_context = if is_incognito {
            WebContext::new(None)
        } else {
            let profile_dir = profile_cfg
                .profile_data_dir
                .unwrap_or_else(default_webview_profile_dir);
            let _ = std::fs::create_dir_all(&profile_dir);
            WebContext::new(Some(profile_dir))
        };
        let mut manager = Self {
            window_id: window.id(),
            is_incognito,
            profile_id: profile_cfg.profile_id,
            profile_name: profile_cfg.profile_name,
            profile_color: profile_cfg.profile_color,
            fingerprint: profile_cfg.fingerprint,
            browser_args: profile_cfg.browser_args,
            tab_layout: profile_cfg.tab_layout,
            sidebar_collapsed: profile_cfg.sidebar_collapsed,
            split_tab_id: None,
            tabs: HashMap::new(),
            tab_order: Vec::new(),
            closed_tabs: ClosedTabStack::default(),
            active_tab_id: 0,
            next_tab_id: 1,
            window_size,
            find_bar_open: false,
            drawer_open: false,
            drawer_height: 0,
            html5_fullscreen_active: Arc::new(AtomicBool::new(false)),
            proxy,
            adblock_engine,
            web_context,
            default_unlock_copy,
        };

        let restorable: Vec<&SessionTab> = if is_incognito {
            Vec::new()
        } else {
            initial_tabs
                .iter()
                .filter(|t| is_restorable_session_url(&t.url))
                .take(MAX_SESSION_TABS)
                .collect()
        };

        if restorable.is_empty() {
            let first_id = manager.create_tab(window, initial_url)?;
            manager.active_tab_id = first_id;
            return Ok(manager);
        }

        let mut preferred_active_id = None;
        for st in restorable {
            let tid = manager.create_tab(window, Some(&st.url))?;
            if let Some(tab) = manager.tabs.get_mut(&tid) {
                let title = st.title.trim();
                if !title.is_empty() {
                    tab.title = title.to_string();
                }
                tab.is_pinned = st.pinned;
            }
            if st.is_active && preferred_active_id.is_none() {
                preferred_active_id = Some(tid);
            }
        }

        let pinned_map: HashMap<u64, bool> = manager
            .tabs
            .iter()
            .map(|(&id, t)| (id, t.is_pinned))
            .collect();
        reorder_tabs_for_pins(&mut manager.tab_order, |id| {
            pinned_map.get(&id).copied().unwrap_or(false)
        });

        if let Some(target_id) = preferred_active_id.or_else(|| manager.tab_order.first().copied())
        {
            manager.switch_tab(target_id);
        }

        Ok(manager)
    }

    /// Exports non-incognito HTTP(S) open tabs in tab-bar order for session persistence.
    pub fn export_session_tabs(&self) -> Vec<SessionTab> {
        if self.is_incognito {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &id in &self.tab_order {
            if out.len() >= MAX_SESSION_TABS {
                break;
            }
            let Some(tab) = self.tabs.get(&id) else {
                continue;
            };
            if !is_restorable_session_url(&tab.url) {
                continue;
            }
            out.push(SessionTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                pinned: tab.is_pinned,
                is_active: id == self.active_tab_id,
            });
        }
        out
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

    pub fn html5_fullscreen_active(&self) -> bool {
        self.html5_fullscreen_active.load(Ordering::Relaxed)
    }

    pub fn set_html5_fullscreen(&mut self, tab_id: u64, active: bool) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.is_html5_fullscreen = active;
        }
        let active_fs = self
            .tabs
            .get(&self.active_tab_id)
            .is_some_and(|t| t.is_html5_fullscreen);
        self.html5_fullscreen_active
            .store(active_fs, Ordering::Relaxed);
    }

    pub fn exit_active_html5_fullscreen(&mut self) {
        let active_id = self.active_tab_id;
        if let Some(tab) = self.tabs.get_mut(&active_id)
            && tab.is_html5_fullscreen
        {
            tab.is_html5_fullscreen = false;
            let _ = tab
                .webview
                .evaluate_script("if (document.fullscreenElement) { document.exitFullscreen().catch(() => {}); }");
        }
        self.html5_fullscreen_active.store(false, Ordering::Relaxed);
    }

    pub fn chrome_rect(&self) -> Rect {
        compute_v5_layout_rects(
            self.window_size.width,
            self.window_size.height,
            &self.tab_layout,
            self.sidebar_collapsed,
            self.drawer_open,
            self.drawer_height,
            self.find_bar_open,
            self.html5_fullscreen_active(),
        )
        .0
    }

    pub fn content_rect(&self) -> Rect {
        compute_v5_layout_rects(
            self.window_size.width,
            self.window_size.height,
            &self.tab_layout,
            self.sidebar_collapsed,
            self.drawer_open,
            self.drawer_height,
            self.find_bar_open,
            self.html5_fullscreen_active(),
        )
        .1
    }

    #[allow(dead_code)]
    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    #[allow(dead_code)]
    pub fn profile_name(&self) -> &str {
        &self.profile_name
    }

    #[allow(dead_code)]
    pub fn profile_color(&self) -> &str {
        &self.profile_color
    }

    pub fn tab_layout(&self) -> &str {
        &self.tab_layout
    }

    pub fn set_tab_layout(&mut self, layout: &str) {
        let normalized = if layout.trim().eq_ignore_ascii_case("horizontal") {
            "horizontal"
        } else {
            "vertical"
        };
        if self.tab_layout != normalized {
            self.tab_layout = normalized.to_string();
        }
        self.sync_visible_tab_bounds();
    }

    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    pub fn set_sidebar_collapsed(&mut self, collapsed: bool) {
        self.sidebar_collapsed = collapsed;
        self.sync_visible_tab_bounds();
    }

    pub fn split_tab_id(&self) -> Option<u64> {
        self.split_tab_id
    }

    pub fn set_split_tab(&mut self, tab_id: Option<u64>) -> bool {
        match tab_id {
            None => {
                self.clear_split();
                true
            }
            Some(sid) => {
                if sid == self.active_tab_id || !self.tabs.contains_key(&sid) {
                    return false;
                }
                self.split_tab_id = Some(sid);
                self.sync_visible_tab_bounds();
                true
            }
        }
    }

    pub fn clear_split(&mut self) {
        if self.split_tab_id.take().is_some() {
            self.sync_visible_tab_bounds();
        }
    }

    pub fn toggle_split_view(
        &mut self,
        window: &Window,
        tab_id: Option<u64>,
    ) -> wry::Result<Option<u64>> {
        if let Some(sid) = tab_id {
            if self.split_tab_id == Some(sid) {
                self.clear_split();
                return Ok(None);
            }
            if sid != self.active_tab_id && self.tabs.contains_key(&sid) {
                self.set_split_tab(Some(sid));
            }
            return Ok(self.split_tab_id);
        }

        if self.split_tab_id.is_some() {
            self.clear_split();
            return Ok(None);
        }

        if let Some(other_id) = self
            .tab_order
            .iter()
            .copied()
            .find(|&id| id != self.active_tab_id && self.tabs.contains_key(&id))
        {
            self.set_split_tab(Some(other_id));
            return Ok(self.split_tab_id);
        }

        // Only 1 tab open: create a companion tab and keep the original tab on the left.
        let orig_active = self.active_tab_id;
        let new_id = self.create_tab(window, None)?;
        self.active_tab_id = orig_active;
        self.split_tab_id = Some(new_id);
        self.sync_visible_tab_bounds();
        Ok(self.split_tab_id)
    }

    /// Synchronizes bounds and visibility for the active tab (and split tab if Split View is active).
    pub fn sync_visible_tab_bounds(&mut self) {
        let content_rect = self.content_rect();
        let active_id = self.active_tab_id;
        let is_fs = self.html5_fullscreen_active();

        let valid_split = if is_fs {
            None
        } else {
            self.split_tab_id
                .filter(|&sid| sid != active_id && self.tabs.contains_key(&sid))
        };
        if !is_fs && self.split_tab_id.is_some() && valid_split.is_none() {
            self.split_tab_id = None;
        }

        if let Some(split_id) = valid_split {
            let (left_rect, right_rect) = compute_split_content_rects(content_rect);
            for (&id, tab) in &self.tabs {
                if id == active_id {
                    let _ = tab.webview.set_bounds(left_rect);
                    let _ = tab.webview.set_visible(true);
                } else if id == split_id {
                    let _ = tab.webview.set_bounds(right_rect);
                    let _ = tab.webview.set_visible(true);
                } else {
                    let _ = tab.webview.set_visible(false);
                }
            }
        } else {
            for (&id, tab) in &self.tabs {
                if id == active_id {
                    let _ = tab.webview.set_bounds(content_rect);
                    let _ = tab.webview.set_visible(true);
                } else {
                    let _ = tab.webview.set_visible(false);
                }
            }
        }
    }

    /// Creates a new tab, hides the previously active tab, and makes the new tab active.
    pub fn create_tab(&mut self, window: &Window, url: Option<&str>) -> wry::Result<u64> {
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        let target_url = url
            .map(str::trim)
            .filter(|s| !s.is_empty() && is_allowed_navigation_url(s))
            .unwrap_or(DEFAULT_NEW_TAB_URL)
            .to_string();

        if let Some(prev) = self.tabs.get_mut(&self.active_tab_id) {
            if prev.is_html5_fullscreen {
                prev.is_html5_fullscreen = false;
                let _ = prev.webview.evaluate_script(
                    "if (document.fullscreenElement) { document.exitFullscreen().catch(() => {}); }",
                );
            }
            let _ = prev.webview.set_visible(false);
        }
        self.html5_fullscreen_active.store(false, Ordering::Relaxed);

        let bounds = self.content_rect();
        let window_id = self.window_id;
        let proxy_load = self.proxy.clone();
        let proxy_title = self.proxy.clone();
        let proxy_nav = self.proxy.clone();
        let proxy_new_win = self.proxy.clone();
        let proxy_ipc = self.proxy.clone();

        let builder = if self.is_incognito {
            WebViewBuilder::new().with_incognito(true)
        } else {
            WebViewBuilder::new_with_web_context(&mut self.web_context)
        };

        let mut builder = builder
            .with_url(&target_url)
            .with_bounds(bounds)
            .with_visible(true)
            .with_autoplay(true)
            .with_initialization_script(CONTENT_FIND_IN_PAGE_INIT_JS)
            .with_initialization_script(CONTENT_MEDIA_HOOK_INIT_JS)
            .with_initialization_script(CONTENT_TRANSLATE_INIT_JS);

        if let Some(ref fp) = self.fingerprint {
            let fp_script = fingerprint_core::build_init_script(fp);
            builder = builder.with_initialization_script(&fp_script);
        }

        let builder = builder
            .with_ipc_handler(move |request| {
                let source_url = request.uri().to_string();
                if let Ok(msg) = serde_json::from_str::<ContentIpcMessage>(request.body()) {
                    let _ = proxy_ipc.send_event(UserEvent::ContentIpc {
                        window_id,
                        tab_id,
                        source_url,
                        msg,
                    });
                }
            })
            .with_on_page_load_handler(move |event, loaded_url| match event {
                PageLoadEvent::Started => {
                    let _ = proxy_load.send_event(UserEvent::PageLoadStarted {
                        window_id,
                        tab_id,
                        url: loaded_url,
                    });
                }
                PageLoadEvent::Finished => {
                    let _ = proxy_load.send_event(UserEvent::PageLoadFinished {
                        window_id,
                        tab_id,
                        url: loaded_url,
                    });
                }
            })
            .with_document_title_changed_handler(move |title| {
                let _ = proxy_title.send_event(UserEvent::TitleChanged {
                    window_id,
                    tab_id,
                    title,
                });
            })
            .with_navigation_handler(move |nav_url| {
                if is_magnet_uri(&nav_url) {
                    let _ = proxy_nav.send_event(UserEvent::MagnetLinkRequested {
                        window_id,
                        uri: nav_url,
                    });
                    return false;
                }
                if is_allowed_navigation_url(&nav_url) {
                    let _ = proxy_nav.send_event(UserEvent::NavigationRequested {
                        window_id,
                        tab_id,
                        url: nav_url,
                    });
                    true
                } else {
                    false
                }
            })
            .with_new_window_req_handler(move |popup_url, features| {
                if is_magnet_uri(&popup_url) {
                    let _ = proxy_new_win.send_event(UserEvent::MagnetLinkRequested {
                        window_id,
                        uri: popup_url,
                    });
                    return NewWindowResponse::Deny;
                }
                let is_http = url::Url::parse(popup_url.trim())
                    .is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
                if !is_http {
                    return NewWindowResponse::Deny;
                }
                if features.size.is_some() {
                    return NewWindowResponse::Allow;
                }
                let _ = proxy_new_win.send_event(UserEvent::OpenUrlInNewTab {
                    window_id,
                    url: popup_url,
                });
                NewWindowResponse::Deny
            });

        let webview = {
            let _env_guard = ScopedBrowserArgsEnv::enter(&self.browser_args);
            builder.build_as_child(window)?
        };

        if let Some(ref fp) = self.fingerprint {
            crate::profile_manager::apply_cdp_fingerprint(&webview, fp);
        }

        let shared_url = Arc::new(RwLock::new(target_url.clone()));
        if let Err(err) = attach_adblock_interceptor(
            &webview,
            window_id,
            tab_id,
            Arc::clone(&shared_url),
            Arc::clone(&self.adblock_engine),
            self.proxy.clone(),
        ) {
            eprintln!("Warning: failed to attach adblock interceptor for tab {tab_id}: {err}");
        }

        if let Err(err) =
            crate::download_manager::attach_download_handler(&webview, window_id, self.proxy.clone())
        {
            eprintln!("Warning: failed to attach download handler for tab {tab_id}: {err}");
        }

        if let Err(err) = attach_media_sniffer(
            &webview,
            window_id,
            tab_id,
            Arc::clone(&shared_url),
            self.proxy.clone(),
        ) {
            eprintln!("Warning: failed to attach media sniffer for tab {tab_id}: {err}");
        }

        #[cfg(target_os = "windows")]
        if let Err(err) = attach_accelerator_key_handler(
            &webview,
            window_id,
            self.proxy.clone(),
            Arc::clone(&self.html5_fullscreen_active),
        ) {
            eprintln!("Warning: failed to attach accelerator key handler for tab {tab_id}: {err}");
        }

        #[cfg(target_os = "windows")]
        if let Err(err) = attach_fullscreen_handler(&webview, window_id, tab_id, self.proxy.clone()) {
            eprintln!("Warning: failed to attach fullscreen handler for tab {tab_id}: {err}");
        }

        #[cfg(target_os = "windows")]
        if let Err(err) =
            attach_navigation_state_handlers(&webview, window_id, tab_id, self.proxy.clone())
        {
            eprintln!(
                "Warning: failed to attach navigation state handlers for tab {tab_id}: {err}"
            );
        }

        let is_translated = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "windows")]
        if let Err(err) = attach_context_menu(
            &webview,
            window_id,
            tab_id,
            self.proxy.clone(),
            Arc::clone(&is_translated),
        ) {
            eprintln!("Warning: failed to attach context menu hook for tab {tab_id}: {err}");
        }

        let tab = Tab {
            id: tab_id,
            title: "New Tab".to_string(),
            url: target_url.clone(),
            is_loading: true,
            can_go_back: false,
            can_go_forward: false,
            blocked_count: 0,
            zoom_factor: 1.0,
            is_pinned: false,
            is_muted: false,
            unlock_copy: self.default_unlock_copy,
            is_translated,
            is_html5_fullscreen: false,
            detected_media: Vec::new(),
            webview,
            shared_url,
            hls_enrichment_requested: HashSet::new(),
            extension_tokens: HashMap::new(),
            history_stack: vec![target_url],
            history_index: 0,
            pending_history_move: None,
        };

        self.tabs.insert(tab_id, tab);
        self.tab_order.push(tab_id);
        self.active_tab_id = tab_id;
        self.sync_visible_tab_bounds();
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

        if let Some(prev) = self.tabs.get_mut(&self.active_tab_id) {
            if prev.is_html5_fullscreen {
                prev.is_html5_fullscreen = false;
                let _ = prev.webview.evaluate_script(
                    "if (document.fullscreenElement) { document.exitFullscreen().catch(() => {}); }",
                );
            }
        }

        if self.split_tab_id == Some(tab_id) {
            self.split_tab_id = None;
        }

        self.active_tab_id = tab_id;
        let next_fs = self
            .tabs
            .get(&tab_id)
            .is_some_and(|t| t.is_html5_fullscreen);
        self.html5_fullscreen_active
            .store(next_fs, Ordering::Relaxed);

        self.sync_visible_tab_bounds();
        true
    }

    /// Closes `tab_id`. If it was the last tab, opens a fresh default tab so at least one remains.
    pub fn close_tab(&mut self, window: &Window, tab_id: u64) -> wry::Result<()> {
        let Some(pos) = self.tab_order.iter().position(|&id| id == tab_id) else {
            return Ok(());
        };

        self.tab_order.remove(pos);
        if let Some(removed) = self.tabs.remove(&tab_id) {
            self.closed_tabs.push(removed.url, removed.title);
        }
        if self.split_tab_id == Some(tab_id) {
            self.split_tab_id = None;
        }

        if self.tab_order.is_empty() {
            self.html5_fullscreen_active.store(false, Ordering::Relaxed);
            self.create_tab(window, None)?;
            return Ok(());
        }

        if self.active_tab_id == tab_id {
            let next_idx = pos.min(self.tab_order.len() - 1);
            let next_id = self.tab_order[next_idx];
            self.active_tab_id = next_id;
            let next_fs = self
                .tabs
                .get(&next_id)
                .is_some_and(|t| t.is_html5_fullscreen);
            self.html5_fullscreen_active
                .store(next_fs, Ordering::Relaxed);
        }

        self.sync_visible_tab_bounds();
        Ok(())
    }

    /// Closes the currently active tab unless it is pinned (`Ctrl+W` protection).
    pub fn close_active_tab(&mut self, window: &Window) -> wry::Result<()> {
        let active_id = self.active_tab_id;
        if self.tabs.get(&active_id).is_some_and(|t| t.is_pinned) {
            return Ok(());
        }
        self.close_tab(window, active_id)
    }

    /// Pops the most recently closed HTTP(S) tab and reopens it.
    pub fn reopen_closed_tab(&mut self, window: &Window) -> wry::Result<Option<u64>> {
        let Some(entry) = self.closed_tabs.pop() else {
            return Ok(None);
        };
        let tab_id = self.create_tab(window, Some(&entry.url))?;
        Ok(Some(tab_id))
    }

    /// Switches to the tab at relative `delta` (`+1` next, `-1` previous) with wrap-around.
    pub fn switch_tab_relative(&mut self, delta: isize) -> bool {
        let Some(target_id) =
            compute_relative_tab_id(&self.tab_order, self.active_tab_id, delta)
        else {
            return false;
        };
        self.switch_tab(target_id)
    }

    /// Switches to the tab at 0-based `idx` if present.
    pub fn select_tab_by_index(&mut self, idx: usize) -> bool {
        let Some(target_id) = compute_tab_id_at_index(&self.tab_order, idx) else {
            return false;
        };
        self.switch_tab(target_id)
    }

    /// Switches to the last tab in `tab_order`.
    pub fn select_last_tab(&mut self) -> bool {
        let Some(&target_id) = self.tab_order.last() else {
            return false;
        };
        self.switch_tab(target_id)
    }

    /// Updates stored window/drawer dimensions and resizes the active (and split) Content WebView(s).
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
        self.sync_visible_tab_bounds();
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

    pub fn find_bar_open(&self) -> bool {
        self.find_bar_open
    }

    /// Updates `find_bar_open` and resizes the active (and split) Content WebView(s) to match the new Chrome height.
    pub fn set_find_bar_open(&mut self, open: bool) {
        if self.find_bar_open == open {
            return;
        }
        self.find_bar_open = open;
        self.sync_visible_tab_bounds();
    }

    /// Steps or resets zoom on the active tab via `wry::WebView::zoom`.
    pub fn set_zoom(&mut self, direction: ZoomDirection) -> wry::Result<f64> {
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Ok(1.0);
        };
        let next = compute_next_zoom(tab.zoom_factor, direction);
        tab.zoom_factor = next;
        tab.webview.zoom(next)?;
        Ok(next)
    }

    /// Toggles `is_pinned` for `tab_id` and stably keeps pinned tabs grouped on the left.
    pub fn toggle_pin_tab(&mut self, tab_id: u64) -> bool {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return false;
        };
        tab.is_pinned = !tab.is_pinned;
        let pinned_map: HashMap<u64, bool> =
            self.tabs.iter().map(|(&id, t)| (id, t.is_pinned)).collect();
        reorder_tabs_for_pins(&mut self.tab_order, |id| {
            pinned_map.get(&id).copied().unwrap_or(false)
        });
        true
    }

    /// Toggles `is_muted` for `tab_id` via `ICoreWebView2_8::SetIsMuted`.
    pub fn toggle_mute_tab(&mut self, tab_id: u64) -> Result<bool, String> {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return Err("Tab not found".to_string());
        };
        let next_muted = !tab.is_muted;
        #[cfg(target_os = "windows")]
        {
            let core8: ICoreWebView2_8 = tab
                .webview
                .webview()
                .cast()
                .map_err(|e| format!("ICoreWebView2_8 cast failed: {e}"))?;
            unsafe {
                core8
                    .SetIsMuted(next_muted)
                    .map_err(|e| format!("SetIsMuted failed: {e}"))?;
            }
        }
        tab.is_muted = next_muted;
        Ok(next_muted)
    }

    /// Executes Find-in-Page highlight/scroll in the active Content WebView.
    pub fn find_in_page_active(&self, query: &str, direction: FindDirection) -> wry::Result<()> {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Ok(());
        };
        let q_json = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
        let backward = matches!(direction, FindDirection::Prev);
        let script = format!(
            "if (typeof window.__browserRustFind === 'function') {{ window.__browserRustFind({q_json}, {backward}); }}"
        );
        tab.webview.evaluate_script(&script)
    }

    /// Clears Find-in-Page highlights in the active Content WebView.
    pub fn clear_find_active(&self) -> wry::Result<()> {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Ok(());
        };
        tab.webview.evaluate_script(
            "if (typeof window.__browserRustClearFind === 'function') { window.__browserRustClearFind(); }",
        )
    }

    /// Navigates the active tab to `url` (allowing only `http:`, `https:`, and `about:blank`).
    pub fn navigate_active(&mut self, url: &str) -> wry::Result<()> {
        if !is_allowed_navigation_url(url) {
            return Ok(());
        }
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
            if tab.history_index > 0 {
                tab.history_index -= 1;
            }
            tab.pending_history_move = Some(HistoryDirection::Back);
            #[cfg(target_os = "windows")]
            {
                let _ = unsafe { tab.webview.webview().GoBack() };
            }
            #[cfg(not(target_os = "windows"))]
            {
                tab.webview.evaluate_script("window.history.back();")?;
            }
            sync_webview_history_flags(tab);
        }
        Ok(())
    }

    /// Navigates the active tab forward in history if possible.
    pub fn go_forward(&mut self) -> wry::Result<()> {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id)
            && tab.can_go_forward
        {
            if tab.history_index + 1 < tab.history_stack.len() {
                tab.history_index += 1;
            }
            tab.pending_history_move = Some(HistoryDirection::Forward);
            #[cfg(target_os = "windows")]
            {
                let _ = unsafe { tab.webview.webview().GoForward() };
            }
            #[cfg(not(target_os = "windows"))]
            {
                tab.webview.evaluate_script("window.history.forward();")?;
            }
            sync_webview_history_flags(tab);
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

    /// Hard-reloads the active tab bypassing cache.
    pub fn hard_reload_active(&mut self) -> wry::Result<()> {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            tab.is_loading = true;
            tab.blocked_count = 0;
            tab.webview.evaluate_script("window.location.reload(true);")?;
        }
        Ok(())
    }

    /// Opens WebView2 DevTools for the active tab.
    pub fn open_devtools_active(&self) {
        if let Some(tab) = self.tabs.get(&self.active_tab_id) {
            tab.webview.open_devtools();
        }
    }

    pub fn on_page_load_started(&mut self, tab_id: u64, url: String) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.is_loading = true;
            tab.blocked_count = 0;
            tab.is_translated.store(false, Ordering::Relaxed);
            tab.detected_media.clear();
            tab.hls_enrichment_requested.clear();
            tab.extension_tokens.clear();
            if !url.is_empty() {
                tab.set_url(&url);
            }
        }
    }

    pub fn on_page_load_finished(&mut self, tab_id: u64, url: String) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.is_loading = false;
            tab.record_committed_url(&url);
            sync_webview_history_flags(tab);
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

    /// Updates tab URL and Back/Forward state on WebView2 `SourceChanged` (including SPA `pushState`).
    /// Returns `true` if `tab.url` changed.
    pub fn on_source_changed(
        &mut self,
        tab_id: u64,
        url: String,
        is_new_document: bool,
        can_go_back: bool,
        can_go_forward: bool,
    ) -> bool {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return false;
        };
        tab.can_go_back = can_go_back;
        tab.can_go_forward = can_go_forward;
        if url.is_empty() || !is_allowed_navigation_url(&url) {
            return false;
        }
        let changed = apply_source_url_change(tab, &url, is_new_document);
        changed
    }

    /// Updates Back/Forward state on WebView2 `HistoryChanged`.
    pub fn on_history_changed(&mut self, tab_id: u64, can_go_back: bool, can_go_forward: bool) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.can_go_back = can_go_back;
            tab.can_go_forward = can_go_forward;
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

    /// Injects matching enabled extensions' CSS and JS (with capability-bound storage bridge) into `tab_id`.
    pub fn inject_extensions(
        &mut self,
        tab_id: u64,
        url: &str,
        ext_manager: &extensions::ExtensionManager,
    ) {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        tab.extension_tokens.clear();
        let payloads = ext_manager.matching_payloads_for_url(url);
        for payload in payloads {
            for css in &payload.css {
                let script = extensions::build_css_injection_script(&payload.extension_id, css);
                let _ = tab.webview.evaluate_script(&script);
            }
            if !payload.js.is_empty() {
                let token = crate::ai_manager::generate_request_nonce();
                tab.extension_tokens
                    .insert(token.clone(), payload.extension_id.clone());
                for js in &payload.js {
                    let script =
                        extensions::build_storage_bridge_script(&payload.extension_id, &token, js);
                    let _ = tab.webview.evaluate_script(&script);
                }
            }
        }
    }

    /// Verifies that `token` was minted by Rust for `(tab_id, extension_id)`.
    pub fn verify_extension_token(&self, tab_id: u64, extension_id: &str, token: &str) -> bool {
        if token.trim().is_empty() {
            return false;
        }
        self.tabs
            .get(&tab_id)
            .and_then(|t| t.extension_tokens.get(token))
            .is_some_and(|bound_ext| bound_ext == extension_id)
    }

    /// Resolves a pending `browser.storage.local` / `GM_*` Promise in `tab_id`.
    pub fn resolve_extension_storage_callback(
        &self,
        tab_id: u64,
        request_id: &str,
        result: &serde_json::Value,
    ) {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let req_id_json = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_string());
        let result_json = serde_json::to_string(result).unwrap_or_else(|_| "null".to_string());
        let script = format!(
            r#"(() => {{
  const id = {req_id_json};
  const callbacks = window.__browserRustExtCallbacks;
  if (callbacks && Object.prototype.hasOwnProperty.call(callbacks, id)) {{
    const cb = callbacks[id];
    delete callbacks[id];
    if (typeof cb === 'function') {{
      cb({result_json});
    }}
  }}
}})();"#
        );
        let _ = tab.webview.evaluate_script(&script);
    }

    /// Records a detected media item for `tab_id` (validating HTTP(S) URL and deduplicating).
    /// Returns `(changed, Option<(hls_url, referer)>)` when HLS master playlist enrichment should run.
    pub fn record_detected_media(
        &mut self,
        tab_id: u64,
        item: MediaItem,
        allow_hls_enrichment: bool,
    ) -> (bool, Option<(String, String)>) {
        const MAX_HLS_ENRICHMENTS_PER_TAB: usize = 10;
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return (false, None);
        };
        let fallback_ref = tab.url.clone();
        let Some(normalized) = normalize_media_item(item, &fallback_ref) else {
            return (false, None);
        };
        let mut hls_to_enrich = None;
        if allow_hls_enrichment
            && normalized.kind == MediaKind::Hls
            && normalized.variants.is_empty()
            && tab.hls_enrichment_requested.len() < MAX_HLS_ENRICHMENTS_PER_TAB
        {
            let key = normalize_media_url(&normalized.url);
            if tab.hls_enrichment_requested.insert(key) {
                hls_to_enrich = Some((normalized.url.clone(), normalized.referer.clone()));
            }
        }
        let changed = upsert_media_item(&mut tab.detected_media, normalized);
        (changed, hls_to_enrich)
    }

    /// Attaches parsed HLS Master Playlist variants to an existing sniffed HLS item in `tab_id`.
    pub fn apply_hls_variants(
        &mut self,
        tab_id: u64,
        url: &str,
        variants: Vec<HlsVariant>,
    ) -> bool {
        if variants.is_empty() {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return false;
        };
        let target_key = normalize_media_url(url);
        if let Some(existing) = tab
            .detected_media
            .iter_mut()
            .find(|m| normalize_media_url(&m.url) == target_key)
        {
            existing.variants = variants;
            return true;
        }
        false
    }

    /// Returns `(active_tab_id, detected_media)` for the currently active tab.
    pub fn active_tab_media(&self) -> (u64, Vec<MediaItem>) {
        let items = self
            .tabs
            .get(&self.active_tab_id)
            .map(|t| t.detected_media.clone())
            .unwrap_or_default();
        (self.active_tab_id, items)
    }

    /// Triggers a DOM media scan inside the currently active Content WebView.
    pub fn scan_active_tab_dom_media(&self) -> wry::Result<()> {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Ok(());
        };
        tab.webview.evaluate_script(
            "if (typeof window.__browserRustScanMedia === 'function') { window.__browserRustScanMedia(); }",
        )
    }

    /// Updates whether newly created tabs enable Unlock Copy by default.
    pub fn set_default_unlock_copy(&mut self, enabled: bool) {
        self.default_unlock_copy = enabled;
    }

    /// Toggles `unlock_copy` for the active tab and returns the new state.
    pub fn toggle_unlock_copy_active(&mut self) -> Option<bool> {
        let tab = self.tabs.get_mut(&self.active_tab_id)?;
        tab.unlock_copy = !tab.unlock_copy;
        Some(tab.unlock_copy)
    }

    /// Injects the Unlock Copy enable or disable script into `tab_id`.
    pub fn inject_unlock_copy(&self, tab_id: u64) {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let script = build_unlock_copy_script(tab.unlock_copy);
        let _ = tab.webview.evaluate_script(&script);
    }

    /// Propagates the Floating Video Download Button setting into a specific tab's Content WebView.
    pub fn inject_floating_video_button(&self, tab_id: u64, enabled: bool) {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let script = build_floating_video_button_script(enabled);
        let _ = tab.webview.evaluate_script(&script);
    }

    /// Propagates the Floating Video Download Button setting to all tabs in this window.
    pub fn set_floating_video_button_all_tabs(&self, enabled: bool) {
        let script = build_floating_video_button_script(enabled);
        for tab in self.tabs.values() {
            let _ = tab.webview.evaluate_script(&script);
        }
    }

    /// Reads the current selection + bounding rect inside `tab_id` for floating popup translation.
    pub fn trigger_selection_translate(&self, tab_id: u64, request_id: &str) -> wry::Result<()> {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return Ok(());
        };
        tab.webview
            .evaluate_script(&build_selection_translate_trigger_script(request_id))
    }

    /// Renders the Shadow-DOM translation popup inside `tab_id`.
    pub fn show_selection_translation_popup(
        &self,
        tab_id: u64,
        translated_text: &str,
        rect_x: f64,
        rect_y: f64,
    ) -> wry::Result<()> {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return Ok(());
        };
        let script = build_selection_popup_script(translated_text, rect_x, rect_y);
        tab.webview.evaluate_script(&script)
    }

    /// Collects visible DOM text nodes in `tab_id` for full-page batch translation.
    pub fn trigger_page_translate(&self, tab_id: u64, request_id: &str) -> wry::Result<()> {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return Ok(());
        };
        let script = build_collect_page_text_nodes_script(request_id);
        tab.webview.evaluate_script(&script)
    }

    /// Applies batch-translated strings in-place to `tab_id` and marks it translated.
    pub fn apply_page_translation(
        &self,
        tab_id: u64,
        request_id: &str,
        translations: &[String],
    ) -> wry::Result<bool> {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return Ok(false);
        };
        let script = build_apply_page_translation_script(request_id, translations);
        tab.webview.evaluate_script(&script)?;
        tab.is_translated.store(true, Ordering::Relaxed);
        Ok(true)
    }

    /// Restores original text nodes in `tab_id` from `WeakMap` and clears its translated flag.
    pub fn restore_page_translation(&self, tab_id: u64) -> wry::Result<bool> {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return Ok(false);
        };
        tab.webview
            .evaluate_script(&build_restore_translation_script())?;
        tab.is_translated.store(false, Ordering::Relaxed);
        Ok(true)
    }

    /// Collects `{ title, url, text }` (capped at 12,000 chars) from the active Content WebView
    /// and posts `ContentIpcMessage::PageContextExtracted` tagged with the Rust-issued `request_id` nonce.
    pub fn extract_active_page_context(&self, request_id: &str) -> wry::Result<Option<u64>> {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Ok(None);
        };
        let req_id_json = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_string());
        let script = format!(
            r#"(() => {{
  const reqId = {req_id_json};
  const title = typeof document.title === 'string' ? document.title : '';
  const url = typeof location !== 'undefined' && typeof location.href === 'string' ? location.href : '';
  const rawText = (document.body && typeof document.body.innerText === 'string') ? document.body.innerText : '';
  const text = Array.from(rawText).slice(0, 12000).join('');
  if (window.ipc && typeof window.ipc.postMessage === 'function') {{
    window.ipc.postMessage(JSON.stringify({{
      type: 'PageContextExtracted',
      payload: {{
        request_id: reqId,
        title: title,
        url: url,
        text: text
      }}
    }}));
  }}
}})();"#
        );
        tab.webview.evaluate_script(&script)?;
        Ok(Some(tab.id))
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
                zoom_factor: t.zoom_factor,
                is_pinned: t.is_pinned,
                is_muted: t.is_muted,
                media_count: t.detected_media.len(),
                unlock_copy: t.unlock_copy,
                is_translated: t.is_translated.load(Ordering::Relaxed),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_rects_collapsed_drawer() {
        let (chrome, content) = compute_layout_rects(1280.0, 800.0, false, false, 360);
        assert_eq!(chrome.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(chrome.size, LogicalSize::new(1280.0, 76.0).into());
        assert_eq!(content.position, LogicalPosition::new(0.0, 76.0).into());
        assert_eq!(content.size, LogicalSize::new(1280.0, 724.0).into());
    }

    #[test]
    fn layout_rects_expanded_and_clamped_drawer() {
        let (chrome, content) = compute_layout_rects(1000.0, 600.0, false, true, 360);
        assert_eq!(chrome.size, LogicalSize::new(1000.0, 436.0).into());
        assert_eq!(content.position, LogicalPosition::new(0.0, 436.0).into());
        assert_eq!(content.size, LogicalSize::new(1000.0, 164.0).into());

        // Clamp when drawer_height exceeds available window height below chrome bar
        let (chrome_clamped, content_clamped) =
            compute_layout_rects(800.0, 300.0, false, true, 500);
        assert_eq!(chrome_clamped.size, LogicalSize::new(800.0, 300.0).into());
        assert_eq!(content_clamped.size, LogicalSize::new(800.0, 0.0).into());
    }

    #[test]
    fn layout_rects_with_find_bar_open() {
        let (chrome, content) = compute_layout_rects(1280.0, 800.0, true, false, 360);
        assert_eq!(chrome.size, LogicalSize::new(1280.0, 116.0).into());
        assert_eq!(content.position, LogicalPosition::new(0.0, 116.0).into());
        assert_eq!(content.size, LogicalSize::new(1280.0, 684.0).into());

        let (chrome_both, content_both) = compute_layout_rects(1280.0, 800.0, true, true, 360);
        assert_eq!(chrome_both.size, LogicalSize::new(1280.0, 476.0).into());
        assert_eq!(content_both.position, LogicalPosition::new(0.0, 476.0).into());
        assert_eq!(content_both.size, LogicalSize::new(1280.0, 324.0).into());
    }

    #[test]
    fn layout_rects_with_html5_fullscreen_fills_entire_viewport() {
        let (chrome, content) =
            compute_layout_rects_with_fullscreen(1920.0, 1080.0, true, 360, true, true);
        assert_eq!(chrome.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(chrome.size, LogicalSize::new(1920.0, 0.0).into());
        assert_eq!(content.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(content.size, LogicalSize::new(1920.0, 1080.0).into());

        // When HTML5 fullscreen exits, Top Chrome (76px) + Find Bar (40px) + Drawer (360px) restore.
        let (chrome_restored, content_restored) =
            compute_layout_rects_with_fullscreen(1920.0, 1080.0, true, 360, true, false);
        assert_eq!(chrome_restored.size, LogicalSize::new(1920.0, 476.0).into());
        assert_eq!(
            content_restored.position,
            LogicalPosition::new(0.0, 476.0).into()
        );
        assert_eq!(
            content_restored.size,
            LogicalSize::new(1920.0, 604.0).into()
        );

        // Negative dimensions clamp safely to 0.
        let (chrome_neg, content_neg) =
            compute_layout_rects_with_fullscreen(-100.0, -50.0, false, 0, false, true);
        assert_eq!(chrome_neg.size, LogicalSize::new(0.0, 0.0).into());
        assert_eq!(content_neg.size, LogicalSize::new(0.0, 0.0).into());
    }

    #[test]
    fn escape_passthrough_only_triggers_during_html5_fullscreen() {
        assert!(should_passthrough_escape(0x1B, false, false, false, true));
        assert!(!should_passthrough_escape(0x1B, false, false, false, false));
        assert!(!should_passthrough_escape(0x1B, true, false, false, true));
        assert!(!should_passthrough_escape(0x1B, false, true, false, true));
        assert!(!should_passthrough_escape(0x1B, false, false, true, true));
        assert!(!should_passthrough_escape(0x7A, false, false, false, true));
    }

    #[test]
    fn zoom_stepping_clamps_bounds_and_resets() {
        let mut z = 1.0;
        let expected_up = [1.1, 1.25, 1.5, 1.75, 2.0, 2.0];
        for expected in expected_up {
            z = compute_next_zoom(z, ZoomDirection::In);
            assert!((z - expected).abs() < 1e-6);
        }

        z = 1.0;
        let expected_down = [0.9, 0.8, 0.75, 0.67, 0.5, 0.5];
        for expected in expected_down {
            z = compute_next_zoom(z, ZoomDirection::Out);
            assert!((z - expected).abs() < 1e-6);
        }

        assert!((compute_next_zoom(1.75, ZoomDirection::Reset) - 1.0).abs() < 1e-6);
        assert!((compute_next_zoom(0.5, ZoomDirection::Reset) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pinned_tab_ordering_keeps_pinned_left_stably() {
        let mut order = vec![1, 2, 3, 4];
        let mut pinned = std::collections::HashSet::new();
        pinned.insert(3);
        reorder_tabs_for_pins(&mut order, |id| pinned.contains(&id));
        assert_eq!(order, vec![3, 1, 2, 4]);

        pinned.insert(2);
        reorder_tabs_for_pins(&mut order, |id| pinned.contains(&id));
        assert_eq!(order, vec![3, 2, 1, 4]);

        pinned.remove(&3);
        reorder_tabs_for_pins(&mut order, |id| pinned.contains(&id));
        assert_eq!(order, vec![2, 3, 1, 4]);
    }

    #[test]
    fn closed_tab_stack_pushes_http_only_lifo_and_caps_size() {
        let mut stack = ClosedTabStack::default();
        assert_eq!(stack.pop(), None);

        stack.push("about:blank".to_string(), "Blank".to_string());
        stack.push("file:///C:/test.html".to_string(), "Local".to_string());
        assert_eq!(stack.len(), 0);

        for i in 0..30 {
            stack.push(format!("https://example.com/{i}"), format!("Page {i}"));
        }
        assert_eq!(stack.len(), MAX_CLOSED_TABS);

        let newest = stack.pop().expect("pop newest");
        assert_eq!(newest.url, "https://example.com/29");
        assert_eq!(newest.title, "Page 29");

        // Drain remaining 24 entries; oldest surviving should be index 5.
        let mut last = None;
        while let Some(entry) = stack.pop() {
            last = Some(entry);
        }
        assert_eq!(
            last.expect("oldest surviving").url,
            "https://example.com/5"
        );
        assert_eq!(stack.pop(), None);
    }

    #[test]
    fn tab_index_and_relative_cycling_math() {
        let order = [10, 20, 30, 40];
        assert_eq!(compute_relative_tab_id(&order, 10, 1), Some(20));
        assert_eq!(compute_relative_tab_id(&order, 40, 1), Some(10));
        assert_eq!(compute_relative_tab_id(&order, 10, -1), Some(40));
        assert_eq!(compute_relative_tab_id(&order, 30, -1), Some(20));
        assert_eq!(compute_relative_tab_id(&[], 10, 1), None);

        assert_eq!(compute_tab_id_at_index(&order, 0), Some(10));
        assert_eq!(compute_tab_id_at_index(&order, 3), Some(40));
        assert_eq!(compute_tab_id_at_index(&order, 4), None);
    }

    #[test]
    fn navigation_url_allows_only_http_https_and_about_blank() {
        assert!(is_allowed_navigation_url("https://example.com/path?q=1"));
        assert!(is_allowed_navigation_url("http://localhost:8080/"));
        assert!(is_allowed_navigation_url("about:blank"));
        assert!(is_allowed_navigation_url("  about:blank  "));

        assert!(!is_allowed_navigation_url("file:///C:/Windows/System32/cmd.exe"));
        assert!(!is_allowed_navigation_url("javascript:alert(1)"));
        assert!(!is_allowed_navigation_url("data:text/html,<script>alert(1)</script>"));
        assert!(!is_allowed_navigation_url("ms-msedge:settings"));
        assert!(!is_allowed_navigation_url("edge://settings"));
        assert!(is_allowed_navigation_url("about:srcdoc"));
        assert!(is_allowed_navigation_url("  about:srcdoc  "));
        assert!(is_allowed_navigation_url("blob:https://chat.zalo.me/1234-5678"));
        assert!(is_allowed_navigation_url("blob:http://localhost:8080/abcd"));
        assert!(!is_allowed_navigation_url("blob:null/1234"));
        assert!(!is_allowed_navigation_url("blob:file:///C:/secret.txt"));
        assert!(!is_allowed_navigation_url("blob:javascript:alert(1)"));
        assert!(!is_allowed_navigation_url("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862"));
        assert!(!is_allowed_navigation_url("not a url"));

        assert!(is_magnet_uri("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862"));
        assert!(is_magnet_uri("  MAGNET:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862"));
        assert!(!is_magnet_uri("https://example.com/file.torrent"));
    }

    #[test]
    fn accelerator_key_mapper_maps_chrome_shortcuts() {
        assert_eq!(
            map_accelerator_key_to_shortcut(0x54, true, false, false),
            Some(ShortcutActionId::NewTab)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x54, true, true, false),
            Some(ShortcutActionId::ReopenClosedTab)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x4E, true, true, false),
            Some(ShortcutActionId::NewIncognitoWindow)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x74, false, false, false),
            Some(ShortcutActionId::Reload)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x74, true, false, false),
            Some(ShortcutActionId::HardReload)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x1B, false, false, false),
            Some(ShortcutActionId::StopOrEscape)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x25, false, false, true),
            Some(ShortcutActionId::Back)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x31, true, false, false),
            Some(ShortcutActionId::SelectTab1)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x39, true, false, false),
            Some(ShortcutActionId::SelectLastTab)
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x41, false, false, false),
            None
        );
        assert_eq!(
            map_accelerator_key_to_shortcut(0x41, true, true, false),
            Some(ShortcutActionId::ToggleAiPanel)
        );
    }

    #[test]
    fn unlock_copy_script_enables_and_disables_cleanly() {
        let enable_js = build_unlock_copy_script(true);
        assert!(enable_js.contains("browserrust-unlock-copy"));
        assert!(enable_js.contains("user-select: text !important"));
        assert!(enable_js.contains("-webkit-user-select: text !important"));
        assert!(enable_js.contains("stopImmediatePropagation()"));
        for evt in ["copy", "cut", "contextmenu", "selectstart", "dragstart"] {
            assert!(
                enable_js.contains(&format!("'{evt}'")),
                "enable script missing event {evt}"
            );
        }
        for prop in [
            "oncopy",
            "oncut",
            "oncontextmenu",
            "onselectstart",
            "ondragstart",
        ] {
            assert!(
                enable_js.contains(prop),
                "enable script missing inline handler clearing for {prop}"
            );
        }
        assert!(enable_js.contains("addEventListener(evt, handler, true)"));

        let disable_js = build_unlock_copy_script(false);
        assert!(disable_js.contains("browserrust-unlock-copy"));
        assert!(disable_js.contains("removeChild(style)"));
        assert!(disable_js.contains("removeEventListener(evt, handler, true)"));
        assert!(disable_js.contains("delete window.__browserRustUnlockCopyHandler"));
        assert!(!disable_js.contains("stopImmediatePropagation"));
    }

    #[test]
    fn source_change_decision_resets_document_state_only_for_new_document() {
        assert!(!should_reset_state_on_source_change(
            "https://example.com/a",
            "https://example.com/b",
            false
        ));
        assert!(should_reset_state_on_source_change(
            "https://example.com/a",
            "https://example.com/b",
            true
        ));
        assert!(!should_reset_state_on_source_change(
            "https://example.com/a",
            "https://example.com/a",
            true
        ));
    }

    #[test]
    fn restorable_session_url_allows_only_http_and_https_with_host() {
        assert!(is_restorable_session_url("https://example.com/path?q=1"));
        assert!(is_restorable_session_url("http://localhost:8080/app"));
        assert!(is_restorable_session_url("  https://zalo.me  "));
        assert!(!is_restorable_session_url(""));
        assert!(!is_restorable_session_url("about:blank"));
        assert!(!is_restorable_session_url("about:srcdoc"));
        assert!(!is_restorable_session_url("javascript:alert(1)"));
        assert!(!is_restorable_session_url("file:///C:/Windows/System32"));
        assert!(!is_restorable_session_url("blob:https://example.com/1234"));
        assert!(!is_restorable_session_url("magnet:?xt=urn:btih:abcdef"));
        assert!(!is_restorable_session_url("https://"));
    }

    #[test]
    fn v5_layout_vertical_expanded_collapsed_horizontal_and_split_view() {
        // 1. Vertical layout (default, sidebar expanded = 240px, top bar = 44px)
        let (chrome_v, content_v) =
            compute_v5_layout_rects(1280.0, 800.0, "vertical", false, false, 0, false, false);
        assert_eq!(chrome_v.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(chrome_v.size, LogicalSize::new(1280.0, 800.0).into());
        assert_eq!(content_v.position, LogicalPosition::new(240.0, 44.0).into());
        assert_eq!(content_v.size, LogicalSize::new(1040.0, 756.0).into());

        // 2. Vertical layout with collapsed sidebar (56px) + find bar (40px)
        let (chrome_vc, content_vc) =
            compute_v5_layout_rects(1280.0, 800.0, "vertical", true, false, 0, true, false);
        assert_eq!(chrome_vc.size, LogicalSize::new(1280.0, 800.0).into());
        assert_eq!(content_vc.position, LogicalPosition::new(56.0, 84.0).into());
        assert_eq!(content_vc.size, LogicalSize::new(1224.0, 716.0).into());

        // 3. Horizontal layout (top bar = 76px, sidebar = 0px)
        let (chrome_h, content_h) =
            compute_v5_layout_rects(1280.0, 800.0, "horizontal", false, false, 0, false, false);
        assert_eq!(chrome_h.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(chrome_h.size, LogicalSize::new(1280.0, 76.0).into());
        assert_eq!(content_h.position, LogicalPosition::new(0.0, 76.0).into());
        assert_eq!(content_h.size, LogicalSize::new(1280.0, 724.0).into());

        // 4. Split view halves from vertical content rect (240, 44, 1040, 756)
        let (left, right) = compute_split_content_rects(content_v);
        assert_eq!(left.position, LogicalPosition::new(240.0, 44.0).into());
        assert_eq!(left.size, LogicalSize::new(518.0, 756.0).into());
        assert_eq!(right.position, LogicalPosition::new(762.0, 44.0).into());
        assert_eq!(right.size, LogicalSize::new(518.0, 756.0).into());

        // 5. Video fullscreen collapses chrome in vertical mode too
        let (chrome_fs, content_fs) =
            compute_v5_layout_rects(1920.0, 1080.0, "vertical", false, true, 360, true, true);
        assert_eq!(chrome_fs.size, LogicalSize::new(1920.0, 0.0).into());
        assert_eq!(content_fs.position, LogicalPosition::new(0.0, 0.0).into());
        assert_eq!(content_fs.size, LogicalSize::new(1920.0, 1080.0).into());
    }
}
