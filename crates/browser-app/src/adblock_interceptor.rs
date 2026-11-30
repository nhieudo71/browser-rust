//! Windows WebView2 network request interception and cosmetic CSS injection.

use std::sync::{Arc, RwLock};

use adblock_core::AdblockEngine;
use tao::{event_loop::EventLoopProxy, window::WindowId};
use wry::WebView;

use crate::tab_manager::UserEvent;

#[cfg(target_os = "windows")]
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
    },
    WebResourceRequestedEventHandler, take_pwstr,
};
#[cfg(target_os = "windows")]
use windows::core::{PWSTR, w};
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

const COSMETIC_STYLE_ELEMENT_ID: &str = "browserrust-cosmetic-filter";

/// Returns `true` for internal or non-network schemes that must never be blocked.
pub fn should_skip_url(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("about:")
        || lower.starts_with("chrome://")
        || lower.starts_with("app://")
        || lower.starts_with("http://app.localhost")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
}

/// Evaluates whether an outgoing request should be blocked by `engine`.
pub fn evaluate_network_request(
    engine: &AdblockEngine,
    uri: &str,
    source_url: &str,
    request_type: &str,
) -> bool {
    if !engine.is_enabled() || should_skip_url(uri) {
        return false;
    }
    let effective_source = if source_url.trim().is_empty() {
        uri
    } else {
        source_url
    };
    engine
        .check_network_request(uri, effective_source, request_type)
        .matched
}

/// Builds a self-invoking JavaScript snippet that safely injects or updates
/// `<style id="browserrust-cosmetic-filter">` in the document head or root.
pub fn build_cosmetic_injection_script(css: &str) -> String {
    let escaped_css = serde_json::to_string(css).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "(() => {{\n\
         \x20 const id = '{COSMETIC_STYLE_ELEMENT_ID}';\n\
         \x20 let el = document.getElementById(id);\n\
         \x20 if (!el) {{\n\
         \x20   el = document.createElement('style');\n\
         \x20   el.id = id;\n\
         \x20   const root = document.head || document.documentElement;\n\
         \x20   if (!root) return;\n\
         \x20   root.appendChild(el);\n\
         \x20 }}\n\
         \x20 el.textContent = {escaped_css};\n\
         }})();"
    )
}

/// Maps a WebView2 `COREWEBVIEW2_WEB_RESOURCE_CONTEXT` value to an `adblock-core` request type.
#[cfg(target_os = "windows")]
pub fn map_resource_context(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match context {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        _ => "other",
    }
}

/// Returns `true` for resource contexts that must never be blocked so top-level
/// document navigations and real-time WebSockets (e.g. web chat apps) are uninterrupted.
pub fn should_skip_resource_context(request_type: &str) -> bool {
    matches!(request_type, "document" | "websocket")
}

/// Attaches a WebView2 `WebResourceRequested` ad-blocking interceptor to a Content `WebView`.
#[cfg(target_os = "windows")]
pub fn attach_adblock_interceptor(
    webview: &WebView,
    window_id: WindowId,
    tab_id: u64,
    tab_url: Arc<RwLock<String>>,
    adblock_engine: Arc<AdblockEngine>,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<(), String> {
    let core_webview = webview.webview();
    let environment = webview.environment();

    unsafe {
        core_webview
            .AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
            .map_err(|e| format!("AddWebResourceRequestedFilter failed: {e}"))?;

        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            if !adblock_engine.is_enabled() {
                return Ok(());
            }

            let request = args.Request()?;
            let mut uri_pwstr = PWSTR::null();
            request.Uri(&mut uri_pwstr)?;
            let uri = take_pwstr(uri_pwstr);

            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
            args.ResourceContext(&mut context)?;
            let request_type = map_resource_context(context);
            if should_skip_resource_context(request_type) {
                return Ok(());
            }

            let mut source_url = String::new();
            if let Ok(headers) = request.Headers() {
                let mut referer_pwstr = PWSTR::null();
                if headers
                    .GetHeader(w!("Referer"), &mut referer_pwstr)
                    .is_ok()
                {
                    source_url = take_pwstr(referer_pwstr);
                }
            }
            if source_url.is_empty()
                && let Ok(guard) = tab_url.read()
            {
                source_url = guard.clone();
            }

            if evaluate_network_request(&adblock_engine, &uri, &source_url, request_type) {
                let response = environment.CreateWebResourceResponse(
                    None,
                    204,
                    w!("No Content"),
                    w!("Content-Type: text/plain"),
                )?;
                args.SetResponse(&response)?;
                let _ = proxy.send_event(UserEvent::AdBlocked { window_id, tab_id });
            }

            Ok(())
        }));

        let mut token: i64 = 0;
        core_webview
            .add_WebResourceRequested(&handler, &mut token)
            .map_err(|e| format!("add_WebResourceRequested failed: {e}"))?;
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn attach_adblock_interceptor(
    _webview: &WebView,
    _window_id: WindowId,
    _tab_id: u64,
    _tab_url: Arc<RwLock<String>>,
    _adblock_engine: Arc<AdblockEngine>,
    _proxy: EventLoopProxy<UserEvent>,
) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn resource_context_maps_to_adblock_request_types() {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER,
        };

        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT),
            "document"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET),
            "stylesheet"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE),
            "image"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT),
            "script"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST),
            "xmlhttprequest"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH),
            "xmlhttprequest"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT),
            "font"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA),
            "media"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET),
            "websocket"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER),
            "other"
        );
        assert_eq!(
            map_resource_context(COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT),
            "other"
        );
    }

    #[test]
    fn cosmetic_injection_script_escapes_css_safely() {
        let css = ".ad-banner, #promo[data-x='1'] { display: none !important; }\n/* </style> \"quote\" \\ */";
        let script = build_cosmetic_injection_script(css);

        assert!(script.contains("browserrust-cosmetic-filter"));
        assert!(script.contains("document.createElement('style')"));
        assert!(script.contains("el.textContent = "));
        // Verify JSON escaping prevents raw unescaped newlines or quotes from breaking JS.
        assert!(script.contains("\\n"));
        assert!(script.contains("\\\"quote\\\""));
    }

    #[test]
    fn evaluate_network_request_respects_enabled_state_and_schemes() {
        let engine = AdblockEngine::from_rules(&["||ads.example.com^"]);

        assert!(evaluate_network_request(
            &engine,
            "https://ads.example.com/banner.js",
            "https://news.example.org/",
            "script"
        ));
        assert!(!evaluate_network_request(
            &engine,
            "https://news.example.org/app.js",
            "https://news.example.org/",
            "script"
        ));
        assert!(!evaluate_network_request(
            &engine,
            "about:blank",
            "https://news.example.org/",
            "document"
        ));
        assert!(!evaluate_network_request(
            &engine,
            "http://app.localhost/index.html",
            "http://app.localhost/",
            "document"
        ));

        engine.set_enabled(false);
        assert!(!evaluate_network_request(
            &engine,
            "https://ads.example.com/banner.js",
            "https://news.example.org/",
            "script"
        ));

        engine.set_enabled(true);
        assert!(evaluate_network_request(
            &engine,
            "https://ads.example.com/banner.js",
            "https://news.example.org/",
            "script"
        ));
    }

    #[test]
    fn skips_document_and_websocket_resource_contexts() {
        assert!(should_skip_resource_context("document"));
        assert!(should_skip_resource_context("websocket"));
        assert!(!should_skip_resource_context("script"));
        assert!(!should_skip_resource_context("xmlhttprequest"));
        assert!(!should_skip_resource_context("image"));
    }
}
