use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::AiError;

/// Supported BYOK AI providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    Gemini,
    Claude,
    Agnes,
    #[serde(rename = "openai", alias = "open_ai")]
    OpenAi,
}

impl AiProviderKind {
    /// All supported providers in default display order.
    pub const ALL: [AiProviderKind; 4] = [
        AiProviderKind::Gemini,
        AiProviderKind::Claude,
        AiProviderKind::Agnes,
        AiProviderKind::OpenAi,
    ];

    /// Stable lowercase wire identifier used in storage and IPC.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::Claude => "claude",
            Self::Agnes => "agnes",
            Self::OpenAi => "openai",
        }
    }

    /// Human-readable provider name for UI display.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini",
            Self::Claude => "Claude",
            Self::Agnes => "Agnes",
            Self::OpenAi => "OpenAI",
        }
    }

    /// Default upstream API base URL for this provider.
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::Claude => "https://api.anthropic.com/v1",
            Self::Agnes => "https://apihub.agnes-ai.com/v1",
            Self::OpenAi => "https://api.openai.com/v1",
        }
    }
}

impl fmt::Display for AiProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AiProviderKind {
    type Err = AiError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "gemini" => Ok(Self::Gemini),
            "claude" | "anthropic" => Ok(Self::Claude),
            "agnes" => Ok(Self::Agnes),
            "openai" | "open_ai" | "open-ai" => Ok(Self::OpenAi),
            other => Err(AiError::InvalidProvider(other.to_string())),
        }
    }
}

/// Returns true if the parsed URL is an explicit loopback HTTP endpoint.
pub(crate) fn is_loopback_http(url: &Url) -> bool {
    url.scheme() == "http" && is_loopback_host(url.host())
}

fn is_loopback_host(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip == Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// Validates and normalizes an AI provider base URL.
///
/// Rules:
/// - Rejects control characters, empty strings, embedded credentials (`user:pass@`),
///   query strings, fragments, and non-HTTP(S) schemes (`file://`, `javascript:`, `ftp://`).
/// - Allows `https://` URLs with a valid host.
/// - Allows `http://` strictly for loopback hosts (`localhost`, `127.0.0.1`, `[::1]`).
/// - Strips whitespace and trailing `/` characters.
pub fn validate_base_url(raw: &str) -> Result<String, AiError> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(AiError::InvalidBaseUrl(
            "base URL contains invalid control characters".to_string(),
        ));
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AiError::InvalidBaseUrl(
            "base URL must not be empty".to_string(),
        ));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|err| AiError::InvalidBaseUrl(format!("malformed URL: {err}")))?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AiError::InvalidBaseUrl(
            "base URL must not contain embedded credentials".to_string(),
        ));
    }

    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(AiError::InvalidBaseUrl(
            "base URL must not contain query parameters or fragments".to_string(),
        ));
    }

    match parsed.scheme() {
        "https" => {
            if parsed.host().is_none() {
                return Err(AiError::InvalidBaseUrl(
                    "https base URL must include a host".to_string(),
                ));
            }
        }
        "http" => {
            if !is_loopback_host(parsed.host()) {
                return Err(AiError::InvalidBaseUrl(
                    "plain http:// is only allowed for loopback hosts (localhost, 127.0.0.1, [::1])"
                        .to_string(),
                ));
            }
        }
        scheme => {
            return Err(AiError::InvalidBaseUrl(format!(
                "unsupported URL scheme '{scheme}'; only https:// or loopback http:// is allowed"
            )));
        }
    }

    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// Masks an API key so raw secret material is never exposed to the UI.
///
/// Examples:
/// - `""` -> `""`
/// - `"abcd"` -> `"••••"`
/// - `"12345678"` -> `"••••5678"`
/// - `"sk-1234567890abcd"` -> `"sk-••••abcd"`
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let len = chars.len();
    if len <= 4 {
        return "••••".to_string();
    }

    let last4: String = chars[len - 4..].iter().collect();
    if len <= 8 {
        return format!("••••{last4}");
    }

    const KNOWN_PREFIXES: [&str; 5] = ["sk-ant-", "sk-proj-", "sk-", "AIza", "ag-"];
    let prefix = KNOWN_PREFIXES
        .iter()
        .find(|p| trimmed.starts_with(**p) && p.chars().count() + 4 < len)
        .map(|p| (*p).to_string())
        .unwrap_or_else(|| chars[..3].iter().collect());

    format!("{prefix}••••{last4}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_metadata_and_parsing() {
        assert_eq!(AiProviderKind::Gemini.as_str(), "gemini");
        assert_eq!(AiProviderKind::Claude.as_str(), "claude");
        assert_eq!(AiProviderKind::Agnes.as_str(), "agnes");
        assert_eq!(AiProviderKind::OpenAi.as_str(), "openai");

        assert_eq!(
            AiProviderKind::Gemini.default_base_url(),
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(
            AiProviderKind::Claude.default_base_url(),
            "https://api.anthropic.com/v1"
        );
        assert_eq!(
            AiProviderKind::Agnes.default_base_url(),
            "https://apihub.agnes-ai.com/v1"
        );
        assert_eq!(
            AiProviderKind::OpenAi.default_base_url(),
            "https://api.openai.com/v1"
        );

        assert_eq!(AiProviderKind::from_str("Gemini").unwrap(), AiProviderKind::Gemini);
        assert_eq!(AiProviderKind::from_str("claude").unwrap(), AiProviderKind::Claude);
        assert_eq!(AiProviderKind::from_str("agnes").unwrap(), AiProviderKind::Agnes);
        assert_eq!(AiProviderKind::from_str("openai").unwrap(), AiProviderKind::OpenAi);
        assert_eq!(AiProviderKind::from_str("open_ai").unwrap(), AiProviderKind::OpenAi);
        assert!(AiProviderKind::from_str("unknown").is_err());

        let json = serde_json::to_string(&AiProviderKind::OpenAi).unwrap();
        assert_eq!(json, "\"openai\"");
        assert_eq!(
            serde_json::from_str::<AiProviderKind>("\"open_ai\"").unwrap(),
            AiProviderKind::OpenAi
        );
    }

    #[test]
    fn validate_base_url_allows_https_and_loopback_http() {
        assert_eq!(
            validate_base_url("  https://api.openai.com/v1///  ").unwrap(),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            validate_base_url("https://custom.agnes-proxy.example/openai/v1/").unwrap(),
            "https://custom.agnes-proxy.example/openai/v1"
        );
        assert_eq!(
            validate_base_url("http://localhost:11434/v1/").unwrap(),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            validate_base_url("http://127.0.0.1:8000/v1").unwrap(),
            "http://127.0.0.1:8000/v1"
        );
        assert_eq!(
            validate_base_url("http://[::1]:8080/v1/").unwrap(),
            "http://[::1]:8080/v1"
        );
    }

    #[test]
    fn validate_base_url_rejects_unsafe_inputs() {
        assert!(validate_base_url("").is_err());
        assert!(validate_base_url("   ").is_err());
        assert!(validate_base_url("https://api.openai.com/v1\n").is_err());
        assert!(validate_base_url("https://api.openai.com/v1\x00").is_err());
        assert!(validate_base_url("https://user:secret@api.openai.com/v1").is_err());
        assert!(validate_base_url("https://user@api.openai.com/v1").is_err());
        assert!(validate_base_url("https://api.openai.com/v1?foo=bar").is_err());
        assert!(validate_base_url("https://api.openai.com/v1#frag").is_err());
        assert!(validate_base_url("http://example.com/v1").is_err());
        assert!(validate_base_url("http://192.168.1.10:8080/v1").is_err());
        assert!(validate_base_url("http://0.0.0.0:8080/v1").is_err());
        assert!(validate_base_url("file:///C:/Windows/System32").is_err());
        assert!(validate_base_url("javascript:alert(1)").is_err());
        assert!(validate_base_url("ftp://files.example.com/v1").is_err());
    }

    #[test]
    fn mask_api_key_never_exposes_raw_secret() {
        assert_eq!(mask_api_key(""), "");
        assert_eq!(mask_api_key("   "), "");
        assert_eq!(mask_api_key("ab"), "••••");
        assert_eq!(mask_api_key("abcd"), "••••");
        assert_eq!(mask_api_key("12345678"), "••••5678");
        assert_eq!(mask_api_key("sk-1234567890abcd"), "sk-••••abcd");
        assert_eq!(mask_api_key("sk-ant-api03-xyz9876"), "sk-ant-••••9876");
        assert_eq!(mask_api_key("AIzaSyD123456789"), "AIza••••6789");
        assert_eq!(mask_api_key("ag-custom-key-wxyz"), "ag-••••wxyz");
        assert_eq!(mask_api_key("customtoken1234"), "cus••••1234");
        // Short prefixed key still keeps at least one char masked
        let short_prefixed = "sk-ant-12";
        let masked = mask_api_key(short_prefixed);
        assert_ne!(masked, short_prefixed);
        assert!(masked.contains("••••"));
    }
}
