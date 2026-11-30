//! Anti-detect profile lifecycle management: isolated WebView2 data directories,
//! single-instance file locking, runtime registry, CDP fingerprint injection,
//! cookie import/export (JSON & Netscape), and encrypted `.brprofile` backups.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use fingerprint_core::FingerprintProfile;
use proxy_core::LocalProxyForwarder;
use serde::{Deserialize, Serialize};
use tao::window::WindowId;
use wry::WebView;

#[cfg(target_os = "windows")]
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX, COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT, ICoreWebView2_2,
    },
};
#[cfg(target_os = "windows")]
use windows::core::{HSTRING, Interface, PCWSTR};
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

/// Maximum permitted length of a profile identifier.
pub const MAX_PROFILE_ID_LEN: usize = 64;

/// Current schema version written into encrypted `.brprofile` backup payloads.
pub const PROFILE_BACKUP_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// 1. Profile Directory & Single-Instance Lock
// ---------------------------------------------------------------------------

/// Validates that `profile_id` is safe to use as a single directory component.
///
/// Rules:
/// - non-empty
/// - length <= 64
/// - ASCII alphanumeric, `_`, or `-` only (rejects `..`, `/`, `\`, whitespace, etc.)
pub fn validate_profile_id(profile_id: &str) -> Result<&str, String> {
    if profile_id.is_empty() {
        return Err("profile_id must not be empty".to_string());
    }
    if profile_id.len() > MAX_PROFILE_ID_LEN {
        return Err(format!(
            "profile_id exceeds maximum length of {MAX_PROFILE_ID_LEN} characters"
        ));
    }
    if !profile_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(
            "profile_id may only contain ASCII letters, digits, '_' and '-'".to_string(),
        );
    }
    Ok(profile_id)
}

/// Returns the isolated WebView2 user-data directory for `profile_id`:
/// `%LOCALAPPDATA%\BrowserRust\Profiles\<profile_id>`, falling back to
/// `./profiles/<profile_id>` if `LOCALAPPDATA` is unset or empty.
pub fn profile_webview_data_dir(profile_id: &str) -> Result<PathBuf, String> {
    let valid_id = validate_profile_id(profile_id)?;
    let base = match std::env::var_os("LOCALAPPDATA") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("BrowserRust").join("Profiles"),
        _ => PathBuf::from("profiles"),
    };
    Ok(base.join(valid_id))
}

/// Single-instance advisory file lock (`profile.lock`) for an open profile window.
///
/// The lock file is created atomically with `create_new(true)` and automatically
/// closed and removed when dropped.
#[derive(Debug)]
pub struct ProfileLock {
    path: PathBuf,
    _file: Option<File>,
}

impl ProfileLock {
    /// Atomically acquires `profile.lock` inside `profile_dir`.
    pub fn acquire(profile_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(profile_dir)
            .map_err(|e| format!("failed to create profile directory: {e}"))?;

        let path = profile_dir.join("profile.lock");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    "profile is already open in another window".to_string()
                } else {
                    format!("failed to acquire profile lock: {e}")
                }
            })?;

        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();

        Ok(Self {
            path,
            _file: Some(file),
        })
    }

    /// Returns the filesystem path to the lock file.
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        // Drop the file handle first so Windows permits deleting the lock file.
        drop(self._file.take());
        let _ = fs::remove_file(&self.path);
    }
}

// ---------------------------------------------------------------------------
// 2. Profile Runtime State
// ---------------------------------------------------------------------------

/// Lightweight snapshot of a currently running profile window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProfileInfo {
    pub profile_id: String,
    pub window_id: WindowId,
    pub cdp_port: Option<u16>,
    pub proxy_addr: Option<String>,
}

struct RunningProfileEntry {
    profile_id: String,
    window_id: WindowId,
    cdp_port: Option<u16>,
    lock: Option<ProfileLock>,
    proxy_forwarder: Option<LocalProxyForwarder>,
    #[allow(dead_code)]
    fingerprint: Option<FingerprintProfile>,
}

impl RunningProfileEntry {
    fn to_info(&self) -> RunningProfileInfo {
        RunningProfileInfo {
            profile_id: self.profile_id.clone(),
            window_id: self.window_id,
            cdp_port: self.cdp_port,
            proxy_addr: self
                .proxy_forwarder
                .as_ref()
                .map(|fwd| fwd.local_addr().to_string()),
        }
    }
}

/// Registry of active anti-detect profile sessions indexed by `profile_id`.
///
/// Removing an entry (or dropping the registry) releases its [`ProfileLock`]
/// and shuts down its [`LocalProxyForwarder`].
#[derive(Default)]
pub struct ProfileRuntimeRegistry {
    entries: HashMap<String, RunningProfileEntry>,
}

impl ProfileRuntimeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly launched profile window and its runtime resources.
    pub fn register(
        &mut self,
        profile_id: String,
        window_id: WindowId,
        cdp_port: Option<u16>,
        lock: Option<ProfileLock>,
        proxy_forwarder: Option<LocalProxyForwarder>,
        #[allow(dead_code)]
    fingerprint: Option<FingerprintProfile>,
    ) {
        let entry = RunningProfileEntry {
            profile_id: profile_id.clone(),
            window_id,
            cdp_port,
            lock,
            proxy_forwarder,
            fingerprint,
        };
        self.entries.insert(profile_id, entry);
    }

    /// Unregisters a profile by ID, dropping its lock and stopping its proxy forwarder.
    pub fn unregister_by_profile(&mut self, profile_id: &str) -> Option<RunningProfileInfo> {
        self.entries.remove(profile_id).map(|mut entry| {
            let info = entry.to_info();
            if let Some(ref mut fwd) = entry.proxy_forwarder {
                fwd.shutdown();
            }
            drop(entry.lock.take());
            info
        })
    }

    /// Unregisters whichever profile owns `window_id`.
    pub fn unregister_by_window(&mut self, window_id: WindowId) -> Option<RunningProfileInfo> {
        let profile_id = self
            .entries
            .values()
            .find(|entry| entry.window_id == window_id)
            .map(|entry| entry.profile_id.clone())?;
        self.unregister_by_profile(&profile_id)
    }

    /// Returns `true` if `profile_id` is currently active in a window.
    pub fn is_running(&self, profile_id: &str) -> bool {
        self.entries.contains_key(profile_id)
    }

    /// Looks up the `WindowId` associated with an active `profile_id`.
    pub fn window_id_for_profile(&self, profile_id: &str) -> Option<WindowId> {
        self.entries.get(profile_id).map(|e| e.window_id)
    }

    /// Looks up the `profile_id` associated with `window_id`.
    #[allow(dead_code)]
    pub fn profile_id_for_window(&self, window_id: WindowId) -> Option<&str> {
        self.entries
            .values()
            .find(|e| e.window_id == window_id)
            .map(|e| e.profile_id.as_str())
    }

    /// Returns a reference to the active [`FingerprintProfile`] for `profile_id`.
    #[allow(dead_code)]
    pub fn fingerprint_for_profile(&self, profile_id: &str) -> Option<&FingerprintProfile> {
        self.entries
            .get(profile_id)
            .and_then(|e| e.fingerprint.as_ref())
    }

    /// Returns snapshots of all currently running profile windows.
    pub fn list_running(&self) -> Vec<RunningProfileInfo> {
        self.entries.values().map(|e| e.to_info()).collect()
    }

    /// Shuts down all active proxy forwarders and releases all profile locks.
    pub fn shutdown_all(&mut self) {
        for (_, mut entry) in self.entries.drain() {
            if let Some(ref mut fwd) = entry.proxy_forwarder {
                fwd.shutdown();
            }
            drop(entry.lock.take());
        }
    }
}

/// Sanitizes a BCP-47 locale tag for safe use in `--lang=...`.
fn sanitize_locale_arg(locale: &str) -> String {
    locale
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect()
}

/// Builds the combined WebView2 / Chromium `additional_browser_arguments` string
/// for a profile launch (proxy, WebRTC policy, locale, and optional CDP port).
pub fn build_profile_browser_args(
    proxy_arg: Option<&str>,
    fp: Option<&FingerprintProfile>,
    cdp_port: Option<u16>,
) -> String {
    let mut args: Vec<String> = Vec::new();

    if let Some(raw_proxy) = proxy_arg {
        let trimmed = raw_proxy.trim();
        if !trimmed.is_empty() && !trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            if trimmed.starts_with("--proxy-server=") {
                args.push(trimmed.to_string());
            } else {
                args.push(format!("--proxy-server={trimmed}"));
            }
        }
    }

    if let Some(profile) = fp {
        if let Some(webrtc_flag) = fingerprint_core::webrtc_browser_arg(profile.webrtc_policy) {
            args.push(webrtc_flag.to_string());
        }

        let sanitized_locale = sanitize_locale_arg(&profile.locale);
        if !sanitized_locale.is_empty() {
            args.push(format!("--lang={sanitized_locale}"));
        }
    }

    if let Some(port) = cdp_port.filter(|&p| p > 0) {
        args.push(format!("--remote-debugging-port={port}"));
    }

    args.join(" ")
}

// ---------------------------------------------------------------------------
// 3. WebView2 CDP Fingerprint Injection
// ---------------------------------------------------------------------------

/// Sends all CDP `Emulation.*` override commands for `fp` to a Windows WebView2 instance.
#[cfg(target_os = "windows")]
pub fn apply_cdp_fingerprint(webview: &WebView, fp: &FingerprintProfile) {
    let core_webview = webview.webview();
    let commands = fingerprint_core::build_cdp_commands(fp);

    for cmd in commands {
        let method = HSTRING::from(cmd.method.as_str());
        let params = HSTRING::from(cmd.params_json.as_str());
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_hr, _result| Ok(())));

        unsafe {
            let _ = core_webview.CallDevToolsProtocolMethod(
                PCWSTR::from_raw(method.as_ptr()),
                PCWSTR::from_raw(params.as_ptr()),
                &handler,
            );
        }
    }
}

/// Non-Windows no-op stub for [`apply_cdp_fingerprint`].
#[cfg(not(target_os = "windows"))]
pub fn apply_cdp_fingerprint(_webview: &WebView, _fp: &FingerprintProfile) {}

// ---------------------------------------------------------------------------
// 4. Cookie Import / Export (JSON & Netscape formats)
// ---------------------------------------------------------------------------

/// Portable representation of an HTTP cookie for JSON/Netscape import/export
/// and encrypted profile backups.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: Option<i64>,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: String,
}

#[derive(Deserialize)]
struct RawJsonCookie {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default, alias = "expirationDate", alias = "expiration_date")]
    expires: Option<f64>,
    #[serde(default, alias = "httpOnly")]
    http_only: bool,
    #[serde(default)]
    secure: bool,
    #[serde(default, alias = "sameSite")]
    same_site: Option<String>,
}

fn normalize_same_site(raw: Option<&str>) -> String {
    match raw
        .unwrap_or("Lax")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "none" | "no_restriction" => "None".to_string(),
        "strict" => "Strict".to_string(),
        _ => "Lax".to_string(),
    }
}

/// Parses a JSON array of cookies in standard BrowserRust, EditThisCookie, or
/// Cookie-Editor format (supporting both camelCase and snake_case field names).
pub fn parse_cookies_json(input: &str) -> Result<Vec<ProfileCookie>, String> {
    let raw_list: Vec<RawJsonCookie> = serde_json::from_str(input)
        .map_err(|e| format!("invalid cookies JSON: {e}"))?;

    let mut out = Vec::with_capacity(raw_list.len());
    for raw in raw_list {
        let name = raw.name.trim().to_string();
        let domain = raw.domain.trim().to_string();
        if name.is_empty() || domain.is_empty() {
            continue;
        }
        let path = raw
            .path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "/".to_string());
        let expires = raw.expires.and_then(|v| {
            if v.is_finite() && v > 0.0 {
                Some(v.trunc() as i64)
            } else {
                None
            }
        });
        out.push(ProfileCookie {
            name,
            value: raw.value,
            domain,
            path,
            expires,
            http_only: raw.http_only,
            secure: raw.secure,
            same_site: normalize_same_site(raw.same_site.as_deref()),
        });
    }

    Ok(out)
}

/// Serializes `cookies` as pretty-printed JSON.
#[allow(dead_code)]
pub fn serialize_cookies_json(cookies: &[ProfileCookie]) -> Result<String, String> {
    serde_json::to_string_pretty(cookies)
        .map_err(|e| format!("failed to serialize cookies JSON: {e}"))
}

/// Parses cookies in standard 7-column Netscape `cookies.txt` format.
///
/// Blank lines and `#` comment lines are ignored, except lines prefixed with
/// `#HttpOnly_` which are parsed as cookies with `http_only = true`.
pub fn parse_cookies_netscape(input: &str) -> Vec<ProfileCookie> {
    let mut cookies = Vec::new();

    for raw_line in input.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (http_only, data_line) = if let Some(rest) = trimmed.strip_prefix("#HttpOnly_") {
            (true, rest)
        } else if trimmed.starts_with('#') {
            continue;
        } else {
            (false, line)
        };

        let cols: Vec<&str> = data_line.splitn(7, '\t').collect();
        if cols.len() < 7 {
            continue;
        }

        let domain = cols[0].trim();
        let path = cols[2].trim();
        let secure = cols[3].trim().eq_ignore_ascii_case("TRUE");
        let expires = cols[4]
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|&ts| ts > 0);
        let name = cols[5].trim();
        let value = cols[6];

        if domain.is_empty() || name.is_empty() {
            continue;
        }

        cookies.push(ProfileCookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
            path: if path.is_empty() {
                "/".to_string()
            } else {
                path.to_string()
            },
            expires,
            http_only,
            secure,
            same_site: "Lax".to_string(),
        });
    }

    cookies
}

/// Serializes `cookies` into standard 7-column Netscape `cookies.txt` format.
#[allow(dead_code)]
pub fn serialize_cookies_netscape(cookies: &[ProfileCookie]) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n# Generated by BrowserRust\n\n");

    for cookie in cookies {
        if cookie.domain.is_empty() || cookie.name.is_empty() {
            continue;
        }
        let prefix = if cookie.http_only { "#HttpOnly_" } else { "" };
        let include_subdomains = if cookie.domain.starts_with('.') {
            "TRUE"
        } else {
            "FALSE"
        };
        let path = if cookie.path.is_empty() {
            "/"
        } else {
            cookie.path.as_str()
        };
        let secure = if cookie.secure { "TRUE" } else { "FALSE" };
        let expires = cookie.expires.unwrap_or(0);

        out.push_str(&format!(
            "{prefix}{}\t{include_subdomains}\t{path}\t{secure}\t{expires}\t{}\t{}\n",
            cookie.domain, cookie.name, cookie.value
        ));
    }

    out
}

/// Imports `cookies` into a Windows WebView2 instance via `ICoreWebView2CookieManager`.
///
/// Best-effort: skips invalid cookies and returns the count of cookies successfully added.
#[cfg(target_os = "windows")]
pub fn import_cookies_to_webview(
    webview: &WebView,
    cookies: &[ProfileCookie],
) -> Result<usize, String> {
    let core_webview = webview.webview();
    let core2: ICoreWebView2_2 = core_webview
        .cast()
        .map_err(|e| format!("cast ICoreWebView2_2 failed: {e}"))?;
    let manager = unsafe {
        core2
            .CookieManager()
            .map_err(|e| format!("CookieManager() failed: {e}"))?
    };

    let mut imported = 0usize;
    for cookie in cookies {
        if cookie.name.is_empty() || cookie.domain.is_empty() {
            continue;
        }

        let name = HSTRING::from(cookie.name.as_str());
        let value = HSTRING::from(cookie.value.as_str());
        let domain = HSTRING::from(cookie.domain.as_str());
        let path_str = if cookie.path.is_empty() {
            "/"
        } else {
            cookie.path.as_str()
        };
        let path = HSTRING::from(path_str);

        let wv_cookie = unsafe {
            manager.CreateCookie(
                PCWSTR::from_raw(name.as_ptr()),
                PCWSTR::from_raw(value.as_ptr()),
                PCWSTR::from_raw(domain.as_ptr()),
                PCWSTR::from_raw(path.as_ptr()),
            )
        };
        let Ok(wv_cookie) = wv_cookie else {
            continue;
        };

        unsafe {
            if let Some(exp) = cookie.expires.filter(|&e| e > 0) {
                let _ = wv_cookie.SetExpires(exp as f64);
            }
            let _ = wv_cookie.SetIsHttpOnly(cookie.http_only);
            let _ = wv_cookie.SetIsSecure(cookie.secure);

            let same_site = match cookie.same_site.trim().to_ascii_lowercase().as_str() {
                "none" | "no_restriction" => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
                "strict" => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT,
                _ => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
            };
            let _ = wv_cookie.SetSameSite(same_site);

            if manager.AddOrUpdateCookie(&wv_cookie).is_ok() {
                imported += 1;
            }
        }
    }

    Ok(imported)
}

/// Non-Windows stub for [`import_cookies_to_webview`].
#[cfg(not(target_os = "windows"))]
pub fn import_cookies_to_webview(
    _webview: &WebView,
    _cookies: &[ProfileCookie],
) -> Result<usize, String> {
    Ok(0)
}

// ---------------------------------------------------------------------------
// 5. Encrypted `.brprofile` Backup & Restore
// ---------------------------------------------------------------------------

/// Serializable proxy configuration stored inside an encrypted `.brprofile` backup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyBackupEntry {
    pub name: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

/// Complete profile payload serialized into an encrypted `.brprofile` archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileBackupPayload {
    pub version: u32,
    pub profile_name: String,
    pub color: String,
    pub tags: Vec<String>,
    pub notes: String,
    pub fingerprint_seed: i64,
    pub fingerprint_json: String,
    pub proxy: Option<ProxyBackupEntry>,
    pub cookies: Vec<ProfileCookie>,
}

/// Encrypts `payload` into a `.brprofile` binary blob using `passphrase`.
pub fn export_profile_backup(
    payload: &ProfileBackupPayload,
    passphrase: &str,
) -> Result<Vec<u8>, String> {
    if passphrase.is_empty() {
        return Err("backup passphrase must not be empty".to_string());
    }
    let plaintext = serde_json::to_vec(payload)
        .map_err(|e| format!("failed to serialize profile backup payload: {e}"))?;
    sync_core::crypto::encrypt_profile_backup(passphrase, &plaintext)
        .map_err(|e| format!("failed to encrypt profile backup: {e}"))
}

/// Decrypts and deserializes a `.brprofile` binary blob using `passphrase`.
pub fn import_profile_backup(
    bytes: &[u8],
    passphrase: &str,
) -> Result<ProfileBackupPayload, String> {
    if passphrase.is_empty() {
        return Err("backup passphrase must not be empty".to_string());
    }
    let plaintext = sync_core::crypto::decrypt_profile_backup(passphrase, bytes)
        .map_err(|e| format!("failed to decrypt profile backup: {e}"))?;
    serde_json::from_slice(&plaintext)
        .map_err(|e| format!("failed to deserialize profile backup payload: {e}"))
}

// ---------------------------------------------------------------------------
// 6. Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn profile_webview_data_dir_rejects_path_traversal_and_accepts_valid_ids() {
        assert!(profile_webview_data_dir("../evil").is_err());
        assert!(profile_webview_data_dir("..\\evil").is_err());
        assert!(profile_webview_data_dir("a/b").is_err());
        assert!(profile_webview_data_dir("a\\b").is_err());
        assert!(profile_webview_data_dir("").is_err());
        assert!(profile_webview_data_dir(&"a".repeat(65)).is_err());

        let dir = profile_webview_data_dir("work_profile-01").expect("valid profile id");
        assert_eq!(
            dir.file_name().and_then(|n| n.to_str()),
            Some("work_profile-01")
        );
    }

    #[test]
    fn profile_lock_acquires_blocks_second_and_reacquires_after_drop() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!(
            "browserrust_profile_lock_test_{}_{}",
            std::process::id(),
            unique
        ));

        let lock1 = ProfileLock::acquire(&test_dir).expect("first lock acquire should succeed");
        assert!(lock1.path().exists());

        let err = ProfileLock::acquire(&test_dir).unwrap_err();
        assert_eq!(err, "profile is already open in another window");

        drop(lock1);
        assert!(!test_dir.join("profile.lock").exists());

        let lock2 =
            ProfileLock::acquire(&test_dir).expect("re-acquire after drop should succeed");
        drop(lock2);

        let _ = fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn build_profile_browser_args_combines_proxy_webrtc_locale_and_cdp() {
        let mut fp = fingerprint_core::generate_fingerprint(42);
        fp.locale = "en-US".to_string();
        fp.webrtc_policy = fingerprint_core::WebRtcPolicy::DisableNonProxiedUdp;

        let args = build_profile_browser_args(
            Some("http://127.0.0.1:45678"),
            Some(&fp),
            Some(9222),
        );
        assert!(args.contains("--proxy-server=http://127.0.0.1:45678"));
        assert!(args.contains("--force-webrtc-ip-handling-policy=disable_non_proxied_udp"));
        assert!(args.contains("--lang=en-US"));
        assert!(args.contains("--remote-debugging-port=9222"));

        // Also accepts pre-prefixed --proxy-server= from LocalProxyForwarder::browser_arg()
        let prefixed = build_profile_browser_args(
            Some("--proxy-server=http://127.0.0.1:55555"),
            None,
            None,
        );
        assert_eq!(prefixed, "--proxy-server=http://127.0.0.1:55555");
    }

    #[test]
    fn cookies_json_and_netscape_roundtrip_including_httponly() {
        let cookies = vec![
            ProfileCookie {
                name: "session_id".to_string(),
                value: "abc123xyz".to_string(),
                domain: ".example.com".to_string(),
                path: "/".to_string(),
                expires: Some(1_893_456_000),
                http_only: true,
                secure: true,
                same_site: "Lax".to_string(),
            },
            ProfileCookie {
                name: "prefs".to_string(),
                value: "dark=1".to_string(),
                domain: "app.example.com".to_string(),
                path: "/settings".to_string(),
                expires: None,
                http_only: false,
                secure: false,
                same_site: "Lax".to_string(),
            },
        ];

        // JSON round-trip
        let json = serialize_cookies_json(&cookies).expect("serialize JSON");
        let parsed_json = parse_cookies_json(&json).expect("parse JSON");
        assert_eq!(parsed_json, cookies);

        // EditThisCookie / Cookie-Editor camelCase JSON compatibility
        let editor_json = r#"[
            {
                "name": "token",
                "value": "val_99",
                "domain": ".site.test",
                "path": "/api",
                "expirationDate": 1893456000.75,
                "httpOnly": true,
                "secure": true,
                "sameSite": "no_restriction"
            }
        ]"#;
        let parsed_editor = parse_cookies_json(editor_json).expect("parse EditThisCookie JSON");
        assert_eq!(parsed_editor.len(), 1);
        assert_eq!(parsed_editor[0].name, "token");
        assert_eq!(parsed_editor[0].expires, Some(1_893_456_000));
        assert!(parsed_editor[0].http_only);
        assert_eq!(parsed_editor[0].same_site, "None");

        // Netscape round-trip including #HttpOnly_
        let netscape = serialize_cookies_netscape(&cookies);
        assert!(netscape.contains("#HttpOnly_.example.com\tTRUE\t/\tTRUE\t1893456000\tsession_id\tabc123xyz"));
        assert!(netscape.contains("app.example.com\tFALSE\t/settings\tFALSE\t0\tprefs\tdark=1"));

        let parsed_netscape = parse_cookies_netscape(&netscape);
        assert_eq!(parsed_netscape, cookies);
    }

    #[test]
    fn profile_backup_roundtrip_and_wrong_passphrase_fails() {
        let payload = ProfileBackupPayload {
            version: PROFILE_BACKUP_VERSION,
            profile_name: "Shop US #1".to_string(),
            color: "#3b82f6".to_string(),
            tags: vec!["ecom".to_string(), "us".to_string()],
            notes: "Primary storefront account".to_string(),
            fingerprint_seed: 987_654_321,
            fingerprint_json: "{\"seed\":987654321}".to_string(),
            proxy: Some(ProxyBackupEntry {
                name: "US Residential".to_string(),
                scheme: "socks5".to_string(),
                host: "198.51.100.10".to_string(),
                port: 1080,
                username: "user1".to_string(),
                password: "secret-password".to_string(),
            }),
            cookies: vec![ProfileCookie {
                name: "sid".to_string(),
                value: "opaque-token".to_string(),
                domain: ".shop.example".to_string(),
                path: "/".to_string(),
                expires: Some(1_900_000_000),
                http_only: true,
                secure: true,
                same_site: "Strict".to_string(),
            }],
        };

        let encrypted =
            export_profile_backup(&payload, "correct-horse-battery-staple").expect("export backup");
        assert_eq!(&encrypted[..8], sync_core::crypto::PROFILE_BACKUP_MAGIC);

        let restored =
            import_profile_backup(&encrypted, "correct-horse-battery-staple")
                .expect("import backup");
        assert_eq!(restored, payload);

        let wrong_pass = import_profile_backup(&encrypted, "wrong-passphrase");
        assert!(wrong_pass.is_err());
    }
}
