//! Per-tab Media Sniffer (WebView2 `WebResourceResponseReceived` + MSE/DOM/Floating Video Button).

use std::sync::{Arc, RwLock};

use downloader_core::{filename_from_url, sanitize_filename, validate_http_url, HlsVariant};
use serde::{Deserialize, Serialize};
use tao::{event_loop::EventLoopProxy, window::WindowId};
use url::Url;
use wry::WebView;

use crate::tab_manager::UserEvent;

#[cfg(target_os = "windows")]
use webview2_com::{
    Microsoft::Web::WebView2::Win32::ICoreWebView2_2, take_pwstr,
    WebResourceResponseReceivedEventHandler,
};
#[cfg(target_os = "windows")]
use windows::core::{Interface, PWSTR, w};
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

/// Maximum number of sniffed media items retained per tab.
pub const MAX_MEDIA_ITEMS_PER_TAB: usize = 200;

/// Classification of a sniffed or DOM-discovered media resource.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Hls,
    Dash,
    Image,
}

/// A detected media item tracked per tab and displayed in the Media Drawer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaItem {
    #[serde(default)]
    pub id: String,
    pub url: String,
    pub kind: MediaKind,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_length: Option<u64>,
    #[serde(default)]
    pub referer: String,
    #[serde(default)]
    pub variants: Vec<HlsVariant>,
    #[serde(default)]
    pub audio_url: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

/// Classifies an HTTP(S) resource URL and `Content-Type` header into a [`MediaKind`].
///
/// Rejects non-HTTP(S) schemes (`data:`, `blob:`, `javascript:`, `file:`, etc.).
pub fn classify_media_resource(url: &str, content_type: &str) -> Option<MediaKind> {
    let parsed = validate_http_url(url).ok()?;
    let path_lower = parsed.path().to_ascii_lowercase();
    let query_lower = parsed.query().unwrap_or("").to_ascii_lowercase();
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    // 1. Explicit playlist / manifest extensions or MIME types first.
    if path_lower.ends_with(".m3u8")
        || query_lower.contains(".m3u8")
        || mime == "application/vnd.apple.mpegurl"
        || mime == "application/x-mpegurl"
        || mime == "audio/mpegurl"
        || mime == "audio/x-mpegurl"
    {
        return Some(MediaKind::Hls);
    }

    if path_lower.ends_with(".mpd")
        || query_lower.contains(".mpd")
        || mime == "application/dash+xml"
    {
        return Some(MediaKind::Dash);
    }

    // 2. Content-Type header classification.
    if mime.starts_with("video/") {
        return Some(MediaKind::Video);
    }
    if mime.starts_with("audio/") {
        return Some(MediaKind::Audio);
    }
    if mime.starts_with("image/") {
        return Some(MediaKind::Image);
    }

    // 3. URL path extension fallback.
    if let Some(ext) = path_extension(&path_lower) {
        match ext {
            "mp4" | "webm" | "mkv" | "mov" | "m4v" | "flv" | "ogv" => return Some(MediaKind::Video),
            "mp3" | "m4a" | "aac" | "ogg" | "opus" | "wav" | "flac" => return Some(MediaKind::Audio),
            "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" | "svg" | "bmp" | "ico" => {
                return Some(MediaKind::Image);
            }
            _ => {}
        }
    }

    None
}

fn path_extension(path_lower: &str) -> Option<&str> {
    let last_seg = path_lower.rsplit('/').next()?;
    let (_, ext) = last_seg.rsplit_once('.')?;
    if ext.is_empty() || ext.len() > 8 {
        None
    } else {
        Some(ext)
    }
}

/// Produces a canonical deduplication key for a media URL (dropping URL fragments).
pub fn normalize_media_url(url: &str) -> String {
    if let Ok(mut parsed) = Url::parse(url.trim()) {
        parsed.set_fragment(None);
        parsed.to_string()
    } else {
        url.trim().to_string()
    }
}

fn default_extension_for_kind(kind: MediaKind, mime_type: &str) -> &'static str {
    let mime = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match kind {
        MediaKind::Hls => "mp4",
        MediaKind::Dash => "mpd",
        MediaKind::Video => {
            if mime.contains("webm") {
                "webm"
            } else {
                "mp4"
            }
        }
        MediaKind::Audio => {
            if mime.contains("ogg") {
                "ogg"
            } else if mime.contains("wav") {
                "wav"
            } else if mime.contains("mp4") || mime.contains("aac") {
                "m4a"
            } else {
                "mp3"
            }
        }
        MediaKind::Image => {
            if mime.contains("png") {
                "png"
            } else if mime.contains("webp") {
                "webp"
            } else if mime.contains("avif") {
                "avif"
            } else if mime.contains("gif") {
                "gif"
            } else if mime.contains("svg") {
                "svg"
            } else {
                "jpg"
            }
        }
    }
}

/// Validates and normalizes an untrusted or sniffed [`MediaItem`].
///
/// Returns `None` if `url` is not a valid `http://` or `https://` URL.
pub fn normalize_media_item(mut item: MediaItem, fallback_referer: &str) -> Option<MediaItem> {
    let parsed = validate_http_url(&item.url).ok()?;
    let mut normalized_parsed = parsed.clone();
    normalized_parsed.set_fragment(None);
    let canonical_url = normalized_parsed.to_string();

    item.url = canonical_url.clone();
    item.id = canonical_url;

    if item.referer.trim().is_empty() {
        item.referer = fallback_referer.trim().to_string();
    } else if validate_http_url(&item.referer).is_err() {
        item.referer = fallback_referer.trim().to_string();
    }

    let raw_name = if item.filename.trim().is_empty() {
        filename_from_url(&parsed)
    } else {
        sanitize_filename(&item.filename)
    };
    let ext = default_extension_for_kind(item.kind, &item.mime_type);
    let current_ext = raw_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase());
    let allowed_exts: &[&str] = match item.kind {
        MediaKind::Video => &["mp4", "webm", "mkv", "mov", "m4v", "ts", "avi", "flv"],
        MediaKind::Audio => &["mp3", "m4a", "aac", "ogg", "opus", "wav", "flac", "weba"],
        MediaKind::Hls => &["m3u8", "mp4", "ts"],
        MediaKind::Dash => &["mpd", "mp4"],
        MediaKind::Image => &["png", "jpg", "jpeg", "webp", "gif", "avif", "svg", "ico", "bmp"],
    };
    let has_allowed_ext = current_ext
        .as_deref()
        .is_some_and(|e| allowed_exts.contains(&e));

    item.filename = if raw_name == downloader_core::DEFAULT_FILENAME || !raw_name.contains('.') {
        let stem = raw_name.strip_suffix(".bin").unwrap_or(&raw_name);
        sanitize_filename(&format!("{stem}.{ext}"))
    } else if !has_allowed_ext {
        let stem = raw_name
            .rsplit_once('.')
            .map(|(s, _)| s)
            .unwrap_or(&raw_name);
        sanitize_filename(&format!("{stem}.{ext}"))
    } else {
        sanitize_filename(&raw_name)
    };

    Some(item)
}

/// Builds a [`MediaItem`] from HTTP response metadata.
pub fn build_media_item(
    url: &str,
    kind: MediaKind,
    mime_type: &str,
    content_length: Option<u64>,
    referer: &str,
) -> Option<MediaItem> {
    let item = MediaItem {
        id: String::new(),
        url: url.to_string(),
        kind,
        mime_type: mime_type.trim().to_string(),
        filename: String::new(),
        content_length,
        referer: referer.to_string(),
        variants: Vec::new(),
        audio_url: None,
        width: None,
        height: None,
    };
    normalize_media_item(item, referer)
}

/// Inserts or enriches a [`MediaItem`] in a per-tab list, deduplicating by normalized URL.
///
/// Returns `true` if a new item was added or an existing item was meaningfully updated.
pub fn upsert_media_item(list: &mut Vec<MediaItem>, item: MediaItem) -> bool {
    let key = normalize_media_url(&item.url);
    if let Some(existing) = list
        .iter_mut()
        .find(|existing| normalize_media_url(&existing.url) == key)
    {
        let mut changed = false;
        if existing.content_length.is_none() && item.content_length.is_some() {
            existing.content_length = item.content_length;
            changed = true;
        }
        if existing.width.is_none() && item.width.is_some() {
            existing.width = item.width;
            changed = true;
        }
        if existing.height.is_none() && item.height.is_some() {
            existing.height = item.height;
            changed = true;
        }
        if existing.mime_type.is_empty() && !item.mime_type.is_empty() {
            existing.mime_type = item.mime_type;
            changed = true;
        }
        if existing.referer.is_empty() && !item.referer.is_empty() {
            existing.referer = item.referer;
            changed = true;
        }
        if existing.variants.is_empty() && !item.variants.is_empty() {
            existing.variants = item.variants;
            changed = true;
        }
        if existing.audio_url.is_none() && item.audio_url.is_some() {
            existing.audio_url = item.audio_url;
            changed = true;
        }
        return changed;
    }

    if list.len() >= MAX_MEDIA_ITEMS_PER_TAB {
        // Prefer evicting an older image before dropping video/HLS entries.
        if let Some(img_pos) = list.iter().rposition(|m| m.kind == MediaKind::Image) {
            if item.kind != MediaKind::Image {
                list.remove(img_pos);
            } else {
                return false;
            }
        } else {
            return false;
        }
    }

    // Place videos / HLS / DASH / audio ahead of images for better UX.
    if item.kind != MediaKind::Image {
        let insert_pos = list
            .iter()
            .position(|m| m.kind == MediaKind::Image)
            .unwrap_or(list.len());
        list.insert(insert_pos, item);
    } else {
        list.push(item);
    }
    true
}

/// Attaches a WebView2 `WebResourceResponseReceived` media sniffer to a Content `WebView`.
#[cfg(target_os = "windows")]
pub fn attach_media_sniffer(
    webview: &WebView,
    window_id: WindowId,
    tab_id: u64,
    tab_url: Arc<RwLock<String>>,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<(), String> {
    let core_webview = webview.webview();
    let core2: ICoreWebView2_2 = core_webview
        .cast()
        .map_err(|e| format!("cast ICoreWebView2_2 failed: {e}"))?;

    unsafe {
        let handler = WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            let request = args.Request()?;
            let mut uri_pwstr = PWSTR::null();
            request.Uri(&mut uri_pwstr)?;
            let uri = take_pwstr(uri_pwstr);

            let response = args.Response()?;
            let mut status_code: i32 = 0;
            let _ = response.StatusCode(&mut status_code);
            if status_code != 200 && status_code != 206 {
                return Ok(());
            }

            let mut content_type = String::new();
            let mut content_length: Option<u64> = None;
            if let Ok(resp_headers) = response.Headers() {
                let mut ct_pwstr = PWSTR::null();
                if resp_headers
                    .GetHeader(w!("Content-Type"), &mut ct_pwstr)
                    .is_ok()
                {
                    content_type = take_pwstr(ct_pwstr);
                }
                let mut cl_pwstr = PWSTR::null();
                if resp_headers
                    .GetHeader(w!("Content-Length"), &mut cl_pwstr)
                    .is_ok()
                {
                    let cl_str = take_pwstr(cl_pwstr);
                    content_length = cl_str.trim().parse::<u64>().ok();
                }
            }

            let Some(kind) = classify_media_resource(&uri, &content_type) else {
                return Ok(());
            };

            let mut referer = String::new();
            if let Ok(req_headers) = request.Headers() {
                let mut ref_pwstr = PWSTR::null();
                if req_headers
                    .GetHeader(w!("Referer"), &mut ref_pwstr)
                    .is_ok()
                {
                    referer = take_pwstr(ref_pwstr);
                }
            }
            if referer.is_empty()
                && let Ok(guard) = tab_url.read()
            {
                referer = guard.clone();
            }

            if let Some(item) =
                build_media_item(&uri, kind, &content_type, content_length, &referer)
            {
                let _ = proxy.send_event(UserEvent::MediaDetected {
                    window_id,
                    tab_id,
                    item,
                });
            }

            Ok(())
        }));

        let mut token: i64 = 0;
        core2
            .add_WebResourceResponseReceived(&handler, &mut token)
            .map_err(|e| format!("add_WebResourceResponseReceived failed: {e}"))?;
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn attach_media_sniffer(
    _webview: &WebView,
    _window_id: WindowId,
    _tab_id: u64,
    _tab_url: Arc<RwLock<String>>,
    _proxy: EventLoopProxy<UserEvent>,
) -> Result<(), String> {
    Ok(())
}

/// Content WebView initialization script:
/// 1. Hooks `window.fetch` and `XMLHttpRequest.prototype.open` for MSE / `.m3u8` / `.mpd` / media URLs.
/// 2. Exposes `window.__browserRustScanMedia()` to scan `<video>`, `<source>`, `<img>`/`srcset`,
///    `og:video`, and `performance.getEntriesByType('resource')`.
/// 3. Renders an optional Floating Video Download Button on hovered `<video>` elements, controlled
///    by `window.__browserRustSetFloatingVideoBtn(enabled)`.
///
/// Strictly posts only non-privileged `ContentIpcMessage` payloads (`MediaDetected`, `DomMediaScanResult`).
pub const CONTENT_MEDIA_HOOK_INIT_JS: &str = r#"(() => {
  if (window.__browserRustMediaInit) return;
  window.__browserRustMediaInit = true;

  const seenUrls = new Set();
  const MAX_SEEN = 180;
  let floatingEnabled = true;

  function postContentIpc(type, payload) {
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      try {
        window.ipc.postMessage(JSON.stringify({ type, payload }));
      } catch (_) {}
    }
  }

  function resolveHttpUrl(raw) {
    if (!raw || typeof raw !== 'string') return null;
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith('data:') || trimmed.startsWith('blob:') || trimmed.startsWith('javascript:')) {
      return null;
    }
    try {
      const u = new URL(trimmed, window.location.href);
      if (u.protocol === 'http:' || u.protocol === 'https:') {
        u.hash = '';
        return u.href;
      }
    } catch (_) {}
    return null;
  }

  function inferKindFromUrl(url, mime) {
    const lower = url.toLowerCase();
    const m = (mime || '').toLowerCase();
    if (lower.includes('.m3u8') || m.includes('mpegurl')) return 'hls';
    if (lower.includes('.mpd') || m.includes('dash+xml')) return 'dash';
    if (m.startsWith('video/') || /\.(mp4|webm|mkv|mov|m4v|ogv)(\?|$)/.test(lower)) return 'video';
    if (m.startsWith('audio/') || /\.(mp3|m4a|aac|ogg|opus|wav|flac)(\?|$)/.test(lower)) return 'audio';
    if (m.startsWith('image/') || /\.(jpe?g|png|webp|avif|gif|svg)(\?|$)/.test(lower)) return 'image';
    return null;
  }

  function emitMediaCandidate(rawUrl, kindHint, mimeType, width, height) {
    const resolved = resolveHttpUrl(rawUrl);
    if (!resolved) return;
    const kind = kindHint || inferKindFromUrl(resolved, mimeType);
    if (!kind) return;
    if (seenUrls.has(resolved)) return;
    if (seenUrls.size >= MAX_SEEN) return;
    seenUrls.add(resolved);

    postContentIpc('MediaDetected', {
      item: {
        id: resolved,
        url: resolved,
        kind,
        mime_type: mimeType || '',
        filename: '',
        content_length: null,
        referer: window.location.href || '',
        variants: [],
        audio_url: null,
        width: typeof width === 'number' && width > 0 ? Math.round(width) : null,
        height: typeof height === 'number' && height > 0 ? Math.round(height) : null
      }
    });
  }

  // Scan <video>, <audio>, <source>, and <img> tags on DOM load and mutations instead of
  // monkey-patching window.fetch / XMLHttpRequest (which can disrupt SPA/WebApp auth & uploads).
  // Network-level media detection is handled natively by WebView2's WebResourceRequested hook.

  function pickBestSrcsetUrl(srcset) {
    if (!srcset || typeof srcset !== 'string') return null;
    let bestUrl = null;
    let bestScore = -1;
    const parts = srcset.split(',');
    for (const part of parts) {
      const tokens = part.trim().split(/\s+/);
      if (!tokens[0]) continue;
      let score = 1;
      if (tokens[1]) {
        const num = parseFloat(tokens[1]);
        if (!Number.isNaN(num)) {
          score = tokens[1].endsWith('w') ? num : num * 1000;
        }
      }
      if (score >= bestScore) {
        bestScore = score;
        bestUrl = tokens[0];
      }
    }
    return bestUrl;
  }

  // 3. DOM + Performance resource scanner
  window.__browserRustScanMedia = () => {
    const found = [];
    const localSeen = new Set();
    const MAX_SCAN = 120;

    function pushItem(rawUrl, kindHint, mimeType, width, height) {
      if (found.length >= MAX_SCAN) return;
      const resolved = resolveHttpUrl(rawUrl);
      if (!resolved || localSeen.has(resolved)) return;
      const kind = kindHint || inferKindFromUrl(resolved, mimeType);
      if (!kind) return;
      localSeen.add(resolved);
      found.push({
        id: resolved,
        url: resolved,
        kind,
        mime_type: mimeType || '',
        filename: '',
        content_length: null,
        referer: window.location.href || '',
        variants: [],
        audio_url: null,
        width: typeof width === 'number' && width > 0 ? Math.round(width) : null,
        height: typeof height === 'number' && height > 0 ? Math.round(height) : null
      });
    }

    try {
      // <video> and <source>
      document.querySelectorAll('video').forEach((v) => {
        if (v.currentSrc) pushItem(v.currentSrc, 'video', '', v.videoWidth || null, v.videoHeight || null);
        if (v.src) pushItem(v.src, 'video', '', v.videoWidth || null, v.videoHeight || null);
        v.querySelectorAll('source').forEach((s) => {
          if (s.src) pushItem(s.src, inferKindFromUrl(s.src, s.type) || 'video', s.type || '', null, null);
        });
      });

      // <audio>
      document.querySelectorAll('audio').forEach((a) => {
        if (a.currentSrc) pushItem(a.currentSrc, 'audio', '', null, null);
        if (a.src) pushItem(a.src, 'audio', '', null, null);
        a.querySelectorAll('source').forEach((s) => {
          if (s.src) pushItem(s.src, 'audio', s.type || '', null, null);
        });
      });

      // og:video meta tags
      document.querySelectorAll('meta[property="og:video"], meta[property="og:video:url"], meta[property="og:video:secure_url"]').forEach((m) => {
        const c = m.getAttribute('content');
        if (c) pushItem(c, inferKindFromUrl(c, '') || 'video', '', null, null);
      });

      // performance resource entries (.m3u8, .mpd, video, audio)
      if (window.performance && typeof window.performance.getEntriesByType === 'function') {
        const entries = window.performance.getEntriesByType('resource') || [];
        for (const entry of entries) {
          if (!entry || !entry.name) continue;
          const k = inferKindFromUrl(entry.name, '');
          if (k && k !== 'image') {
            pushItem(entry.name, k, '', null, null);
          }
        }
      }

      // <img> with srcset / currentSrc / src
      document.querySelectorAll('img').forEach((img) => {
        const w = img.naturalWidth || img.width || 0;
        const h = img.naturalHeight || img.height || 0;
        const srcsetBest = pickBestSrcsetUrl(img.getAttribute('srcset'));
        const candidate = srcsetBest || img.currentSrc || img.getAttribute('src');
        if (candidate) {
          pushItem(candidate, 'image', '', w || null, h || null);
        }
      });
    } catch (_) {}

    postContentIpc('DomMediaScanResult', { items: found });
  };

  // 4. Optional Floating Video Download Button (isolated Shadow DOM overlay)
  let hostEl = null;
  let btnEl = null;
  let activeVideo = null;
  let hideTimer = null;

  function ensureFloatingButton() {
    if (hostEl && hostEl.isConnected) return;
    if (!document.documentElement) return;
    hostEl = document.createElement('div');
    hostEl.id = 'browserrust-floating-video-host';
    hostEl.style.cssText = 'position:fixed;top:0;left:0;z-index:2147483647;pointer-events:none;display:none;';
    const shadow = hostEl.attachShadow({ mode: 'closed' });
    const style = document.createElement('style');
    style.textContent = [
      'button {',
      '  pointer-events:auto;',
      '  display:inline-flex;align-items:center;gap:5px;',
      '  height:28px;padding:0 10px;border:1px solid rgba(255,255,255,0.22);',
      '  border-radius:999px;background:rgba(15,23,42,0.86);color:#f8fafc;',
      '  font:600 12px/1 system-ui,-apple-system,Segoe UI,sans-serif;',
      '  cursor:pointer;box-shadow:0 4px 12px rgba(0,0,0,0.35);',
      '  backdrop-filter:blur(6px);',
      '}',
      'button:hover { background:rgba(37,99,235,0.95);border-color:rgba(147,197,253,0.6); }'
    ].join('\n');
    btnEl = document.createElement('button');
    btnEl.type = 'button';
    btnEl.textContent = '↓ Download';
    btnEl.addEventListener('mouseenter', () => {
      if (hideTimer) { clearTimeout(hideTimer); hideTimer = null; }
    });
    btnEl.addEventListener('mouseleave', () => {
      scheduleHide();
    });
    btnEl.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      let resolvedVideoUrl = null;
      if (activeVideo) {
        const src = activeVideo.currentSrc || activeVideo.src || '';
        const resolved = resolveHttpUrl(src);
        if (resolved) {
          resolvedVideoUrl = resolved;
          seenUrls.delete(resolved);
          emitMediaCandidate(
            resolved,
            inferKindFromUrl(resolved, '') || 'video',
            '',
            activeVideo.videoWidth || null,
            activeVideo.videoHeight || null
          );
        }
      }
      window.__browserRustScanMedia();
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        window.ipc.postMessage(JSON.stringify({
          type: 'FloatingDownloadRequested',
          payload: {
            page_url: window.location.href || '',
            video_url: resolvedVideoUrl
          }
        }));
      }
    });
    shadow.appendChild(style);
    shadow.appendChild(btnEl);
    document.documentElement.appendChild(hostEl);
  }

  function hideFloatingButton() {
    if (hostEl) hostEl.style.display = 'none';
    activeVideo = null;
  }

  function scheduleHide() {
    if (hideTimer) clearTimeout(hideTimer);
    hideTimer = setTimeout(hideFloatingButton, 350);
  }

  function positionFloatingButton(video) {
    if (!floatingEnabled || !video || !video.isConnected) {
      hideFloatingButton();
      return;
    }
    const rect = video.getBoundingClientRect();
    if (rect.width < 160 || rect.height < 90 || rect.bottom < 0 || rect.top > window.innerHeight) {
      hideFloatingButton();
      return;
    }
    ensureFloatingButton();
    if (!hostEl) return;
    activeVideo = video;
    const top = Math.max(8, Math.round(rect.top + 10));
    const left = Math.max(8, Math.round(rect.right - 108));
    hostEl.style.top = top + 'px';
    hostEl.style.left = left + 'px';
    hostEl.style.display = 'block';
  }

  window.__browserRustSetFloatingVideoBtn = (enabled) => {
    floatingEnabled = Boolean(enabled);
    if (!floatingEnabled) hideFloatingButton();
  };

  document.addEventListener('mouseover', (e) => {
    if (!floatingEnabled) return;
    const target = e.target && e.target.closest ? e.target.closest('video') : null;
    if (target) {
      if (hideTimer) { clearTimeout(hideTimer); hideTimer = null; }
      positionFloatingButton(target);
    }
  }, true);

  document.addEventListener('mouseout', (e) => {
    if (activeVideo && e.target === activeVideo) {
      scheduleHide();
    }
  }, true);

  window.addEventListener('scroll', () => {
    if (activeVideo && hostEl && hostEl.style.display === 'block') {
      positionFloatingButton(activeVideo);
    }
  }, { passive: true, capture: true });
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_media_resource_handles_mime_extensions_and_rejects_non_media() {
        assert_eq!(
            classify_media_resource("https://cdn.example.com/live/master.m3u8?token=1", ""),
            Some(MediaKind::Hls)
        );
        assert_eq!(
            classify_media_resource(
                "https://cdn.example.com/stream/playlist",
                "application/vnd.apple.mpegurl; charset=utf-8"
            ),
            Some(MediaKind::Hls)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/dash/manifest.mpd", ""),
            Some(MediaKind::Dash)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/v/clip.mp4", "video/mp4"),
            Some(MediaKind::Video)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/v/clip.webm", ""),
            Some(MediaKind::Video)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/a/song", "audio/mpeg"),
            Some(MediaKind::Audio)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/img/photo.webp", "image/webp"),
            Some(MediaKind::Image)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/img/hero.avif", ""),
            Some(MediaKind::Image)
        );
        assert_eq!(
            classify_media_resource("https://cdn.example.com/img/logo.svg", ""),
            Some(MediaKind::Image)
        );

        // Non-media and dangerous/non-HTTP schemes must return None.
        assert_eq!(
            classify_media_resource("https://example.com/index.html", "text/html"),
            None
        );
        assert_eq!(
            classify_media_resource("https://example.com/app.js", "application/javascript"),
            None
        );
        assert_eq!(
            classify_media_resource("blob:https://example.com/1234", "video/mp4"),
            None
        );
        assert_eq!(
            classify_media_resource("data:image/png;base64,AAAA", "image/png"),
            None
        );
        assert_eq!(
            classify_media_resource("javascript:alert(1)", "video/mp4"),
            None
        );
    }

    #[test]
    fn upsert_media_item_deduplicates_enriches_and_orders_videos_first() {
        let mut list = Vec::new();

        let img = build_media_item(
            "https://example.com/pic.png",
            MediaKind::Image,
            "image/png",
            Some(8192),
            "https://example.com/",
        )
        .expect("build image");
        assert!(upsert_media_item(&mut list, img));
        assert_eq!(list.len(), 1);

        let vid = build_media_item(
            "https://example.com/movie.mp4#t=10",
            MediaKind::Video,
            "video/mp4",
            None,
            "https://example.com/",
        )
        .expect("build video");
        assert!(upsert_media_item(&mut list, vid));
        assert_eq!(list.len(), 2);
        // Video is inserted ahead of images.
        assert_eq!(list[0].kind, MediaKind::Video);
        assert_eq!(list[0].url, "https://example.com/movie.mp4");
        assert_eq!(list[1].kind, MediaKind::Image);

        // Duplicate URL with newly discovered content_length enriches existing item without duplicating.
        let vid_dup = build_media_item(
            "https://example.com/movie.mp4",
            MediaKind::Video,
            "video/mp4",
            Some(12_345_678),
            "https://example.com/",
        )
        .expect("build dup");
        assert!(upsert_media_item(&mut list, vid_dup.clone()));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].content_length, Some(12_345_678));

        // Exact duplicate with no new metadata returns false.
        assert!(!upsert_media_item(&mut list, vid_dup));
    }

    #[test]
    fn normalize_media_item_neutralizes_executable_extensions() {
        let evil = MediaItem {
            id: String::new(),
            url: "https://cdn.example.com/payload".to_string(),
            kind: MediaKind::Video,
            mime_type: "video/mp4".to_string(),
            content_length: None,
            width: None,
            height: None,
            filename: "video_1080p.mp4.bat".to_string(),
            referer: String::new(),
            variants: Vec::new(),
            audio_url: None,
        };
        let normalized = normalize_media_item(evil, "https://example.com/").expect("valid");
        assert!(normalized.filename.ends_with(".mp4"));
        assert!(!normalized.filename.to_ascii_lowercase().ends_with(".bat"));
    }
}
