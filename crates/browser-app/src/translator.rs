//! Native Context-Menu Translation backend (`curl.exe` HTTPS + WebView2 `ICoreWebView2_11` hook + DOM scripts).

use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use storage::is_supported_translate_lang;
use tao::{event_loop::EventLoopProxy, window::WindowId};
use wry::WebView;

use crate::tab_manager::UserEvent;

#[cfg(target_os = "windows")]
use webview2_com::{
    ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, ICoreWebView2_2, ICoreWebView2_11,
        ICoreWebView2Environment9,
    },
    take_pwstr,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::IStream;
#[cfg(target_os = "windows")]
use windows_core::{BOOL, Interface, PWSTR, w};
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

/// Maximum characters grouped into a single Google Translate HTTP request.
pub const MAX_BATCH_CHARS: usize = 1500;

/// Maximum number of DOM text nodes accepted in a single full-page translation batch.
pub const MAX_BATCH_ITEMS: usize = 500;

/// Maximum character count accepted for a single text segment.
pub const MAX_SINGLE_TEXT_CHARS: usize = 8000;

const TRANSLATE_ENDPOINT_PREFIX: &str = "https://translate.googleapis.com/translate_a/single";
const SENTINEL_MARKER: &str = "⟦BR_SEG⟧";
const SENTINEL_DELIM: &str = "\n⟦BR_SEG⟧\n";

/// Initialization script injected into every Content WebView to support in-place DOM translation
/// and 1-click WeakMap restoration.
pub const CONTENT_TRANSLATE_INIT_JS: &str = r#"(() => {
  if (window.__browserRustTranslateInit) return;
  window.__browserRustTranslateInit = true;

  const origTextMap = new WeakMap();
  const pendingBatches = new Map();
  window.__browserRustOrigTextMap = origTextMap;

  const SKIP_TAGS = new Set([
    'SCRIPT',
    'STYLE',
    'CODE',
    'PRE',
    'NOSCRIPT',
    'TEXTAREA',
    'SVG',
    'MATH',
  ]);

  function shouldSkipElement(el) {
    if (!el) return true;
    if (SKIP_TAGS.has(el.tagName)) return true;
    if (el.closest('#browserrust-translate-popup-host')) return true;
    if (el.closest('script, style, code, pre, noscript, textarea, svg, math, .notranslate, [translate="no"]')) {
      return true;
    }
    try {
      const cs = window.getComputedStyle(el);
      if (cs && (cs.display === 'none' || cs.visibility === 'hidden')) {
        return true;
      }
    } catch (_) {}
    return false;
  }

  window.__browserRustCollectTranslateNodes = (requestId) => {
    if (!document.body || !window.ipc || typeof window.ipc.postMessage !== 'function') {
      return;
    }
    const walker = document.createTreeWalker(
      document.body,
      NodeFilter.SHOW_TEXT,
      {
        acceptNode(node) {
          if (!node.nodeValue || !node.nodeValue.trim()) {
            return NodeFilter.FILTER_REJECT;
          }
          const parent = node.parentElement;
          if (!parent || shouldSkipElement(parent)) {
            return NodeFilter.FILTER_REJECT;
          }
          return NodeFilter.FILTER_ACCEPT;
        }
      }
    );

    const nodes = [];
    const texts = [];
    let current;
    while ((current = walker.nextNode())) {
      if (nodes.length >= 500) break;
      const orig = origTextMap.has(current) ? origTextMap.get(current) : current.nodeValue;
      if (!origTextMap.has(current)) {
        origTextMap.set(current, current.nodeValue);
      }
      nodes.push(current);
      texts.push(orig);
    }

    pendingBatches.set(requestId, nodes);
    window.ipc.postMessage(JSON.stringify({
      type: 'TranslateBatchRequest',
      payload: {
        request_id: String(requestId || ''),
        texts,
      }
    }));
  };

  window.__browserRustApplyTranslation = (requestId, translations) => {
    const key = String(requestId || '');
    const nodes = pendingBatches.get(key);
    pendingBatches.delete(key);
    if (!Array.isArray(nodes) || !Array.isArray(translations)) return;
    const count = Math.min(nodes.length, translations.length);
    for (let i = 0; i < count; i++) {
      const node = nodes[i];
      const text = translations[i];
      if (node && node.isConnected && typeof text === 'string') {
        node.nodeValue = text;
      }
    }
  };

  window.__browserRustRestoreTranslation = () => {
    pendingBatches.clear();
    if (!document.body) return;
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let current;
    while ((current = walker.nextNode())) {
      if (origTextMap.has(current)) {
        current.nodeValue = origTextMap.get(current);
        origTextMap.delete(current);
      }
    }
  };
})();"#;

/// Validates `target_lang` against the storage allowlist.
pub fn validate_target_lang(lang: &str) -> Result<&str, String> {
    let trimmed = lang.trim();
    if is_supported_translate_lang(trimmed) {
        Ok(trimmed)
    } else {
        Err(format!("Unsupported translation target language: {lang}"))
    }
}

/// Percent-encodes UTF-8 bytes for URL query parameter values (RFC 3986 unreserved preserved).
pub fn percent_encode_query(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() * 3);
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Builds the Google Translate HTTPS request URL for `text` and `target_lang`.
pub fn build_translate_url(text: &str, target_lang: &str) -> Result<String, String> {
    let lang = validate_target_lang(target_lang)?;
    let encoded_text = percent_encode_query(text);
    Ok(format!(
        "{TRANSLATE_ENDPOINT_PREFIX}?client=gtx&sl=auto&tl={lang}&dt=t&q={encoded_text}"
    ))
}

/// Parses the nested JSON array returned by `translate.googleapis.com/translate_a/single`.
pub fn parse_google_translate_response(json_body: &str) -> Result<String, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(json_body).map_err(|e| format!("Invalid translation JSON: {e}"))?;
    let root = parsed
        .as_array()
        .ok_or_else(|| "Translation JSON root is not an array".to_string())?;
    let sentences = root
        .first()
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Translation JSON missing sentence array".to_string())?;

    let mut out = String::new();
    for seg in sentences {
        let Some(parts) = seg.as_array() else {
            continue;
        };
        if let Some(translated) = parts.first().and_then(|v| v.as_str()) {
            out.push_str(translated);
        }
    }
    if out.is_empty() && !sentences.is_empty() {
        return Err("Translation JSON contained no translated segments".to_string());
    }
    Ok(out)
}

fn fetch_and_parse_google_translate(text: &str, target_lang: &str) -> Result<String, String> {
    let url = build_translate_url(text, target_lang)?;
    if !url.starts_with("https://") {
        return Err("Refused non-HTTPS translation URL".to_string());
    }

    let mut cmd = Command::new(downloader_core::resolve_system_curl());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd
        .args([
            "-q",
            "-g",
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--max-time",
            "15",
            "--",
            &url,
        ])
        .output()
        .map_err(|e| format!("Failed to invoke curl.exe: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("curl.exe exited with {}", output.status)
        } else {
            stderr
        });
    }

    let body = String::from_utf8_lossy(&output.stdout);
    parse_google_translate_response(&body)
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    let mut count = 0usize;
    for (idx, _) in text.char_indices() {
        if count >= max_chars {
            return text[..idx].to_string();
        }
        count += 1;
    }
    text.to_string()
}

/// Splits `text` into chunks each containing at most `max_chars` Unicode scalar values,
/// preferring whitespace boundaries when available.
pub fn split_text_for_limit(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 || text.is_empty() {
        return vec![text.to_string()];
    }
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        if remaining.chars().count() <= max_chars {
            chunks.push(remaining.to_string());
            break;
        }
        let cutoff_byte = remaining
            .char_indices()
            .nth(max_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(remaining.len());
        let slice = &remaining[..cutoff_byte];
        let split_byte = slice
            .rfind(char::is_whitespace)
            .filter(|&pos| pos > 0)
            .unwrap_or(cutoff_byte);
        chunks.push(remaining[..split_byte].to_string());
        remaining = remaining[split_byte..].trim_start();
    }
    chunks
}

fn split_outer_whitespace(text: &str) -> (&str, &str, &str) {
    let trimmed_start = text.trim_start();
    let leading_len = text.len() - trimmed_start.len();
    let core = trimmed_start.trim_end();
    let trailing_start = leading_len + core.len();
    (&text[..leading_len], core, &text[trailing_start..])
}

fn translate_text_with<F>(text: &str, target_lang: &str, fetcher: &F) -> Result<String, String>
where
    F: Fn(&str, &str) -> Result<String, String>,
{
    let lang = validate_target_lang(target_lang)?;
    let bounded = clamp_chars(text, MAX_SINGLE_TEXT_CHARS);
    let (lead, core, trail) = split_outer_whitespace(&bounded);
    if core.is_empty() {
        return Ok(text.to_string());
    }

    let parts = split_text_for_limit(core, MAX_BATCH_CHARS);
    let mut translated_parts = Vec::with_capacity(parts.len());
    for part in parts {
        translated_parts.push(fetcher(&part, lang)?);
    }
    let joined = translated_parts.join(" ");
    Ok(format!("{lead}{joined}{trail}"))
}

/// Translates a single text string into `target_lang` via `curl.exe --proto =https`.
pub fn translate_text(text: &str, target_lang: &str) -> Result<String, String> {
    translate_text_with(text, target_lang, &fetch_and_parse_google_translate)
}

/// Groups indices of non-whitespace items in `texts` into batches whose combined character
/// length (including sentinel delimiters) stays within `max_chars`.
pub fn chunk_batch_indices(texts: &[String], max_chars: usize) -> Vec<Vec<usize>> {
    let mut chunks: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut current_len = 0usize;
    let delim_len = SENTINEL_DELIM.chars().count();

    for (idx, item) in texts.iter().enumerate() {
        let trimmed_len = item.trim().chars().count().min(MAX_SINGLE_TEXT_CHARS);
        if trimmed_len == 0 {
            continue;
        }
        let added_len = if current.is_empty() {
            trimmed_len
        } else {
            delim_len + trimmed_len
        };

        if !current.is_empty() && current_len + added_len > max_chars {
            chunks.push(std::mem::take(&mut current));
            current_len = 0;
        }

        if current.is_empty() {
            current_len = trimmed_len;
        } else {
            current_len += delim_len + trimmed_len;
        }
        current.push(idx);
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn split_sentinel_segments(joined: &str, expected_count: usize) -> Option<Vec<String>> {
    let raw_parts: Vec<&str> = joined.split(SENTINEL_MARKER).collect();
    if raw_parts.len() != expected_count {
        return None;
    }
    let cleaned = raw_parts
        .into_iter()
        .enumerate()
        .map(|(i, seg)| {
            let mut s = seg;
            if i > 0 {
                s = s.trim_start_matches(['\r', '\n', ' ']);
            }
            if i + 1 < expected_count {
                s = s.trim_end_matches(['\r', '\n', ' ']);
            }
            s.to_string()
        })
        .collect();
    Some(cleaned)
}

fn translate_batch_with<F>(
    texts: &[String],
    target_lang: &str,
    fetcher: &F,
) -> Result<Vec<String>, String>
where
    F: Fn(&str, &str) -> Result<String, String>,
{
    let lang = validate_target_lang(target_lang)?;
    if texts.is_empty() {
        return Ok(Vec::new());
    }

    let capped_len = texts.len().min(MAX_BATCH_ITEMS);
    let mut results: Vec<String> = texts[..capped_len].to_vec();
    let chunks = chunk_batch_indices(&results, MAX_BATCH_CHARS);

    for chunk in chunks {
        if chunk.len() == 1 {
            let idx = chunk[0];
            results[idx] = translate_text_with(&results[idx], lang, fetcher)?;
            continue;
        }

        let mut cores = Vec::with_capacity(chunk.len());
        let mut outer_ws = Vec::with_capacity(chunk.len());
        for &idx in &chunk {
            let bounded = clamp_chars(&results[idx], MAX_SINGLE_TEXT_CHARS);
            let (lead, core, trail) = split_outer_whitespace(&bounded);
            cores.push(core.to_string());
            outer_ws.push((lead.to_string(), trail.to_string()));
        }

        let joined_input = cores.join(SENTINEL_DELIM);
        let mapped = if joined_input.chars().count() <= MAX_BATCH_CHARS {
            fetcher(&joined_input, lang)
                .ok()
                .and_then(|resp| split_sentinel_segments(&resp, chunk.len()))
        } else {
            None
        };

        match mapped {
            Some(parts) => {
                for ((&idx, part), (lead, trail)) in
                    chunk.iter().zip(parts.into_iter()).zip(outer_ws.into_iter())
                {
                    results[idx] = format!("{lead}{part}{trail}");
                }
            }
            None => {
                // Fallback to per-item translation so every text node still maps 1:1.
                for &idx in &chunk {
                    results[idx] = translate_text_with(&results[idx], lang, fetcher)?;
                }
            }
        }
    }

    Ok(results)
}

/// Translates a batch of DOM text node strings into `target_lang` in chunks `<= MAX_BATCH_CHARS`,
/// guaranteeing a 1:1 output vector aligned with `texts`.
pub fn translate_batch(texts: &[String], target_lang: &str) -> Result<Vec<String>, String> {
    translate_batch_with(texts, target_lang, &fetch_and_parse_google_translate)
}

/// Builds a Content-WebView script that reads the current text selection and its viewport rect,
/// posting `ContentIpcMessage::TranslateSelectionRequest` tagged with `request_id` back to Rust.
pub fn build_selection_translate_trigger_script(request_id: &str) -> String {
    let req_id_json = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const __reqId = {req_id_json};
  if (!window.ipc || typeof window.ipc.postMessage !== 'function') return;
  let text = '';
  let rectX = 24;
  let rectY = 24;

  const sel = window.getSelection ? window.getSelection() : null;
  if (sel && sel.rangeCount > 0) {{
    const raw = sel.toString();
    if (raw && raw.trim()) {{
      text = raw.trim();
      const range = sel.getRangeAt(0);
      const rect = range.getBoundingClientRect ? range.getBoundingClientRect() : null;
      if (rect && (rect.width > 0 || rect.height > 0)) {{
        rectX = rect.left;
        rectY = rect.bottom + 8;
      }}
    }}
  }}

  if (!text) {{
    const active = document.activeElement;
    if (
      active &&
      (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA') &&
      typeof active.selectionStart === 'number' &&
      typeof active.selectionEnd === 'number' &&
      active.selectionEnd > active.selectionStart
    ) {{
      const val = String(active.value || '').slice(active.selectionStart, active.selectionEnd).trim();
      if (val) {{
        text = val;
        const rect = active.getBoundingClientRect ? active.getBoundingClientRect() : null;
        if (rect) {{
          rectX = rect.left;
          rectY = rect.bottom + 8;
        }}
      }}
    }}
  }}

  if (!text) return;
  window.ipc.postMessage(JSON.stringify({{
    type: 'TranslateSelectionRequest',
    payload: {{
      request_id: __reqId,
      text,
      rect_x: Number.isFinite(rectX) ? rectX : 24,
      rect_y: Number.isFinite(rectY) ? rectY : 24,
    }}
  }}));
}})();"#
    )
}

/// Builds an XSS-safe Shadow-DOM popup script rendering `translated_text` strictly via `.textContent`
/// (never `innerHTML`) near `(rect_x, rect_y)` with Copy & Close buttons.
pub fn build_selection_popup_script(translated_text: &str, rect_x: f64, rect_y: f64) -> String {
    let text_json = serde_json::to_string(translated_text).unwrap_or_else(|_| "\"\"".to_string());
    let x = if rect_x.is_finite() { rect_x } else { 24.0 };
    let y = if rect_y.is_finite() { rect_y } else { 24.0 };
    format!(
        r#"(() => {{
  const HOST_ID = 'browserrust-translate-popup-host';
  const existing = document.getElementById(HOST_ID);
  if (existing && existing.parentNode) {{
    existing.parentNode.removeChild(existing);
  }}

  const translated = {text_json};
  const host = document.createElement('div');
  host.id = HOST_ID;
  host.style.position = 'fixed';
  host.style.zIndex = '2147483647';
  host.style.top = '0';
  host.style.left = '0';
  host.style.width = '0';
  host.style.height = '0';

  const shadow = host.attachShadow({{ mode: 'open' }});
  const style = document.createElement('style');
  style.textContent = `
    .br-popup {{
      position: fixed;
      width: 340px;
      max-width: calc(100vw - 24px);
      background: #181a20;
      color: #f3f4f6;
      border: 1px solid #323642;
      border-radius: 10px;
      box-shadow: 0 12px 32px rgba(0, 0, 0, 0.45);
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      font-size: 13px;
      line-height: 1.45;
      overflow: hidden;
    }}
    .br-header {{
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: 8px 12px;
      background: #20232b;
      border-bottom: 1px solid #2e323d;
      font-size: 12px;
      font-weight: 600;
      color: #93c5fd;
    }}
    .br-body {{
      padding: 10px 12px;
      max-height: 200px;
      overflow-y: auto;
      white-space: pre-wrap;
      word-break: break-word;
      user-select: text;
      -webkit-user-select: text;
    }}
    .br-actions {{
      display: flex;
      align-items: center;
      justify-content: flex-end;
      gap: 8px;
      padding: 8px 12px;
      border-top: 1px solid #2e323d;
      background: #1c1f26;
    }}
    .br-btn {{
      padding: 4px 10px;
      border-radius: 6px;
      border: 1px solid #3a3f4b;
      background: #262a34;
      color: #f3f4f6;
      font-size: 12px;
      font-weight: 500;
      cursor: pointer;
    }}
    .br-btn:hover {{
      background: #323744;
    }}
    .br-btn-primary {{
      background: #2563eb;
      border-color: #3b82f6;
      color: #ffffff;
    }}
    .br-btn-primary:hover {{
      background: #1d4ed8;
    }}
  `;

  const card = document.createElement('div');
  card.className = 'br-popup';

  const header = document.createElement('div');
  header.className = 'br-header';
  const title = document.createElement('span');
  title.textContent = 'BrowserRust Translate';
  header.appendChild(title);

  const body = document.createElement('div');
  body.className = 'br-body';
  body.textContent = translated;

  const actions = document.createElement('div');
  actions.className = 'br-actions';

  const copyBtn = document.createElement('button');
  copyBtn.type = 'button';
  copyBtn.className = 'br-btn br-btn-primary';
  copyBtn.textContent = 'Copy';

  const closeBtn = document.createElement('button');
  closeBtn.type = 'button';
  closeBtn.className = 'br-btn';
  closeBtn.textContent = 'Close';

  function cleanup() {{
    document.removeEventListener('keydown', onKeyDown, true);
    document.removeEventListener('mousedown', onMouseDown, true);
    if (host.parentNode) host.parentNode.removeChild(host);
  }}

  function onKeyDown(e) {{
    if (e.key === 'Escape') cleanup();
  }}

  function onMouseDown(e) {{
    if (e.target !== host && !host.contains(e.target)) {{
      cleanup();
    }}
  }}

  copyBtn.addEventListener('click', () => {{
    const fallbackCopy = () => {{
      const ta = document.createElement('textarea');
      ta.value = translated;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      try {{ document.execCommand('copy'); }} catch (_) {{}}
      document.body.removeChild(ta);
    }};
    if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {{
      navigator.clipboard.writeText(translated).catch(fallbackCopy);
    }} else {{
      fallbackCopy();
    }}
    copyBtn.textContent = 'Copied!';
    setTimeout(() => {{ copyBtn.textContent = 'Copy'; }}, 1400);
  }});

  closeBtn.addEventListener('click', cleanup);
  document.addEventListener('keydown', onKeyDown, true);
  setTimeout(() => document.addEventListener('mousedown', onMouseDown, true), 50);

  actions.appendChild(copyBtn);
  actions.appendChild(closeBtn);
  card.appendChild(header);
  card.appendChild(body);
  card.appendChild(actions);

  const vw = window.innerWidth || 1024;
  const vh = window.innerHeight || 768;
  const clampedX = Math.max(12, Math.min({x}, vw - 356));
  const clampedY = Math.max(12, Math.min({y}, vh - 220));
  card.style.left = clampedX + 'px';
  card.style.top = clampedY + 'px';

  shadow.appendChild(style);
  shadow.appendChild(card);
  (document.body || document.documentElement).appendChild(host);
}})();"#
    )
}

/// Builds the JS snippet that collects visible DOM text nodes for batch `batch_id`.
pub fn build_collect_page_text_nodes_script(batch_id: &str) -> String {
    let id_json = serde_json::to_string(batch_id).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "if (typeof window.__browserRustCollectTranslateNodes === 'function') {{ window.__browserRustCollectTranslateNodes({id_json}); }}"
    )
}

/// Builds the JS snippet that applies translated strings back to the DOM text nodes for `request_id`.
pub fn build_apply_page_translation_script(request_id: &str, translations: &[String]) -> String {
    let id_json = serde_json::to_string(request_id).unwrap_or_else(|_| "\"\"".to_string());
    let list_json = serde_json::to_string(translations).unwrap_or_else(|_| "[]".to_string());
    format!(
        "if (typeof window.__browserRustApplyTranslation === 'function') {{ window.__browserRustApplyTranslation({id_json}, {list_json}); }}"
    )
}

/// Builds the JS snippet that restores all translated DOM text nodes from `WeakMap`.
pub fn build_restore_translation_script() -> String {
    "if (typeof window.__browserRustRestoreTranslation === 'function') { window.__browserRustRestoreTranslation(); }"
        .to_string()
}

/// Attaches the native WebView2 `ICoreWebView2_11::add_ContextMenuRequested` translation hook
/// to a Content `WebView`.
#[cfg(target_os = "windows")]
pub fn attach_context_menu(
    webview: &WebView,
    window_id: WindowId,
    tab_id: u64,
    proxy: EventLoopProxy<UserEvent>,
    is_translated: Arc<AtomicBool>,
) -> Result<(), String> {
    let core_webview = webview.webview();
    let core2: ICoreWebView2_2 = core_webview
        .cast()
        .map_err(|e| format!("cast ICoreWebView2_2 failed: {e}"))?;
    let core11: ICoreWebView2_11 = core_webview
        .cast()
        .map_err(|e| format!("cast ICoreWebView2_11 failed: {e}"))?;
    let env = unsafe { core2.Environment() }
        .map_err(|e| format!("ICoreWebView2_2::Environment failed: {e}"))?;
    let env9: ICoreWebView2Environment9 = env
        .cast()
        .map_err(|e| format!("cast ICoreWebView2Environment9 failed: {e}"))?;

    let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else {
            return Ok(());
        };

        let target = unsafe { args.ContextMenuTarget()? };
        let mut has_selection = BOOL::default();
        unsafe { target.HasSelection(&mut has_selection)? };
        let mut show_selection = has_selection.as_bool();
        if show_selection {
            let mut sel_pwstr = PWSTR::null();
            if unsafe { target.SelectionText(&mut sel_pwstr) }.is_ok() {
                let sel_text = take_pwstr(sel_pwstr);
                if sel_text.trim().is_empty() {
                    show_selection = false;
                }
            }
        }

        let menu_items = unsafe { args.MenuItems()? };
        let mut count: u32 = 0;
        unsafe { menu_items.Count(&mut count)? };

        let separator = unsafe {
            env9.CreateContextMenuItem(
                w!(""),
                None::<&IStream>,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR,
            )?
        };
        unsafe { menu_items.InsertValueAtIndex(count, &separator)? };
        count += 1;

        if show_selection {
            let sel_item = unsafe {
                env9.CreateContextMenuItem(
                    w!("Dịch đoạn đã chọn"),
                    None::<&IStream>,
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                )?
            };
            let proxy_sel = proxy.clone();
            let sel_handler = CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                let _ = proxy_sel.send_event(UserEvent::ContextTranslateSelection {
                    window_id,
                    tab_id,
                });
                Ok(())
            }));
            let mut sel_token = 0i64;
            unsafe { sel_item.add_CustomItemSelected(&sel_handler, &mut sel_token)? };
            unsafe { menu_items.InsertValueAtIndex(count, &sel_item)? };
            count += 1;
        }

        let page_item = unsafe {
            env9.CreateContextMenuItem(
                w!("Dịch toàn trang"),
                None::<&IStream>,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
            )?
        };
        let proxy_page = proxy.clone();
        let page_handler = CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
            let _ = proxy_page.send_event(UserEvent::ContextTranslatePage { window_id, tab_id });
            Ok(())
        }));
        let mut page_token = 0i64;
        unsafe { page_item.add_CustomItemSelected(&page_handler, &mut page_token)? };
        unsafe { menu_items.InsertValueAtIndex(count, &page_item)? };
        count += 1;

        if is_translated.load(Ordering::Relaxed) {
            let restore_item = unsafe {
                env9.CreateContextMenuItem(
                    w!("Khôi phục trang gốc"),
                    None::<&IStream>,
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                )?
            };
            let proxy_restore = proxy.clone();
            let restore_handler = CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                let _ = proxy_restore.send_event(UserEvent::ContextRestoreTranslation {
                    window_id,
                    tab_id,
                });
                Ok(())
            }));
            let mut restore_token = 0i64;
            unsafe { restore_item.add_CustomItemSelected(&restore_handler, &mut restore_token)? };
            unsafe { menu_items.InsertValueAtIndex(count, &restore_item)? };
        }

        Ok(())
    }));

    let mut token = 0i64;
    unsafe { core11.add_ContextMenuRequested(&handler, &mut token) }
        .map_err(|e| format!("add_ContextMenuRequested failed: {e}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_percent_encoding_handles_ascii_spaces_and_utf8() {
        assert_eq!(percent_encode_query("hello_world-1.2~"), "hello_world-1.2~");
        assert_eq!(percent_encode_query("hello world!"), "hello%20world%21");
        assert_eq!(
            percent_encode_query("Xin chào & 100%"),
            "Xin%20ch%C3%A0o%20%26%20100%25"
        );

        let url = build_translate_url("Hello world", "vi").expect("valid lang");
        assert_eq!(
            url,
            "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=vi&dt=t&q=Hello%20world"
        );
    }

    #[test]
    fn language_allowlist_validation_blocks_invalid_codes() {
        for valid in [
            "vi", "en", "ja", "ko", "zh-CN", "fr", "de", "es", "th", "ru", "pt", "id",
        ] {
            assert!(validate_target_lang(valid).is_ok(), "{valid} should be valid");
            assert!(build_translate_url("test", valid).is_ok());
        }

        for invalid in ["", "xx", "vi;rm -rf /", "en&foo=bar", "zh-cn"] {
            assert!(
                validate_target_lang(invalid).is_err(),
                "{invalid:?} should be rejected"
            );
            assert!(build_translate_url("test", invalid).is_err());
        }
    }

    #[test]
    fn parses_google_translate_nested_json_array() {
        let sample = r#"[[["Xin chào ","Hello ",null,null,10],["thế giới!","world!",null,null,10]],null,"en",null,null,null,null,[]]"#;
        let parsed = parse_google_translate_response(sample).expect("parse nested array");
        assert_eq!(parsed, "Xin chào thế giới!");

        assert!(parse_google_translate_response("{}").is_err());
        assert!(parse_google_translate_response("not json").is_err());
        assert!(parse_google_translate_response(r#"[[[null]],null]"#).is_err());
    }

    #[test]
    fn batch_chunking_respects_char_limit_and_maps_one_to_one() {
        let items: Vec<String> = (0..10).map(|i| format!("Segment number {i} text")).collect();
        let chunks = chunk_batch_indices(&items, 60);
        assert!(chunks.len() > 1, "expected multiple chunks");
        let flattened: Vec<usize> = chunks.into_iter().flatten().collect();
        assert_eq!(flattened, (0..10).collect::<Vec<_>>());

        // Test grouped sentinel round-trip + whitespace preservation
        let inputs = vec![
            "  Hello  ".to_string(),
            "   ".to_string(),
            "World".to_string(),
            "Rust".to_string(),
        ];
        let translated = translate_batch_with(&inputs, "vi", &|q, _lang| {
            let out = q
                .split(SENTINEL_DELIM)
                .map(|part| format!("TR({part})"))
                .collect::<Vec<_>>()
                .join(SENTINEL_DELIM);
            Ok(out)
        })
        .expect("grouped batch");
        assert_eq!(
            translated,
            vec![
                "  TR(Hello)  ".to_string(),
                "   ".to_string(),
                "TR(World)".to_string(),
                "TR(Rust)".to_string(),
            ]
        );

        // Test fallback when MT drops sentinel delimiter
        let fallback_translated = translate_batch_with(&inputs, "vi", &|q, _lang| {
            if q.contains(SENTINEL_MARKER) {
                Ok("broken merged output without markers".to_string())
            } else {
                Ok(format!("FB({q})"))
            }
        })
        .expect("fallback batch");
        assert_eq!(
            fallback_translated,
            vec![
                "  FB(Hello)  ".to_string(),
                "   ".to_string(),
                "FB(World)".to_string(),
                "FB(Rust)".to_string(),
            ]
        );
    }

    #[test]
    fn js_helpers_avoid_innerhtml_and_use_weakmap_and_shadow_dom() {
        let trigger = build_selection_translate_trigger_script("sel_1");
        assert!(trigger.contains("TranslateSelectionRequest"));
        assert!(trigger.contains("sel_1"));
        assert!(trigger.contains("getSelection"));

        let popup = build_selection_popup_script("Xin chào <script>alert(1)</script>", 100.0, 200.0);
        assert!(popup.contains("attachShadow"));
        assert!(popup.contains("body.textContent = translated"));
        assert!(!popup.contains("innerHTML"));

        let collect = build_collect_page_text_nodes_script("batch_1");
        assert!(collect.contains("batch_1"));
        assert!(CONTENT_TRANSLATE_INIT_JS.contains("WeakMap"));
        assert!(CONTENT_TRANSLATE_INIT_JS.contains("TranslateBatchRequest"));
        assert!(CONTENT_TRANSLATE_INIT_JS.contains("__browserRustRestoreTranslation"));
    }
}
