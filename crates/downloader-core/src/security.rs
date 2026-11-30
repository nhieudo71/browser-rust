use std::path::{Component, Path, PathBuf};
use url::Url;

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

    // Prefix Windows reserved device names (Win32 checks the prefix before the first `.`).
    let first_stem = candidate.split('.').next().unwrap_or("");
    let upper_stem = first_stem.to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&upper_stem.as_str()) {
        candidate = format!("_{candidate}");
    }

    candidate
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
