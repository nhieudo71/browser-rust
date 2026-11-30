use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use url::{Host, Url};

use crate::DownloadError;

/// Maximum sanitized filename length (in Unicode scalar values) to stay well
/// within Windows `MAX_PATH` limits even inside nested Downloads directories.
pub const MAX_FILENAME_CHARS: usize = 180;

/// Default fallback filename when the sanitized input is empty.
pub const DEFAULT_FILENAME: &str = "download.bin";

/// Windows reserved device names (case-insensitive, matched against the stem
/// before the first `.` as required by Win32 path rules).
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validates that `raw` is a syntactically valid `http://` or `https://` URL
/// without control characters or disallowed schemes (`file:`, `javascript:`,
/// `magnet:`, `data:`, `ftp:`, etc.).
pub fn validate_http_url(raw: &str) -> Result<Url, DownloadError> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(DownloadError::InvalidUrl(
            "URL contains control characters".to_string(),
        ));
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DownloadError::InvalidUrl("URL is empty".to_string()));
    }

    let parsed =
        Url::parse(trimmed).map_err(|e| DownloadError::InvalidUrl(format!("{trimmed}: {e}")))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(DownloadError::UnsupportedScheme(other.to_string()));
        }
    }

    if !parsed.has_host() {
        return Err(DownloadError::InvalidUrl(format!(
            "URL is missing host: {trimmed}"
        )));
    }

    // Defense in depth: ensure serialized URL cannot be interpreted as a CLI flag.
    let serialized = parsed.as_str();
    if !(serialized.starts_with("http://") || serialized.starts_with("https://")) {
        return Err(DownloadError::InvalidUrl(
            "URL did not serialize with http:// or https://".to_string(),
        ));
    }

    Ok(parsed)
}

/// Sanitizes an untrusted filename for safe storage on Windows & POSIX filesystems:
/// - Strips traversal sequences (`..`), control characters, quotes, and path separators.
/// - Replaces Windows forbidden filename characters (`< > : " / \ | ? *`) with `_`.
/// - Trims leading/trailing whitespace and dots.
/// - Prefixes Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`).
/// - Clamps total length to [`MAX_FILENAME_CHARS`] while preserving any file extension.
/// - Falls back to `"download.bin"` if the result is empty.
pub fn sanitize_filename(raw: &str) -> String {
    // Remove control characters and quotes first.
    let mut cleaned: String = raw
        .chars()
        .filter(|&c| !c.is_control() && c != '"' && c != '\'')
        .collect();

    // Neutralize any path traversal sequences (`../`, `..\`, `..`).
    while cleaned.contains("..") {
        cleaned = cleaned.replace("../", "");
        cleaned = cleaned.replace("..\\", "");
        cleaned = cleaned.replace("..", "");
    }

    // Replace path separators and Windows illegal characters with `_`.
    cleaned = cleaned
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();

    // Collapse runs of underscores only at boundaries, and trim spaces/dots.
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    let trimmed = trimmed.trim_start_matches('_').trim_matches(|c: char| c.is_whitespace() || c == '.');

    if trimmed.is_empty() {
        return DEFAULT_FILENAME.to_string();
    }

    // Clamp length while preserving the file extension if present.
    let mut candidate = clamp_filename_length(trimmed, MAX_FILENAME_CHARS);

    // Trim trailing spaces/dots again in case clamping exposed one.
    candidate = candidate
        .trim_end_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string();

    if candidate.is_empty() {
        return DEFAULT_FILENAME.to_string();
    }

    // Prefix Windows reserved device names (Win32 checks the prefix before the first `.`,
    // stripping any trailing spaces before the dot).
    let first_stem = candidate.split('.').next().unwrap_or("");
    let upper_stem = first_stem.trim_end().to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&upper_stem.as_str()) {
        candidate = format!("_{candidate}");
    }

    candidate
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

/// Returns `true` if `url` targets `localhost`, `*.localhost`, loopback, RFC1918,
/// link-local (`169.254/16`), CGNAT, or other non-public IP ranges.
pub fn is_private_or_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower == "localhost"
                || lower.ends_with(".localhost")
                || lower == "local"
                || lower.ends_with(".local")
            {
                return true;
            }
            if let Ok(ip) = lower.parse::<IpAddr>() {
                return match ip {
                    IpAddr::V4(v4) => is_non_public_ipv4(v4),
                    IpAddr::V6(v6) => is_non_public_ipv6(v6),
                };
            }
            false
        }
        Some(Host::Ipv4(v4)) => is_non_public_ipv4(v4),
        Some(Host::Ipv6(v6)) => is_non_public_ipv6(v6),
        None => true,
    }
}

/// Resolves the OS system `curl.exe` path so Windows never loads an untrusted `curl.exe` from CWD.
pub fn resolve_system_curl() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        for var in ["SystemRoot", "WINDIR"] {
            if let Some(root) = std::env::var_os(var)
                && !root.is_empty()
            {
                let candidate = PathBuf::from(root).join("System32").join("curl.exe");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        PathBuf::from(r"C:\Windows\System32\curl.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("curl")
    }
}

/// Writes the Windows Mark-of-the-Web (`:Zone.Identifier` ADS with `ZoneId=3`) onto `path`.
pub fn write_mark_of_the_web(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let mut ads = path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(ads), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
}

fn clamp_filename_length(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }

    // Preserve a reasonable extension (up to 16 chars including the dot).
    if let Some(dot_idx) = name.rfind('.') {
        let (stem, ext) = name.split_at(dot_idx);
        let ext_len = ext.chars().count();
        if !stem.is_empty() && ext_len > 1 && ext_len <= 16 && max_chars > ext_len {
            let max_stem = max_chars - ext_len;
            let truncated_stem: String = stem.chars().take(max_stem).collect();
            return format!("{truncated_stem}{ext}");
        }
    }

    name.chars().take(max_chars).collect()
}

/// Resolves a unique, non-overwriting output path inside `dest_dir` for `filename`,
/// guaranteeing that the resulting path stays strictly inside `dest_dir`.
pub fn resolve_output_path(dest_dir: &Path, filename: &str) -> Result<PathBuf, DownloadError> {
    if dest_dir.as_os_str().is_empty() {
        return Err(DownloadError::PathTraversal(
            "Destination directory is empty".to_string(),
        ));
    }

    let safe_name = sanitize_filename(filename);

    // Ensure sanitized name is strictly a single normal path component.
    let mut comps = Path::new(&safe_name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => {
            return Err(DownloadError::PathTraversal(format!(
                "Sanitized filename is not a single normal component: {safe_name}"
            )));
        }
    }

    let (stem, ext) = split_stem_and_ext(&safe_name);

    for attempt in 0u32..=10_000 {
        let candidate_name = if attempt == 0 {
            safe_name.clone()
        } else if ext.is_empty() {
            format!("{stem} ({attempt})")
        } else {
            format!("{stem} ({attempt}).{ext}")
        };

        let candidate_path = dest_dir.join(&candidate_name);

        // Verify the joined path stays directly inside `dest_dir`.
        if candidate_path.parent() != Some(dest_dir) {
            return Err(DownloadError::PathTraversal(format!(
                "Resolved path escapes destination directory: {}",
                candidate_path.display()
            )));
        }

        if !candidate_path.exists() {
            return Ok(candidate_path);
        }
    }

    Err(DownloadError::PathTraversal(format!(
        "Could not allocate unique filename for {safe_name} in {}",
        dest_dir.display()
    )))
}

fn split_stem_and_ext(filename: &str) -> (&str, &str) {
    match filename.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < filename.len() => (&filename[..idx], &filename[idx + 1..]),
        _ => (filename, ""),
    }
}

/// Derives a sanitized filename from a validated HTTP(S) URL's path, falling back
/// to [`DEFAULT_FILENAME`] when the URL has no usable filename segment.
pub fn filename_from_url(url: &Url) -> String {
    let raw = url
        .path_segments()
        .and_then(|mut segs| segs.rfind(|s| !s.is_empty()))
        .unwrap_or(DEFAULT_FILENAME);
    sanitize_filename(raw)
}
