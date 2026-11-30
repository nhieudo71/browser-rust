use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::security::{resolve_system_curl, validate_http_url};
use crate::DownloadError;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_PLAYLIST_BYTES: u64 = 2 * 1024 * 1024;

/// A single selectable quality variant from an HLS Master Playlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HlsVariant {
    pub url: String,
    pub bandwidth: Option<u64>,
    pub resolution: Option<String>,
    pub label: String,
    pub audio_url: Option<String>,
    pub codecs: Option<String>,
}

/// Parsed representation of an `.m3u8` HLS playlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum HlsPlaylist {
    /// Master playlist containing selectable quality variants.
    Master(Vec<HlsVariant>),
    /// Media playlist containing ordered segment URLs (including optional `#EXT-X-MAP` init segment).
    Media(Vec<String>),
}

/// Parses an HLS `.m3u8` Master or Media playlist, resolving relative URIs
/// against `base_url` and rejecting DRM/encrypted playlists (`#EXT-X-KEY`).
pub fn parse_m3u8(content: &str, base_url: &str) -> Result<HlsPlaylist, DownloadError> {
    let base = validate_http_url(base_url)?;

    let mut audio_groups: HashMap<String, String> = HashMap::new();
    let mut audio_only_variants: Vec<HlsVariant> = Vec::new();
    let mut video_variants: Vec<HlsVariant> = Vec::new();
    let mut media_segments: Vec<String> = Vec::new();
    let mut init_map_uri: Option<String> = None;

    let mut pending_stream_inf: Option<HashMap<String, String>> = None;
    let mut is_master = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let attrs = parse_attribute_list(rest);
            if let Some(method) = attrs.get("METHOD") {
                let upper = method.trim().to_ascii_uppercase();
                if !upper.is_empty() && upper != "NONE" {
                    return Err(DownloadError::DrmOrEncryptedUnsupported(format!(
                        "Encrypted/DRM HLS stream is not supported (METHOD={upper})"
                    )));
                }
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let attrs = parse_attribute_list(rest);
            let media_type = attrs
                .get("TYPE")
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_default();
            if media_type == "AUDIO" {
                if let Some(uri_raw) = attrs.get("URI") {
                    let resolved = resolve_and_validate_uri(&base, uri_raw)?;
                    if let Some(group_id) = attrs.get("GROUP-ID") {
                        audio_groups
                            .entry(group_id.clone())
                            .or_insert_with(|| resolved.clone());
                    }
                    let name = attrs.get("NAME").cloned();
                    let label = match name {
                        Some(n) if !n.is_empty() && !n.eq_ignore_ascii_case("audio") => {
                            format!("Audio Only ({n})")
                        }
                        _ => "Audio Only".to_string(),
                    };
                    audio_only_variants.push(HlsVariant {
                        url: resolved,
                        bandwidth: None,
                        resolution: None,
                        label,
                        audio_url: None,
                        codecs: None,
                    });
                }
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            is_master = true;
            pending_stream_inf = Some(parse_attribute_list(rest));
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = parse_attribute_list(rest);
            if let Some(uri_raw) = attrs.get("URI") {
                let resolved = resolve_and_validate_uri(&base, uri_raw)?;
                if init_map_uri.is_none() {
                    init_map_uri = Some(resolved);
                }
            }
            continue;
        }

        if line.starts_with('#') {
            continue;
        }

        // Non-comment URI line.
        let resolved = resolve_and_validate_uri(&base, line)?;

        if let Some(attrs) = pending_stream_inf.take() {
            let bandwidth = attrs
                .get("BANDWIDTH")
                .and_then(|v| v.parse::<u64>().ok());
            let resolution = attrs.get("RESOLUTION").cloned();
            let codecs = attrs.get("CODECS").cloned();
            let audio_group = attrs.get("AUDIO").cloned();

            let label = build_variant_label(resolution.as_deref(), bandwidth);
            let audio_url = audio_group.and_then(|g| audio_groups.get(&g).cloned());

            video_variants.push(HlsVariant {
                url: resolved,
                bandwidth,
                resolution,
                label,
                audio_url,
                codecs,
            });
        } else if !is_master {
            media_segments.push(resolved);
        }
    }

    if is_master || !video_variants.is_empty() {
        // Attach audio group URLs in case #EXT-X-MEDIA appeared after #EXT-X-STREAM-INF.
        // Sort video variants highest quality first (resolution height desc, then bandwidth desc).
        video_variants.sort_by(|a, b| {
            let ha = resolution_height(a.resolution.as_deref()).unwrap_or(0);
            let hb = resolution_height(b.resolution.as_deref()).unwrap_or(0);
            hb.cmp(&ha)
                .then_with(|| b.bandwidth.unwrap_or(0).cmp(&a.bandwidth.unwrap_or(0)))
        });

        let mut seen_urls: HashSet<String> =
            video_variants.iter().map(|v| v.url.clone()).collect();
        for audio_var in audio_only_variants {
            if seen_urls.insert(audio_var.url.clone()) {
                video_variants.push(audio_var);
            }
        }

        if video_variants.is_empty() {
            return Err(DownloadError::InvalidPlaylist(
                "Master playlist contained no playable variants".to_string(),
            ));
        }
        return Ok(HlsPlaylist::Master(video_variants));
    }

    if let Some(init_uri) = init_map_uri {
        media_segments.insert(0, init_uri);
    }

    if media_segments.is_empty() {
        return Err(DownloadError::InvalidPlaylist(
            "Media playlist contained no segments".to_string(),
        ));
    }

    Ok(HlsPlaylist::Media(media_segments))
}

/// Fetches an `.m3u8` playlist over HTTP/HTTPS via `curl.exe` with strict protocol limits.
pub fn fetch_m3u8_text(
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
) -> Result<String, DownloadError> {
    let validated = validate_http_url(url)?;

    let mut cmd = Command::new(resolve_system_curl());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args([
        "-q",
        "-g",
        "-fsSL",
        "--proto",
        "=https,http",
        "--proto-redir",
        "=https,http",
        "--max-redirs",
        "5",
        "--max-time",
        "15",
    ]);

    if let Some(ref_val) = referer.filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control())) {
        cmd.args(["-e", ref_val]);
    }
    if let Some(ua) = user_agent.filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control())) {
        cmd.args(["-A", ua]);
    }

    cmd.arg("--").arg(validated.as_str());
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let mut stdout_buf = Vec::new();
    if let Some(out) = stdout_pipe {
        out.take(MAX_PLAYLIST_BYTES + 1).read_to_end(&mut stdout_buf)?;
    }
    if (stdout_buf.len() as u64) > MAX_PLAYLIST_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(DownloadError::InvalidPlaylist(
            "Playlist exceeds 2 MiB maximum limit".to_string(),
        ));
    }

    let mut stderr_buf = Vec::new();
    if let Some(err) = stderr_pipe {
        let _ = err.take(64 * 1024).read_to_end(&mut stderr_buf);
    }

    let status = child.wait()?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_buf).trim().to_string();
        return Err(DownloadError::ProcessFailed {
            program: "curl.exe",
            code: status.code(),
            stderr,
        });
    }

    String::from_utf8(stdout_buf).map_err(|e| {
        DownloadError::InvalidPlaylist(format!("Playlist is not valid UTF-8: {e}"))
    })
}

/// Fetches an `.m3u8` URL and returns its Master Playlist variants (or a single
/// `"Default"` variant if the URL is already a Media Playlist).
pub fn fetch_and_parse_master(
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
) -> Result<Vec<HlsVariant>, DownloadError> {
    let text = fetch_m3u8_text(url, referer, user_agent)?;
    match parse_m3u8(&text, url)? {
        HlsPlaylist::Master(variants) => Ok(variants),
        HlsPlaylist::Media(_) => Ok(vec![HlsVariant {
            url: validate_http_url(url)?.to_string(),
            bandwidth: None,
            resolution: None,
            label: "Default".to_string(),
            audio_url: None,
            codecs: None,
        }]),
    }
}

fn resolve_and_validate_uri(base: &Url, raw_uri: &str) -> Result<String, DownloadError> {
    let trimmed = raw_uri.trim();
    if trimmed.is_empty() {
        return Err(DownloadError::InvalidPlaylist(
            "Empty URI in playlist".to_string(),
        ));
    }
    let joined = base
        .join(trimmed)
        .map_err(|e| DownloadError::InvalidUrl(format!("Failed to resolve {trimmed}: {e}")))?;
    let validated = validate_http_url(joined.as_str())?;
    Ok(validated.to_string())
}

fn resolution_height(resolution: Option<&str>) -> Option<u32> {
    let res = resolution?;
    let (_, h) = res.split_once('x').or_else(|| res.split_once('X'))?;
    h.trim().parse::<u32>().ok()
}

fn build_variant_label(resolution: Option<&str>, bandwidth: Option<u64>) -> String {
    if let Some(height) = resolution_height(resolution) {
        return format!("{height}p");
    }
    if let Some(bw) = bandwidth {
        if bw >= 1_000_000 {
            return format!("{:.1} Mbps", bw as f64 / 1_000_000.0);
        }
        return format!("{} kbps", bw / 1000);
    }
    "Auto".to_string()
}

/// Parses an HLS comma-separated `KEY=VALUE` attribute list, properly respecting
/// double-quoted values that may contain commas (such as `CODECS="avc1...,mp4a..."`).
fn parse_attribute_list(input: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut chars = input.chars().peekable();

    while chars.peek().is_some() {
        // Skip leading whitespace or commas.
        while matches!(chars.peek(), Some(c) if c.is_whitespace() || *c == ',') {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }

        // Read key up to '=' or ','.
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ',' {
                break;
            }
            key.push(c);
            chars.next();
        }

        if chars.peek() != Some(&'=') {
            continue;
        }
        chars.next(); // consume '='

        let mut val = String::new();
        if chars.peek() == Some(&'"') {
            chars.next(); // consume opening quote
            while let Some(c) = chars.next() {
                if c == '"' {
                    break;
                }
                val.push(c);
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                val.push(c);
                chars.next();
            }
        }

        let k = key.trim().to_ascii_uppercase();
        if !k.is_empty() {
            map.insert(k, val.trim().to_string());
        }
    }

    map
}
