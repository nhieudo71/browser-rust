//! Lightweight Extension Engine for BrowserRust (Unpacked MV3 + `.user.js` Userscripts).

pub mod manifest;
pub mod matcher;
pub mod userscript;

use std::path::{Path, PathBuf};

use thiserror::Error;

pub use manifest::{ContentScriptRule, ParsedMv3Manifest, RunAt, parse_mv3_dir};
pub use matcher::{
    glob_match, matches_include_glob, matches_pattern, matches_rules, matches_script_rules,
};
pub use userscript::{ParsedUserscript, parse_userscript};

/// Errors returned by `crates/extensions`.
#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Invalid MV3 manifest: {0}")]
    InvalidManifest(String),
    #[error("Invalid userscript: {0}")]
    InvalidUserscript(String),
    #[error("Extension path not found: {0}")]
    NotFound(String),
}

/// A single URL-matched rule inside a loaded extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedContentScript {
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    pub css: Vec<String>,
    pub js: Vec<String>,
    pub run_at: RunAt,
}

/// An extension or userscript loaded into memory and ready for URL matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedExtension {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub is_userscript: bool,
    pub source_path: PathBuf,
    pub enabled: bool,
    pub has_popup: bool,
    pub popup_path: Option<PathBuf>,
    pub scripts: Vec<LoadedContentScript>,
}

/// CSS and JS payloads to inject into a Content WebView for a matching URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectionPayload {
    pub extension_id: String,
    pub run_at: RunAt,
    pub css: Vec<String>,
    pub js: Vec<String>,
}

/// Deterministic FNV-1a 64-bit hash for generating stable extension IDs from paths.
pub fn deterministic_id(prefix: &str, path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{prefix}_{hash:016x}")
}

/// In-memory registry of loaded MV3 extensions and `.user.js` userscripts.
#[derive(Debug, Default)]
pub struct ExtensionManager {
    extensions: Vec<LoadedExtension>,
}

impl ExtensionManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads (or reloads) an unpacked MV3 extension from `dir`.
    pub fn load_unpacked_mv3(&mut self, dir: impl AsRef<Path>) -> Result<LoadedExtension, ExtensionError> {
        let dir = dir.as_ref();
        if !dir.is_dir() {
            return Err(ExtensionError::NotFound(dir.display().to_string()));
        }

        let parsed = parse_mv3_dir(dir)?;
        let id = deterministic_id("mv3", dir);
        let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());

        let scripts = parsed
            .content_scripts
            .into_iter()
            .map(|rule| LoadedContentScript {
                matches: rule.matches,
                exclude_matches: rule.exclude_matches,
                include_globs: Vec::new(),
                exclude_globs: Vec::new(),
                css: rule.css_sources,
                js: rule.js_sources,
                run_at: rule.run_at,
            })
            .collect();

        let loaded = LoadedExtension {
            id: id.clone(),
            name: parsed.name,
            version: parsed.version,
            description: parsed.description,
            is_userscript: false,
            source_path: canonical,
            enabled: true,
            has_popup: parsed.popup_path.is_some(),
            popup_path: parsed.popup_path,
            scripts,
        };

        self.upsert_loaded(loaded.clone());
        Ok(loaded)
    }

    /// Loads (or reloads) a `.user.js` userscript from `path`.
    pub fn load_userscript(&mut self, path: impl AsRef<Path>) -> Result<LoadedExtension, ExtensionError> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(ExtensionError::NotFound(path.display().to_string()));
        }

        let source = std::fs::read_to_string(path)?;
        let fallback_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Userscript");
        let parsed = parse_userscript(&source, fallback_name)?;
        let id = deterministic_id("us", path);
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

        let loaded = LoadedExtension {
            id: id.clone(),
            name: parsed.name,
            version: parsed.version,
            description: parsed.description,
            is_userscript: true,
            source_path: canonical,
            enabled: true,
            has_popup: false,
            popup_path: None,
            scripts: vec![LoadedContentScript {
                matches: parsed.matches,
                exclude_matches: parsed.exclude_matches,
                include_globs: parsed.includes,
                exclude_globs: parsed.excludes,
                css: Vec::new(),
                js: vec![parsed.code],
                run_at: parsed.run_at,
            }],
        };

        self.upsert_loaded(loaded.clone());
        Ok(loaded)
    }

    /// Auto-detects directory (MV3 unpacked) vs file (`.user.js` userscript) and loads it.
    pub fn install_from_path(&mut self, path: impl AsRef<Path>) -> Result<LoadedExtension, ExtensionError> {
        let path = path.as_ref();
        if path.is_dir() {
            self.load_unpacked_mv3(path)
        } else if path.is_file() {
            self.load_userscript(path)
        } else {
            Err(ExtensionError::NotFound(path.display().to_string()))
        }
    }

    fn upsert_loaded(&mut self, ext: LoadedExtension) {
        if let Some(existing) = self.extensions.iter_mut().find(|e| e.id == ext.id) {
            let prev_enabled = existing.enabled;
            *existing = ext;
            existing.enabled = prev_enabled;
        } else {
            self.extensions.push(ext);
        }
    }

    /// Enables or disables a loaded extension by ID. Returns `true` if found.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(ext) = self.extensions.iter_mut().find(|e| e.id == id) {
            ext.enabled = enabled;
            true
        } else {
            false
        }
    }

    /// Removes a loaded extension by ID. Returns `true` if removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.extensions.len();
        self.extensions.retain(|e| e.id != id);
        self.extensions.len() != before
    }

    pub fn get(&self, id: &str) -> Option<&LoadedExtension> {
        self.extensions.iter().find(|e| e.id == id)
    }

    pub fn list(&self) -> &[LoadedExtension] {
        &self.extensions
    }

    /// Returns all matching CSS/JS injection payloads for enabled extensions on `url`.
    pub fn matching_payloads_for_url(&self, url: &str) -> Vec<InjectionPayload> {
        let mut payloads = Vec::new();
        for ext in &self.extensions {
            if !ext.enabled {
                continue;
            }
            for script in &ext.scripts {
                if matches_script_rules(
                    &script.matches,
                    &script.exclude_matches,
                    &script.include_globs,
                    &script.exclude_globs,
                    url,
                ) && (!script.css.is_empty() || !script.js.is_empty())
                {
                    payloads.push(InjectionPayload {
                        extension_id: ext.id.clone(),
                        run_at: script.run_at,
                        css: script.css.clone(),
                        js: script.js.clone(),
                    });
                }
            }
        }
        payloads
    }
}

/// Builds a JS snippet that injects extension CSS into the document without exposing `extension_id`.
pub fn build_css_injection_script(_extension_id: &str, css: &str) -> String {
    let css_json = serde_json::to_string(css).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const cssText = {css_json};
  if (!cssText) return;
  const style = document.createElement('style');
  style.textContent = cssText;
  (document.head || document.documentElement).appendChild(style);
}})();"#
    )
}

/// Wraps an extension/userscript JS body in an isolated IIFE with `browser.storage.local`,
/// `chrome.storage.local`, `GM_getValue`, and `GM_setValue` backed by a capability-bound
/// `window.ipc.postMessage` bridge.
pub fn build_storage_bridge_script(extension_id: &str, auth_token: &str, script_body: &str) -> String {
    let ext_id_json = serde_json::to_string(extension_id).unwrap_or_else(|_| "\"\"".to_string());
    let token_json = serde_json::to_string(auth_token).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const __extId = {ext_id_json};
  const __authToken = {token_json};
  const __postMessage = window.ipc && typeof window.ipc.postMessage === 'function'
    ? window.ipc.postMessage.bind(window.ipc)
    : null;
  const __stringify = JSON.stringify;
  window.__browserRustExtCallbacks = window.__browserRustExtCallbacks || {{}};

  function callStorage(type, payload) {{
    return new Promise((resolve) => {{
      const request_id = "extcb_" + Math.random().toString(36).slice(2) + "_" + Date.now();
      window.__browserRustExtCallbacks[request_id] = resolve;
      if (__postMessage) {{
        __postMessage(__stringify({{
          type,
          payload: {{ request_id, extension_id: __extId, auth_token: __authToken, ...payload }}
        }}));
      }} else {{
        delete window.__browserRustExtCallbacks[request_id];
        resolve({{}});
      }}
    }});
  }}

  const storageLocal = {{
    get(keys) {{
      const keyList = typeof keys === 'string'
        ? [keys]
        : Array.isArray(keys)
          ? keys
          : null;
      return callStorage('ExtensionStorageGet', {{ keys: keyList }});
    }},
    set(items) {{
      return callStorage('ExtensionStorageSet', {{ items: items || {{}} }});
    }}
  }};

  const browser = {{ storage: {{ local: storageLocal }} }};
  const chrome = browser;
  const GM_getValue = async (key, defVal) => {{
    const res = await storageLocal.get([String(key)]);
    return res && Object.prototype.hasOwnProperty.call(res, key) ? res[key] : defVal;
  }};
  const GM_setValue = (key, val) => storageLocal.set({{ [String(key)]: val }});

  try {{
{script_body}
  }} catch (err) {{
    console.error('[BrowserRust Extension ' + __extId + ']', err);
  }}
}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("browserrust_ext_{name}_{nanos}"))
    }

    #[test]
    fn loads_mv3_and_userscript_and_matches_urls() {
        let ext_dir = temp_path("mv3");
        std::fs::create_dir_all(&ext_dir).unwrap();
        std::fs::write(
            ext_dir.join("manifest.json"),
            r#"{
                "manifest_version": 3,
                "name": "Highlighter",
                "version": "0.1.0",
                "content_scripts": [{
                    "matches": ["*://*.example.com/*"],
                    "css": ["hi.css"],
                    "js": ["hi.js"]
                }]
            }"#,
        )
        .unwrap();
        std::fs::write(ext_dir.join("hi.css"), "h1 { color: red; }").unwrap();
        std::fs::write(ext_dir.join("hi.js"), "window.__hi = true;").unwrap();

        let us_file = temp_path("script.user.js");
        std::fs::write(
            &us_file,
            "// ==UserScript==\n// @name MyScript\n// @version 1.0\n// @match https://example.com/*\n// ==/UserScript==\nconsole.log(1);",
        )
        .unwrap();

        let mut mgr = ExtensionManager::new();
        let mv3 = mgr.install_from_path(&ext_dir).unwrap();
        let us = mgr.install_from_path(&us_file).unwrap();

        assert!(!mv3.is_userscript);
        assert!(us.is_userscript);
        assert_eq!(mgr.list().len(), 2);

        let payloads = mgr.matching_payloads_for_url("https://example.com/page");
        assert_eq!(payloads.len(), 2);

        // Disable MV3 extension and verify only userscript remains
        assert!(mgr.set_enabled(&mv3.id, false));
        let payloads_after = mgr.matching_payloads_for_url("https://example.com/page");
        assert_eq!(payloads_after.len(), 1);
        assert_eq!(payloads_after[0].extension_id, us.id);

        // Remove userscript
        assert!(mgr.remove(&us.id));
        assert_eq!(mgr.list().len(), 1);

        let _ = std::fs::remove_dir_all(&ext_dir);
        let _ = std::fs::remove_file(&us_file);
    }

    #[test]
    fn bridge_script_includes_storage_and_gm_shims() {
        let wrapped = build_storage_bridge_script("mv3_123", "tok_abc", "console.log('ok');");
        assert!(wrapped.contains("ExtensionStorageGet"));
        assert!(wrapped.contains("ExtensionStorageSet"));
        assert!(wrapped.contains("tok_abc"));
        assert!(wrapped.contains("GM_getValue"));
        assert!(wrapped.contains("GM_setValue"));
        assert!(wrapped.contains("console.log('ok');"));
        assert!(!build_css_injection_script("mv3_123", "body{}").contains("data-ext-id"));
    }

    #[test]
    fn userscript_match_does_not_leak_across_domains_or_exclude_match() {
        let us_file = temp_path("scope_test.user.js");
        std::fs::write(
            &us_file,
            "// ==UserScript==\n// @name Scoped\n// @match https://*.bank.com/*\n// @exclude-match https://auth.bank.com/*\n// ==/UserScript==\nconsole.log(1);",
        )
        .unwrap();

        let mut mgr = ExtensionManager::new();
        mgr.install_from_path(&us_file).unwrap();

        assert_eq!(
            mgr.matching_payloads_for_url("https://app.bank.com/dash").len(),
            1
        );
        assert!(mgr.matching_payloads_for_url("https://auth.bank.com/login").is_empty());
        assert!(mgr.matching_payloads_for_url("https://evil.com/.bank.com/").is_empty());

        let _ = std::fs::remove_file(&us_file);
    }
}
