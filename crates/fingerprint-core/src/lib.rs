//! Deterministic, internally consistent browser fingerprint generation, validation,
//! and dual-layer (CDP + JS init script) spoofing payload builders for BrowserRust.

mod generator;
mod payloads;
mod validator;

pub use generator::generate_fingerprint;
pub use payloads::{CdpCommand, build_cdp_commands, build_init_script};
pub use validator::validate_fingerprint;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by fingerprint helpers when structured error handling is preferred.
#[derive(Debug, Error)]
pub enum FingerprintError {
    #[error("fingerprint validation failed: {0:?}")]
    ValidationFailed(Vec<String>),
}

/// Host operating system family emulated by the fingerprint profile.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OsFamily {
    #[default]
    Windows11,
    Windows10,
}

/// Client Hints (`Sec-CH-UA`) brand and version pair.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct BrandVersion {
    pub brand: String,
    pub version: String,
}

/// Geographic coordinates used for `Emulation.setGeolocationOverride`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct GeoCoords {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
}

/// WebRTC IP handling policy applied to WebView2 / Chromium arguments.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WebRtcPolicy {
    #[default]
    DisableNonProxiedUdp,
    Disabled,
    DefaultPublicInterfaceOnly,
}

/// Complete, serializable browser fingerprint profile for a single browser profile/session.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FingerprintProfile {
    pub seed: u64,
    pub os_family: OsFamily,
    pub user_agent: String,
    pub app_version: String,
    pub platform: String,
    pub chrome_major: u16,
    pub chrome_full_version: String,
    pub sec_ch_ua_brands: Vec<BrandVersion>,
    pub platform_version: String,
    pub architecture: String,
    pub bitness: String,
    pub hardware_concurrency: u8,
    pub device_memory: u8,
    pub screen_width: u32,
    pub screen_height: u32,
    pub avail_width: u32,
    pub avail_height: u32,
    pub color_depth: u8,
    pub device_scale_factor: f64,
    pub webgl_vendor: String,
    pub webgl_renderer: String,
    pub canvas_noise_seed: u64,
    pub audio_noise_seed: u64,
    pub client_rects_noise_seed: u64,
    pub timezone: String,
    pub locale: String,
    pub languages: Vec<String>,
    pub geolocation: Option<GeoCoords>,
    pub webrtc_policy: WebRtcPolicy,
    pub fonts: Vec<String>,
}

impl FingerprintProfile {
    /// Aligns timezone, locale/languages, and geolocation with a verified proxy exit IP.
    pub fn apply_proxy_geo(
        &mut self,
        timezone: &str,
        country_code: Option<&str>,
        lat_lon: Option<(f64, f64)>,
    ) {
        let tz = timezone.trim();
        if !tz.is_empty() {
            self.timezone = tz.to_string();
        }

        if let Some((locale, langs)) = resolve_locale_for_geo(country_code, tz) {
            self.locale = locale.to_string();
            self.languages = langs.iter().map(|s| (*s).to_string()).collect();
        } else if self.languages.is_empty() || self.languages[0] != self.locale {
            self.languages = vec![self.locale.clone(), "en".to_string()];
        }

        self.geolocation = lat_lon.map(|(latitude, longitude)| GeoCoords {
            latitude,
            longitude,
            accuracy: 35.0,
        });
    }
}

/// Returns the Chromium / WebView2 command-line flag for the given `WebRtcPolicy`.
pub fn webrtc_browser_arg(policy: WebRtcPolicy) -> Option<&'static str> {
    match policy {
        WebRtcPolicy::DisableNonProxiedUdp => {
            Some("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
        }
        WebRtcPolicy::Disabled => {
            Some("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
        }
        WebRtcPolicy::DefaultPublicInterfaceOnly => {
            Some("--force-webrtc-ip-handling-policy=default_public_interface_only")
        }
    }
}

fn resolve_locale_for_geo(
    country_code: Option<&str>,
    timezone: &str,
) -> Option<(&'static str, &'static [&'static str])> {
    if let Some(cc) = country_code {
        let matched = match cc.trim().to_ascii_uppercase().as_str() {
            "US" => Some(("en-US", &["en-US", "en"][..])),
            "GB" | "UK" => Some(("en-GB", &["en-GB", "en"][..])),
            "CA" => Some(("en-CA", &["en-CA", "en", "fr-CA"][..])),
            "AU" => Some(("en-AU", &["en-AU", "en"][..])),
            "SG" => Some(("en-SG", &["en-SG", "en-US", "en"][..])),
            "VN" => Some(("vi-VN", &["vi-VN", "vi", "en-US", "en"][..])),
            "DE" => Some(("de-DE", &["de-DE", "de", "en-US", "en"][..])),
            "FR" => Some(("fr-FR", &["fr-FR", "fr", "en-US", "en"][..])),
            "JP" => Some(("ja-JP", &["ja-JP", "ja", "en-US", "en"][..])),
            "KR" => Some(("ko-KR", &["ko-KR", "ko", "en-US", "en"][..])),
            "NL" => Some(("nl-NL", &["nl-NL", "nl", "en-US", "en"][..])),
            "ES" => Some(("es-ES", &["es-ES", "es", "en-US", "en"][..])),
            "IT" => Some(("it-IT", &["it-IT", "it", "en-US", "en"][..])),
            "BR" => Some(("pt-BR", &["pt-BR", "pt", "en-US", "en"][..])),
            "IN" => Some(("en-IN", &["en-IN", "en", "hi-IN"][..])),
            "TH" => Some(("th-TH", &["th-TH", "th", "en-US", "en"][..])),
            "ID" => Some(("id-ID", &["id-ID", "id", "en-US", "en"][..])),
            "TW" => Some(("zh-TW", &["zh-TW", "zh", "en-US", "en"][..])),
            "HK" => Some(("zh-HK", &["zh-HK", "zh", "en-US", "en"][..])),
            "PL" => Some(("pl-PL", &["pl-PL", "pl", "en-US", "en"][..])),
            "SE" => Some(("sv-SE", &["sv-SE", "sv", "en-US", "en"][..])),
            _ => None,
        };
        if matched.is_some() {
            return matched;
        }
    }

    match timezone {
        "Asia/Ho_Chi_Minh" | "Asia/Saigon" => Some(("vi-VN", &["vi-VN", "vi", "en-US", "en"][..])),
        "Europe/London" => Some(("en-GB", &["en-GB", "en"][..])),
        "Europe/Berlin" => Some(("de-DE", &["de-DE", "de", "en-US", "en"][..])),
        "Europe/Paris" => Some(("fr-FR", &["fr-FR", "fr", "en-US", "en"][..])),
        "Asia/Tokyo" => Some(("ja-JP", &["ja-JP", "ja", "en-US", "en"][..])),
        "Asia/Seoul" => Some(("ko-KR", &["ko-KR", "ko", "en-US", "en"][..])),
        "Asia/Singapore" => Some(("en-SG", &["en-SG", "en-US", "en"][..])),
        "Australia/Sydney" | "Australia/Melbourne" => Some(("en-AU", &["en-AU", "en"][..])),
        tz if tz.starts_with("America/") => Some(("en-US", &["en-US", "en"][..])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_1000_seeds_all_validate() {
        for seed in 1..=1000 {
            let fp = generate_fingerprint(seed);
            let res = validate_fingerprint(&fp);
            assert!(
                res.is_ok(),
                "seed {} failed validation: {:?}",
                seed,
                res.err()
            );
            assert!(
                fp.device_memory >= fp.hardware_concurrency / 2,
                "seed {} has inconsistent memory {} for {} cores",
                seed,
                fp.device_memory,
                fp.hardware_concurrency
            );
        }
    }

    #[test]
    fn test_determinism_profile_cdp_and_init_script() {
        let a = generate_fingerprint(42_4242);
        let b = generate_fingerprint(42_4242);
        assert_eq!(a, b);
        assert_eq!(build_cdp_commands(&a), build_cdp_commands(&b));
        assert_eq!(build_init_script(&a), build_init_script(&b));

        let c = generate_fingerprint(42_4243);
        assert_ne!(a.canvas_noise_seed, c.canvas_noise_seed);
    }

    #[test]
    fn test_validator_rejects_contradictions() {
        // 1. Apple GPU on Windows
        let mut fp = generate_fingerprint(7);
        fp.webgl_renderer = "Apple M3 Pro".to_string();
        let errs = validate_fingerprint(&fp).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("apple")));

        // 2. Empty languages
        let mut fp = generate_fingerprint(7);
        fp.languages.clear();
        let errs = validate_fingerprint(&fp).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("languages")));

        // 3. avail > screen
        let mut fp = generate_fingerprint(7);
        fp.avail_width = fp.screen_width + 100;
        let errs = validate_fingerprint(&fp).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("avail dimensions")));

        // 4. Mismatched Chrome version in UA and brands
        let mut fp = generate_fingerprint(7);
        fp.chrome_major = 199;
        fp.chrome_full_version = "199.0.0.1".to_string();
        let errs = validate_fingerprint(&fp).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("user_agent")));
        assert!(errs.iter().any(|e| e.contains("sec_ch_ua_brands")));

        // 5. Invalid platform & timezone
        let mut fp = generate_fingerprint(7);
        fp.platform = "MacIntel".to_string();
        fp.timezone = "EST".to_string();
        let errs = validate_fingerprint(&fp).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("Win32")));
        assert!(errs.iter().any(|e| e.contains("timezone")));
    }

    #[test]
    fn test_apply_proxy_geo_updates_cleanly_and_stays_valid() {
        let mut fp = generate_fingerprint(123);
        fp.apply_proxy_geo("Asia/Ho_Chi_Minh", Some("VN"), Some((10.8231, 106.6297)));
        assert_eq!(fp.timezone, "Asia/Ho_Chi_Minh");
        assert_eq!(fp.locale, "vi-VN");
        assert_eq!(fp.languages[0], "vi-VN");
        let geo = fp.geolocation.as_ref().expect("geolocation should be set");
        assert!((geo.latitude - 10.8231).abs() < 1e-6);
        assert!((geo.longitude - 106.6297).abs() < 1e-6);
        assert!(validate_fingerprint(&fp).is_ok());

        // Switching to another proxy with no lat/lon clears stale geolocation
        fp.apply_proxy_geo("Europe/London", Some("GB"), None);
        assert_eq!(fp.timezone, "Europe/London");
        assert_eq!(fp.locale, "en-GB");
        assert!(fp.geolocation.is_none());
        assert!(validate_fingerprint(&fp).is_ok());
    }

    #[test]
    fn test_build_cdp_commands_valid_json() {
        let mut fp = generate_fingerprint(99);
        let cmds_no_geo = build_cdp_commands(&fp);
        assert_eq!(cmds_no_geo.len(), 4);

        fp.apply_proxy_geo("America/New_York", Some("US"), Some((40.7128, -74.0060)));
        let cmds = build_cdp_commands(&fp);
        assert_eq!(cmds.len(), 5);

        let methods: Vec<&str> = cmds.iter().map(|c| c.method.as_str()).collect();
        assert_eq!(
            methods,
            vec![
                "Emulation.setUserAgentOverride",
                "Emulation.setTimezoneOverride",
                "Emulation.setLocaleOverride",
                "Emulation.setHardwareConcurrencyOverride",
                "Emulation.setGeolocationOverride",
            ]
        );

        for cmd in &cmds {
            let parsed: serde_json::Value = serde_json::from_str(&cmd.params_json)
                .unwrap_or_else(|e| panic!("invalid JSON for {}: {}", cmd.method, e));
            assert!(parsed.is_object());
        }

        let ua_json: serde_json::Value = serde_json::from_str(&cmds[0].params_json).unwrap();
        assert_eq!(ua_json["userAgent"], fp.user_agent);
        assert_eq!(ua_json["platform"], "Win32");
        assert_eq!(ua_json["userAgentMetadata"]["platform"], "Windows");
    }

    #[test]
    fn test_build_init_script_contents_and_escaping() {
        let mut fp = generate_fingerprint(555);
        // Inject quotes into renderer to ensure JSON serialization escapes safely
        fp.webgl_renderer =
            "ANGLE (NVIDIA, NVIDIA GeForce \"RTX\" 4070 Direct3D11, D3D11)".to_string();
        let script = build_init_script(&fp);

        assert!(script.starts_with("(() => {"));
        assert!(script.contains("[native code]"));
        assert!(script.contains("Function.prototype"));
        assert!(script.contains("WeakMap"));
        assert!(script.contains(&fp.canvas_noise_seed.to_string()));
        assert!(script.contains(&fp.audio_noise_seed.to_string()));
        assert!(script.contains(&fp.client_rects_noise_seed.to_string()));
        assert!(script.contains("37445"));
        assert!(script.contains("37446"));
        assert!(script.contains("\\\"RTX\\\""));
        assert!(script.contains("navigator") || script.contains("Navigator.prototype"));
    }

    #[test]
    fn test_webrtc_browser_arg() {
        assert_eq!(
            webrtc_browser_arg(WebRtcPolicy::DisableNonProxiedUdp),
            Some("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
        );
        assert_eq!(
            webrtc_browser_arg(WebRtcPolicy::DefaultPublicInterfaceOnly),
            Some("--force-webrtc-ip-handling-policy=default_public_interface_only")
        );
        assert!(webrtc_browser_arg(WebRtcPolicy::Disabled).is_some());
    }
}
