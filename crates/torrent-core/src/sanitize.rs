use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};

use url::{Host, Url};

use crate::TorrentError;

/// Maximum sanitized length per path segment to prevent Windows `MAX_PATH` issues.
const MAX_COMPONENT_CHARS: usize = 180;

/// Windows reserved device names (case-insensitive, matched before the first `.`).
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_illegal_char(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// Validates and sanitizes a single relative path component from torrent metadata.
///
/// Returns `None` if the component is empty, `.` or `..`, contains control/null
/// characters, contains Windows illegal characters (`< > : " / \ | ? *`), or matches
/// a Windows reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`).
pub fn sanitize_path_component(comp: &str) -> Option<String> {
    if comp.chars().any(|c| c.is_control()) {
        return None;
    }

    if comp.chars().any(is_windows_illegal_char) {
        return None;
    }

    // Win32 strips trailing spaces and dots, which could alias reserved names or `.`/`..`.
    let trimmed = comp.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed != comp || trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }

    if trimmed.chars().count() > MAX_COMPONENT_CHARS {
        return None;
    }

    let first_stem = trimmed.split('.').next().unwrap_or("");
    let upper_stem = first_stem.trim_end().to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&upper_stem.as_str()) {
        return None;
    }

    Some(trimmed.to_string())
}

/// Validates a relative torrent file path against `base_dir`, rejecting any traversal
/// (`..`), drive prefixes (`C:`), UNC paths (`\\`), leading slashes, illegal characters,
/// control/null characters, and Windows reserved device names.
///
/// Returns the safe joined path strictly inside `base_dir`.
pub fn sanitize_relative_path(base_dir: &Path, raw_rel: &str) -> Result<PathBuf, TorrentError> {
    if base_dir.as_os_str().is_empty() {
        return Err(TorrentError::PathTraversal(
            "Destination directory is empty".to_string(),
        ));
    }

    if raw_rel.is_empty() {
        return Err(TorrentError::PathTraversal(
            "Relative torrent path is empty".to_string(),
        ));
    }

    if raw_rel.chars().any(|c| c.is_control()) {
        return Err(TorrentError::PathTraversal(
            "Torrent path contains control or null characters".to_string(),
        ));
    }

    if raw_rel.starts_with('/') || raw_rel.starts_with('\\') {
        return Err(TorrentError::PathTraversal(format!(
            "Torrent path cannot start with a slash or UNC prefix: {raw_rel}"
        )));
    }

    if raw_rel.contains(':') {
        return Err(TorrentError::PathTraversal(format!(
            "Torrent path cannot contain drive letters or colons: {raw_rel}"
        )));
    }

    let mut clean_rel = PathBuf::new();
    let mut segment_count = 0usize;

    for raw_seg in raw_rel.split(['/', '\\']) {
        if raw_seg.is_empty() {
            return Err(TorrentError::PathTraversal(format!(
                "Torrent path contains empty segment: {raw_rel}"
            )));
        }
        let safe_seg = sanitize_path_component(raw_seg).ok_or_else(|| {
            TorrentError::PathTraversal(format!(
                "Unsafe path component '{raw_seg}' in torrent path: {raw_rel}"
            ))
        })?;
        clean_rel.push(safe_seg);
        segment_count += 1;
    }

    if segment_count == 0
        || clean_rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(TorrentError::PathTraversal(format!(
            "Torrent path did not resolve to normal relative components: {raw_rel}"
        )));
    }

    let dest = base_dir.join(&clean_rel);

    if !dest.starts_with(base_dir) || dest == base_dir {
        return Err(TorrentError::PathTraversal(format!(
            "Resolved torrent path escapes base directory: {}",
            dest.display()
        )));
    }

    // If base_dir already exists on disk, ensure neither the target leaf nor any existing
    // parent is a symlink/junction escaping base_dir.
    if let Ok(canon_base) = std::fs::canonicalize(base_dir) {
        if let Ok(meta) = std::fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() {
                return Err(TorrentError::PathTraversal(format!(
                    "Target torrent file cannot be a symlink: {}",
                    dest.display()
                )));
            }
            if let Ok(canon_dest) = std::fs::canonicalize(&dest)
                && !canon_dest.starts_with(&canon_base)
            {
                return Err(TorrentError::PathTraversal(format!(
                    "Canonicalized target escapes base directory: {}",
                    canon_dest.display()
                )));
            }
        }
        let mut probe = dest.as_path();
        while let Some(parent) = probe.parent() {
            if parent.exists() {
                if let Ok(canon_parent) = std::fs::canonicalize(parent)
                    && !canon_parent.starts_with(&canon_base)
                {
                    return Err(TorrentError::PathTraversal(format!(
                        "Canonicalized parent escapes base directory: {}",
                        canon_parent.display()
                    )));
                }
                break;
            }
            probe = parent;
        }
    }

    Ok(dest)
}

fn is_non_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || is_cgnat
}

fn is_non_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_non_public_ipv4(v4);
    }
    let segs = ip.segments();
    let is_ula = (segs[0] & 0xfe00) == 0xfc00;
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
    ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || is_ula || is_link_local
}

fn is_disallowed_tracker_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return true;
    };
    if !matches!(parsed.scheme(), "http" | "https" | "udp" | "ws" | "wss") {
        return true;
    }
    match parsed.host() {
        Some(Host::Domain(d)) => {
            let lower = d.trim_end_matches('.').to_ascii_lowercase();
            lower == "localhost"
                || lower.ends_with(".localhost")
                || lower == "local"
                || lower.ends_with(".local")
                || lower.parse::<IpAddr>().is_ok_and(|ip| match ip {
                    IpAddr::V4(v4) => is_non_public_ipv4(v4),
                    IpAddr::V6(v6) => is_non_public_ipv6(v6),
                })
        }
        Some(Host::Ipv4(v4)) => is_non_public_ipv4(v4),
        Some(Host::Ipv6(v6)) => is_non_public_ipv6(v6),
        None => true,
    }
}

/// Validates that `raw` is a syntactically valid `magnet:?` URI containing an
/// `xt=urn:btih:` (40-char hex or 32-char base32) or `xt=urn:btmh:` (v2 multihash)
/// parameter and zero control characters.
///
/// Returns a normalized `magnet:?...` string suitable for `librqbit`.
pub fn validate_magnet_uri(raw: &str) -> Result<String, TorrentError> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(TorrentError::InvalidMagnet(
            "Magnet URI contains control characters".to_string(),
        ));
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TorrentError::InvalidMagnet("Magnet URI is empty".to_string()));
    }

    let lower_prefix = trimmed.get(..8).map(|p| p.to_ascii_lowercase());
    if lower_prefix.as_deref() != Some("magnet:?") {
        return Err(TorrentError::InvalidMagnet(
            "URI must start with magnet:?".to_string(),
        ));
    }

    // Normalize scheme to lowercase `magnet:` because `librqbit` checks `starts_with("magnet:")`.
    let normalized_scheme = format!("magnet:{}", &trimmed[7..]);

    let parsed = Url::parse(&normalized_scheme)
        .map_err(|e| TorrentError::InvalidMagnet(format!("Invalid magnet URL: {e}")))?;

    if parsed.scheme() != "magnet" {
        return Err(TorrentError::InvalidMagnet(
            "Expected magnet scheme".to_string(),
        ));
    }

    let mut has_valid_xt = false;
    let mut saw_xt = false;

    for (key, value) in parsed.query_pairs() {
        if key == "tr" && is_disallowed_tracker_url(value.as_ref()) {
            return Err(TorrentError::InvalidMagnet(format!(
                "Disallowed tracker URL in magnet URI: {}",
                value.as_ref()
            )));
        }
        if key == "dn" && !value.is_empty() && sanitize_path_component(value.as_ref()).is_none() {
            return Err(TorrentError::InvalidMagnet(format!(
                "Unsafe display name (dn) in magnet URI: {}",
                value.as_ref()
            )));
        }
        if key == "xt" {
            saw_xt = true;
            let val = value.as_ref();
            let lower_val = val.to_ascii_lowercase();
            if let Some(hash) = lower_val.strip_prefix("urn:btih:") {
                let is_hex_40 = hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
                let is_base32_32 = hash.len() == 32
                    && hash
                        .bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'));
                if is_hex_40 || is_base32_32 {
                    has_valid_xt = true;
                } else {
                    return Err(TorrentError::InvalidMagnet(format!(
                        "Invalid btih info-hash length or encoding: {val}"
                    )));
                }
            } else if let Some(hash) = lower_val.strip_prefix("urn:btmh:") {
                // BitTorrent v2 multihash: 0x1220 (sha2-256) + 64 hex chars = 68 hex chars.
                let is_v2_hex =
                    hash.starts_with("1220") && hash.len() == 68 && hash.bytes().all(|b| b.is_ascii_hexdigit());
                if is_v2_hex {
                    has_valid_xt = true;
                } else {
                    return Err(TorrentError::InvalidMagnet(format!(
                        "Invalid btmh info-hash: {val}"
                    )));
                }
            } else {
                return Err(TorrentError::InvalidMagnet(format!(
                    "Unsupported xt URN: {val}"
                )));
            }
        }
    }

    if !saw_xt || !has_valid_xt {
        return Err(TorrentError::InvalidMagnet(
            "Magnet URI is missing a valid xt=urn:btih: or xt=urn:btmh: parameter".to_string(),
        ));
    }

    Ok(normalized_scheme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_relative_path_blocks_traversal_and_unsafe_paths() {
        let base = PathBuf::from(r"C:\Users\Demo\Downloads");

        assert!(sanitize_relative_path(&base, "../../Windows/System32/evil.dll").is_err());
        assert!(sanitize_relative_path(&base, "..\\..\\Windows\\System32\\evil.dll").is_err());
        assert!(sanitize_relative_path(&base, "sub/../../evil.dll").is_err());
        assert!(sanitize_relative_path(&base, r"C:\evil.exe").is_err());
        assert!(sanitize_relative_path(&base, "D:evil.exe").is_err());
        assert!(sanitize_relative_path(&base, r"\\server\share\x").is_err());
        assert!(sanitize_relative_path(&base, "/etc/passwd").is_err());
        assert!(sanitize_relative_path(&base, "\\Windows\\win.ini").is_err());
        assert!(sanitize_relative_path(&base, "CON").is_err());
        assert!(sanitize_relative_path(&base, "con.txt").is_err());
        assert!(sanitize_relative_path(&base, "folder/NUL").is_err());
        assert!(sanitize_relative_path(&base, "COM1").is_err());
        assert!(sanitize_relative_path(&base, "LPT9.iso").is_err());
        assert!(sanitize_relative_path(&base, "CON .txt").is_err());
        assert!(sanitize_relative_path(&base, "sub/file ").is_err());
        assert!(sanitize_relative_path(&base, "evil\0.txt").is_err());
        assert!(sanitize_relative_path(&base, "evil\x07.txt").is_err());
        assert!(sanitize_relative_path(&base, "bad<name>.txt").is_err());
        assert!(sanitize_relative_path(&base, "").is_err());

        let ok_single = sanitize_relative_path(&base, "ubuntu-24.04-desktop-amd64.iso")
            .expect("valid single filename");
        assert_eq!(ok_single, base.join("ubuntu-24.04-desktop-amd64.iso"));

        let ok_nested = sanitize_relative_path(&base, "Ubuntu/24.04/README.txt")
            .expect("valid nested relative path");
        assert_eq!(ok_nested, base.join("Ubuntu").join("24.04").join("README.txt"));
        assert!(ok_nested.starts_with(&base));
    }

    #[test]
    fn sanitize_path_component_blocks_reserved_and_illegal_components() {
        assert_eq!(sanitize_path_component("CON"), None);
        assert_eq!(sanitize_path_component("prn.log"), None);
        assert_eq!(sanitize_path_component(".."), None);
        assert_eq!(sanitize_path_component("."), None);
        assert_eq!(sanitize_path_component("a/b"), None);
        assert_eq!(sanitize_path_component("a\\b"), None);
        assert_eq!(sanitize_path_component("C:"), None);
        assert_eq!(sanitize_path_component("bad\0name"), None);
        assert_eq!(sanitize_path_component("bad?name"), None);
        assert_eq!(sanitize_path_component("   "), None);
        assert_eq!(
            sanitize_path_component("valid-file.iso"),
            Some("valid-file.iso".to_string())
        );
    }

    #[test]
    fn validate_magnet_uri_accepts_valid_and_rejects_malformed() {
        let hex_magnet =
            "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&dn=Ubuntu";
        assert_eq!(
            validate_magnet_uri(hex_magnet).expect("valid 40-char hex btih"),
            hex_magnet
        );

        let base32_magnet =
            "  MAGNET:?xt=urn:btih:ZK2QOSKNALV3CF4LHDZO5V56FEOIHOEC&dn=Test  ";
        let normalized = validate_magnet_uri(base32_magnet).expect("valid 32-char base32 btih");
        assert!(normalized.starts_with("magnet:?"));

        let v2_magnet = "magnet:?xt=urn:btmh:1220caf1e1c30e81cb361b9ee167c4aa64228a7fa4fa9f6105232b28ad099f3a302e&dn=v2";
        assert!(validate_magnet_uri(v2_magnet).is_ok());

        assert!(validate_magnet_uri("https://example.com/file.torrent").is_err());
        assert!(validate_magnet_uri("javascript:alert(1)").is_err());
        assert!(validate_magnet_uri("magnet:?dn=MissingHash").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:btih:short").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:sha1:abc").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862\n").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862\0").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&tr=http://127.0.0.1:8080/announce").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&tr=http://169.254.169.254/latest").is_err());
        assert!(validate_magnet_uri("magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&tr=https://tracker.opentrackr.org:1337/announce").is_ok());
    }
}
