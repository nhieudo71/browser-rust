//! Core ad-blocking and cosmetic filtering engine for BrowserRust.
//!
//! Wraps [`adblock::Engine`] to provide thread-safe network request blocking
//! and cosmetic CSS selector generation from bundled EasyList/EasyPrivacy-style
//! rules or custom filter lists.

use std::fs;
use std::path::Path;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use adblock::Engine;
use adblock::lists::{FilterFormat, FilterSet, ParseOptions};
use adblock::request::Request;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Bundled default EasyList/EasyPrivacy-style network and cosmetic filter rules.
const DEFAULT_FILTERS: &str = include_str!("../assets/default_filters.txt");

/// Maximum number of CSS selectors combined into a single CSS rule block.
const CSS_SELECTOR_CHUNK_SIZE: usize = 500;

/// Errors that can occur when initializing or loading [`AdblockEngine`].
#[derive(Debug, Error)]
pub enum AdblockError {
    /// Failed to read an external filter list file from disk.
    #[error("failed to read filter file: {0}")]
    Io(#[from] std::io::Error),
}

/// Result of evaluating a network request against [`AdblockEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkFilterResult {
    /// Whether the request should be blocked.
    pub matched: bool,
    /// Optional redirect resource body if a `$redirect` or `$redirect-rule` filter matched.
    pub redirect: Option<String>,
    /// Optional exception rule text if an allowlist (`@@`) filter matched.
    pub exception: Option<String>,
}

impl NetworkFilterResult {
    /// Returns a result indicating the request is allowed without matches.
    fn allowed() -> Self {
        Self::default()
    }
}

/// Thread-safe network and cosmetic ad-blocking engine.
pub struct AdblockEngine {
    engine: RwLock<Engine>,
    enabled: AtomicBool,
}

impl Default for AdblockEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AdblockEngine {
    /// Creates a new [`AdblockEngine`] initialized with the bundled default filter rules.
    pub fn new() -> Self {
        Self::from_filter_list(DEFAULT_FILTERS)
    }

    /// Creates a new [`AdblockEngine`] from a raw filter list string in standard Adblock syntax.
    pub fn from_filter_list(list_text: &str) -> Self {
        let mut filter_set = FilterSet::new(true);
        filter_set.add_filter_list(list_text.to_owned(), ParseOptions::default());
        let engine = Engine::new_with_filter_set(filter_set);

        Self {
            engine: RwLock::new(engine),
            enabled: AtomicBool::new(true),
        }
    }

    /// Creates a new [`AdblockEngine`] from an explicit slice of filter rule strings.
    pub fn from_rules(rules: &[&str]) -> Self {
        let mut filter_set = FilterSet::new(true);
        let list_text = rules.join("\n");
        filter_set.add_filter_list(
            list_text,
            ParseOptions {
                format: FilterFormat::Standard,
                ..ParseOptions::default()
            },
        );
        let engine = Engine::new_with_filter_set(filter_set);

        Self {
            engine: RwLock::new(engine),
            enabled: AtomicBool::new(true),
        }
    }

    /// Creates a new [`AdblockEngine`] by loading filter rules from a file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, AdblockError> {
        let contents = fs::read_to_string(path)?;
        Ok(Self::from_filter_list(&contents))
    }

    /// Enables or disables ad-blocking at runtime.
    ///
    /// When disabled, [`Self::check_network_request`] always returns `matched == false`
    /// and [`Self::cosmetic_css_for_url`] returns `None`.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Returns `true` if ad-blocking is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Evaluates whether a network request should be blocked.
    ///
    /// Returns [`NetworkFilterResult`] with `matched = false` if the engine is disabled
    /// or if the URLs cannot be parsed as a valid request.
    pub fn check_network_request(
        &self,
        url: &str,
        source_url: &str,
        request_type: &str,
    ) -> NetworkFilterResult {
        if !self.is_enabled() {
            return NetworkFilterResult::allowed();
        }

        let Ok(request) = Request::new(url, source_url, request_type, "get") else {
            return NetworkFilterResult::allowed();
        };

        let engine = self
            .engine
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let result = engine.check_network_request(&request);

        NetworkFilterResult {
            matched: result.should_block(),
            redirect: result.redirect,
            exception: result.exception.and_then(|ex| ex.raw_line),
        }
    }

    /// Generates a CSS stylesheet hiding cosmetic ad elements for the given page `url`.
    ///
    /// Returns `None` if the engine is disabled or no cosmetic hiding selectors apply.
    pub fn cosmetic_css_for_url(&self, url: &str) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }

        let resources = {
            let engine = self
                .engine
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            engine.url_cosmetic_resources(url)
        };

        if resources.hide_selectors.is_empty() {
            return None;
        }

        let mut selectors: Vec<String> = resources.hide_selectors.into_iter().collect();
        selectors.sort();

        let css_blocks: Vec<String> = selectors
            .chunks(CSS_SELECTOR_CHUNK_SIZE)
            .map(|chunk| format!("{} {{ display: none !important; }}", chunk.join(", ")))
            .collect();

        Some(css_blocks.join("\n"))
    }

    /// Returns generic cosmetic CSS selectors matching the given element `classes` and `ids`
    /// for a page `url`, respecting `$generichide` and selector exceptions.
    pub fn hidden_class_id_selectors(
        &self,
        classes: &[&str],
        ids: &[&str],
        url: &str,
    ) -> Vec<String> {
        if !self.is_enabled() {
            return Vec::new();
        }

        let engine = self
            .engine
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let resources = engine.url_cosmetic_resources(url);
        if resources.generichide {
            return Vec::new();
        }

        engine.hidden_class_id_selectors(classes, ids, &resources.exceptions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn engine_is_send_and_sync() {
        assert_send_sync::<AdblockEngine>();
    }

    #[test]
    fn blocks_known_ad_and_tracker_urls() {
        let engine = AdblockEngine::new();

        let ad_urls = [
            (
                "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
                "https://example.com/",
                "script",
            ),
            (
                "https://doubleclick.net/pixel?id=123",
                "https://news.example.com/",
                "image",
            ),
            (
                "https://www.google-analytics.com/analytics.js",
                "https://example.com/",
                "script",
            ),
            (
                "https://www.googletagmanager.com/gtm.js?id=GTM-1234",
                "https://example.com/",
                "script",
            ),
            (
                "https://connect.facebook.net/en_US/fbevents.js",
                "https://example.com/",
                "script",
            ),
            (
                "https://cdn.taboola.com/libtrc/example/loader.js",
                "https://example.com/",
                "script",
            ),
            (
                "https://widgets.outbrain.com/outbrain.js",
                "https://example.com/",
                "script",
            ),
            (
                "https://sb.scorecardresearch.com/beacon.js",
                "https://example.com/",
                "script",
            ),
        ];

        for (url, source, req_type) in ad_urls {
            let res = engine.check_network_request(url, source, req_type);
            assert!(res.matched, "expected {url} to be blocked");
        }
    }

    #[test]
    fn allows_clean_first_party_urls() {
        let engine = AdblockEngine::new();

        let clean_urls = [
            (
                "https://example.com/index.html",
                "https://example.com/",
                "document",
            ),
            (
                "https://example.com/assets/app.js",
                "https://example.com/",
                "script",
            ),
            (
                "https://example.com/styles/main.css",
                "https://example.com/",
                "stylesheet",
            ),
            (
                "https://rust-lang.org/learn",
                "https://rust-lang.org/",
                "document",
            ),
        ];

        for (url, source, req_type) in clean_urls {
            let res = engine.check_network_request(url, source, req_type);
            assert!(!res.matched, "expected {url} to be allowed");
        }
    }

    #[test]
    fn disabled_engine_allows_everything_and_returns_no_cosmetic_css() {
        let engine = AdblockEngine::new();
        assert!(engine.is_enabled());

        engine.set_enabled(false);
        assert!(!engine.is_enabled());

        let res = engine.check_network_request(
            "https://doubleclick.net/ads.js",
            "https://example.com/",
            "script",
        );
        assert!(!res.matched);
        assert!(engine.cosmetic_css_for_url("https://example.com/").is_none());

        engine.set_enabled(true);
        assert!(engine.is_enabled());

        let res_after = engine.check_network_request(
            "https://doubleclick.net/ads.js",
            "https://example.com/",
            "script",
        );
        assert!(res_after.matched);
    }

    #[test]
    fn generates_cosmetic_css_for_matching_rules() {
        let engine = AdblockEngine::new();

        let css = engine
            .cosmetic_css_for_url("https://example.com/article")
            .expect("expected cosmetic CSS for example.com");

        assert!(css.contains("display: none !important"));
        assert!(css.contains(".promo-ad"));
        assert!(css.contains(r#"[id^="google_ads_"]"#));
        assert!(css.contains("ins.adsbygoogle"));

        let class_selectors = engine.hidden_class_id_selectors(
            &["ad-banner", "adsbygoogle", "clean-content"],
            &[],
            "https://example.com/article",
        );
        assert!(class_selectors.iter().any(|s| s == ".ad-banner"));
        assert!(class_selectors.iter().any(|s| s == ".adsbygoogle"));
        assert!(!class_selectors.iter().any(|s| s == ".clean-content"));
    }

    #[test]
    fn custom_rules_and_exception_handling() {
        let engine = AdblockEngine::from_rules(&[
            "||tracker.test^",
            "@@||allowed.tracker.test^",
            "custom.test##.banner-ad",
        ]);

        let blocked = engine.check_network_request(
            "https://tracker.test/collect",
            "https://custom.test/",
            "xmlhttprequest",
        );
        assert!(blocked.matched);

        let excepted = engine.check_network_request(
            "https://allowed.tracker.test/ok.js",
            "https://custom.test/",
            "script",
        );
        assert!(!excepted.matched);
        assert!(excepted.exception.is_some());

        let css = engine
            .cosmetic_css_for_url("https://custom.test/page")
            .expect("expected cosmetic CSS for custom.test");
        assert!(css.contains(".banner-ad"));
        assert!(css.contains("display: none !important"));
    }

    #[test]
    fn loads_rules_from_external_file() {
        let temp_path = std::env::temp_dir().join("browserrust_adblock_test_rules.txt");
        fs::write(&temp_path, "||file-blocked.example^\nfile.example##.file-ad\n")
            .expect("write temp filter file");

        let engine = AdblockEngine::from_file(&temp_path).expect("load filter file");
        let _ = fs::remove_file(&temp_path);

        let res = engine.check_network_request(
            "https://file-blocked.example/ad.js",
            "https://file.example/",
            "script",
        );
        assert!(res.matched);

        let css = engine
            .cosmetic_css_for_url("https://file.example/")
            .expect("expected cosmetic CSS");
        assert!(css.contains(".file-ad"));
    }

    #[test]
    fn handles_malformed_urls_gracefully() {
        let engine = AdblockEngine::new();
        let res = engine.check_network_request("not a valid url", "also invalid", "other");
        assert!(!res.matched);
        assert!(engine.cosmetic_css_for_url("not a valid url").is_none());
    }
}
