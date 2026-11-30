# BrowserRust v3 — Technical Architecture & UX Specification

**Status**: Authoritative Specification (Tasks 13–18)  
**Baseline**: BrowserRust v2 (`tao 0.34` + `wry 0.53` + `webview2-com 0.38.2` + `adblock 0.13` + `rusqlite 0.32` + `crates/extensions` + v2 security-audit patches, 54/54 tests passing)  
**Target Platform**: Windows 10/11 (`x86_64-pc-windows-msvc`), Rust edition `2024` (`rust-version = "1.85"`)  
**Scope**: Media Sniffer (Network + MSE + DOM + Floating Video Button), Multi-Threaded HTTP Range & HLS Downloader (`crates/downloader-core`), BitTorrent / Magnet Downloader (`crates/torrent-core`), Per-Tab Unlock Copy, Native Context-Menu Translation, and Settings v3 Consolidation.

---

## 1. Workspace Topology, New Crates & Dependencies

### 1.1 Updated Repository Layout

```text
BrowserRust/
├── Cargo.toml                            # Add "crates/downloader-core" and "crates/torrent-core"
├── crates/
│   ├── adblock-core/                     # Unchanged (v2)
│   ├── extensions/                       # Unchanged (v2)
│   ├── storage/
│   │   └── src/
│   │       ├── lib.rs                    # + v3 settings keys & DownloadState::Paused support
│   │       └── models.rs                 # + 5 BrowserSettings fields, DownloadState::Paused
│   ├── downloader-core/                  # NEW CRATE (Task 13) — Zero external network crates
│   │   ├── Cargo.toml                    # serde, serde_json, thiserror, url ONLY
│   │   └── src/
│   │       ├── lib.rs                    # DownloadManagerCore, DownloadRequest, DownloadProgress
│   │       ├── sanitize.rs               # validate_http_url, sanitize_filename, resolve_safe_dest
│   │       ├── http_range.rs             # Probe (HEAD/Range 0-0), N-chunk parallel curl.exe pool
│   │       └── hls.rs                    # .m3u8 Master/Media parser, parallel segment pool, optional ffmpeg remux
│   ├── torrent-core/                     # NEW CRATE (Task 17) — BitTorrent + DHT + Magnet
│   │   ├── Cargo.toml                    # librqbit (or pure-Rust BitTorrent wrapper), serde, thiserror, url
│   │   └── src/
│   │       ├── lib.rs                    # TorrentManager, TorrentStatus, MagnetUri, pause/resume/cancel
│   │       └── sanitize.rs               # sanitize_path (strict Downloads-dir confinement)
│   └── browser-app/
│       ├── Cargo.toml                    # + downloader-core, torrent-core
│       └── src/
│           ├── main.rs                   # + WebResourceResponseReceived, ContextMenuRequested, magnet: intercept, Unlock Copy
│           ├── ipc.rs                    # + v3 IpcCommand, ContentIpcMessage, IpcEvent, TabSummary, BrowserStatePayload
│           ├── tab_manager.rs            # + unlock_copy, is_translated, media_count per tab
│           ├── media_sniffer.rs          # NEW (Task 14): per-tab sniffed media registry + MSE/DOM/floating-btn script
│           ├── download_manager.rs       # UPGRADED (Tasks 14 & 17): unified WebView2 + downloader-core + torrent-core
│           └── translator.rs             # NEW (Task 16): curl.exe HTTPS batch translator + DOM overlay/WeakMap scripts
└── ui/
    └── chrome/
        ├── index.html                    # + #btn-panel-media, #btn-unlock-copy, #panel-media, upgraded #panel-downloads & #panel-settings
        ├── styles.css                    # + Media drawer, quality pills, speed/threads/peers badges, magnet bar, v3 settings
        └── app.js                        # + Media Drawer, Unlock Copy toggle, Torrent/Pause/Resume controls, Settings v3
```

### 1.2 New Crate Dependencies

#### `crates/downloader-core/Cargo.toml`
Uses **zero external HTTP/TLS/async network crates** to keep `--offline` builds fast and deterministic:
- Workspace crates only: `serde`, `serde_json`, `thiserror`, `url`.
- Network & media tooling:
  - Built-in Windows `curl.exe` (`C:\Windows\System32\curl.exe` / `Command::new("curl.exe")`) for HTTP `HEAD`/probe, `Range` chunk requests (`-r start-end`), and `.m3u8`/`.ts`/`.m4s` fetching.
  - Optional `ffmpeg` on `PATH` (detected once via `Command::new("ffmpeg").arg("-version")`) for lossless stream copy remuxing (`-c copy -movflags +faststart`) when merging HLS segments or separate video+audio tracks into `.mp4`. Falls back cleanly to `.ts` concatenation if `ffmpeg` is absent.
- Concurrency: standard library `std::thread` bounded worker pool + `std::sync::mpsc` progress channel + `Arc<AtomicBool>` cooperative `pause` / `cancel` flags.

#### `crates/torrent-core/Cargo.toml`
- Primary engine: `librqbit` (pure-Rust BitTorrent + DHT + Magnet metadata + multi-peer downloading) if it resolves and compiles cleanly on `x86_64-pc-windows-msvc` without native C/OpenSSL toolchains.
- Fallback: a clean pure-Rust BitTorrent/bencode + Magnet URI manager abstraction implementing the identical public `TorrentManager` trait/API (`start_magnet`, `start_torrent_file`, `pause`, `resume`, `cancel`, `status_channel`) with strict `sanitize_path` enforcement, clearly documented in crate docs.
- Shared workspace deps: `serde`, `serde_json`, `thiserror`, `url`.
- Reports real-time `TorrentProgress` snapshots (`id`, `name`, `total_bytes`, `downloaded_bytes`, `speed_bytes_per_sec`, `peers`, `seeds`, `state`, `save_path`) over a channel to `browser-app`'s `EventLoopProxy<UserEvent>`.

---

## 2. Security-by-Design Rules (Carrying Forward v2 `security-audit` Fixes)

All five v2 security-audit hardening invariants remain mandatory and are extended across every new v3 surface:

1. **Strict Content-WebView IPC Boundary (`ContentIpcMessage`)**:
   - Content WebViews **never** deserialize into `IpcCommand` and **never** accept `ContentShortcut` or any privileged Chrome action (`Navigate`, `ClearHistory`, `OpenDownloadFile`, `StartTorrent`, `DownloadMedia`, `SetDownloadThreads`, etc.).
   - Content WebViews ONLY send strictly scoped `ContentIpcMessage` variants:
     - `FindResult`
     - `ExtensionStorageGet`
     - `ExtensionStorageSet`
     - `MediaDetected` (untrusted page MSE/fetch URL hint — validated by Rust `validate_http_url` before storing)
     - `DomMediaScanResult` (untrusted DOM scan snapshot — validated & capped in count/size by Rust)
     - `TranslateBatchRequest` (carries `request_id`, `mode`, and bounded text segments; Rust never injects raw HTML back)
   - Clicking the **Floating Video Download Button** inside a page does **not** directly start a filesystem write from untrusted JS without validation; it either triggers a validated `MediaDetected` / opens the Chrome Media Drawer or triggers a download only for a URL already verified as `http://`/`https://` and sanitized by `downloader-core`.

2. **Internal `magnet:` Interception (Zero OS Shell Launch)**:
   - In `WebViewBuilder::with_navigation_handler` (and in `IpcCommand::Navigate` / Omnibox handling):
     - Any URI whose lowercase scheme starts with `magnet:` is intercepted immediately.
     - `navigation_handler` emits `UserEvent::MagnetLinkRequested { window_id, uri }` and returns **`false`** so WebView2 never delegates `magnet:` to the Windows shell or an external torrent client.
     - `torrent-core` validates `magnet:?xt=urn:btih:...` (or `urn:btmh:...`) before creating a session.

3. **Path Traversal & Reserved-Name Sanitization (`sanitize_filename` & `sanitize_path`)**:
   - `crates/downloader-core/src/sanitize.rs` (`sanitize_filename`):
     - Rejects/strips `/`, `\`, `..`, NUL/control chars (`\x00..=\x1F`, `\x7F`), Windows forbidden chars (`<>:"|?*`), trailing dots and spaces.
     - Prefixes or rewrites Windows reserved device names (case-insensitive, with or without extension): `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`.
     - Clamps filename length (e.g. `<= 180` chars preserving extension) and falls back to `"download.bin"` if empty.
     - `resolve_safe_dest(downloads_dir, filename)` verifies the final parent directory matches `downloads_dir` and never escapes it.
   - `crates/torrent-core/src/sanitize.rs` (`sanitize_path`):
     - Splits torrent relative paths into components, rejects any `..`, root prefix (`/`), drive prefix (`C:`), UNC prefix (`\\`), empty/control components, and sanitizes every path segment with the same Windows reserved-name and forbidden-char rules.
     - Verifies the joined path remains strictly beneath `downloads_dir` before any file creation.

4. **Hardened Subprocess Invocation (`curl.exe`, `ffmpeg`, `ShellExecuteW`)**:
   - **Zero `cmd.exe` or PowerShell** invocations anywhere in v3.
   - All `curl.exe` calls in `downloader-core` MUST pass:
     ```text
     --proto =https,http --proto-redir =https,http --max-redirs 5 -- <validated_url>
     ```
     and reject any URL not starting with `http://` or `https://` (preventing flag injection even if `--` were omitted).
   - All `curl.exe` calls in `translator.rs` MUST pass:
     ```text
     --proto =https --proto-redir =https --max-redirs 5 -- <https_endpoint>
     ```
   - `ffmpeg` is invoked directly via `Command::new("ffmpeg")` with explicit argument arrays and sanitized local file paths (prefixing `./` or canonicalized absolute paths so filenames cannot be parsed as flags).
   - Opening completed files uses Win32 `ShellExecuteW` (`windows::Win32::UI::Shell::ShellExecuteW`), never `cmd /C start`.

5. **Incognito Isolation & XSS-Safe Rendering**:
   - Incognito windows (`window_state.is_incognito == true`) keep all WebView2 downloads, multi-thread media downloads, and torrent sessions **in memory only** — zero writes to SQLite `downloads` or `history`.
   - All untrusted strings rendered in Top Chrome (`#panel-media`, `#panel-downloads`) or injected overlays (Translation Selection popup) MUST use `textContent` / DOM element creation (never `innerHTML` with unescaped page data).
   - No DRM bypass: `#EXT-X-KEY` encrypted/DRM streams (Widevine/PlayReady/SAMPLE-AES) are detected and reported as unsupported with a clean user-facing error toast.

---

## 3. Data Models, Storage & IPC Protocol Extensions (Tasks 13–18)

All existing v1 and v2 `IpcCommand`, `ContentIpcMessage`, `IpcEvent`, and `BrowserSettings` fields remain backwards-compatible.

### 3.1 `crates/storage/src/models.rs` & SQLite `settings`

#### Extended `BrowserSettings`

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserSettings {
    // --- Existing v1/v2 fields ---
    pub adblock_enabled: bool,
    pub default_search_engine: SearchEngineId,
    pub filters_last_updated: Option<String>,
    pub filters_rule_count: usize,

    // --- New v3 fields ---
    /// Parallel chunk threads for downloader-core (default: 8, clamped 1..=16).
    pub download_threads: u8,
    /// Minimum image size in bytes for Media Drawer & "Download All Images" (default: 4096).
    pub min_image_bytes: u64,
    /// Whether new tabs enable Unlock Copy by default (default: false).
    pub unlock_copy_default: bool,
    /// Whether hovering <video> shows the floating download button (default: true).
    pub floating_video_button: bool,
    /// Target language code for native context-menu translation (default: "vi").
    pub translate_target_lang: String,
}
```

SQLite `settings` key defaults (inserted with `INSERT OR IGNORE`):

| Key | Default Value | Validation / Clamping |
| :--- | :--- | :--- |
| `download_threads` | `'8'` | Clamped to `1..=16` |
| `min_image_bytes` | `'4096'` | Clamped to `0..=10_485_760` (0 B – 10 MiB) |
| `unlock_copy_default` | `'false'` | Boolean (`"true"` / `"false"`) |
| `floating_video_button` | `'true'` | Boolean (`"true"` / `"false"`) |
| `translate_target_lang` | `'vi'` | Allowlist: `vi`, `en`, `ja`, `ko`, `zh-CN`, `fr`, `de`, `es`, `th`, `ru`, `pt`, `id` |

#### Extended `DownloadState`

Add `Paused` to `storage::DownloadState` so multi-thread and torrent downloads persist/report pause state cleanly:

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    InProgress,
    Paused,
    Completed,
    Interrupted,
    Cancelled,
}
```

### 3.2 Media & Download Transfer DTOs (`crates/browser-app/src/ipc.rs`)

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Hls,
    Dash,
    Image,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaQualityOption {
    pub label: String,        // e.g. "1080p", "720p", "480p", "Audio Only"
    pub url: String,          // Resolved media playlist or stream URL
    pub bandwidth: Option<u64>,
    pub resolution: Option<String>,
    pub audio_url: Option<String>, // Optional separate audio track for ffmpeg remux
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedMediaItem {
    pub id: String,
    pub url: String,
    pub kind: MediaKind,
    pub mime_type: String,
    pub filename: String,
    pub referer: String,
    pub size_bytes: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub is_hls: bool,
    pub variants: Vec<MediaQualityOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatchImageDownloadItem {
    pub url: String,
    pub filename: String,
    pub referer: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadEngineKind {
    WebView2,
    MultiThread,
    Hls,
    Torrent,
}

/// Enriched download snapshot pushed to Top Chrome (wraps storage::DownloadEntry + live v3 telemetry).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadItemView {
    #[serde(flatten)]
    pub entry: DownloadEntry,
    pub engine: DownloadEngineKind,
    pub speed_bytes_per_sec: u64,
    pub active_threads: u8,
    pub peers: u32,
    pub seeds: u32,
    pub can_pause: bool,
    pub can_resume: bool,
}
```

### 3.3 New `IpcCommand` Variants (Top Chrome → Rust)

Added to `IpcCommand` (`#[serde(tag = "type", content = "payload")]`):

```rust
    // --- New v3 variants ---
    GetTabMedia,
    ScanTabDomMedia,
    DownloadMedia {
        url: String,
        filename: Option<String>,
        referer: Option<String>,
        is_hls: bool,
        audio_url: Option<String>,
    },
    DownloadAllImages {
        items: Vec<BatchImageDownloadItem>,
    },
    ToggleUnlockCopy,
    SetTranslateTargetLang {
        lang: String,
    },
    SetDownloadThreads {
        threads: u8,
    },
    SetMinImageBytes {
        bytes: u64,
    },
    SetUnlockCopyDefault {
        enabled: bool,
    },
    SetFloatingVideoButton {
        enabled: bool,
    },
    StartTorrent {
        source: String, // magnet:?xt=... URI or local .torrent file path
    },
    PauseDownload {
        id: i64,
    },
    ResumeDownload {
        id: i64,
    },
    TranslatePage,
    RestoreOriginalPage,
```

### 3.4 New `ContentIpcMessage` Variants (Content WebView → Rust)

Strictly scoped, non-privileged enum:

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranslateMode {
    Selection,
    Page,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DomMediaCandidate {
    pub url: String,
    pub kind: MediaKind,
    pub mime_type: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub filename: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload")]
pub enum ContentIpcMessage {
    // --- Existing v2 variants (unchanged) ---
    FindResult {
        active_match: usize,
        total_matches: usize,
    },
    ExtensionStorageGet {
        request_id: String,
        extension_id: String,
        keys: Option<Vec<String>>,
    },
    ExtensionStorageSet {
        request_id: String,
        extension_id: String,
        items: serde_json::Value,
    },

    // --- New v3 variants ---
    MediaDetected {
        url: String,
        kind: MediaKind,
        mime_type: Option<String>,
        referer: Option<String>,
        trigger_download: bool, // true when user clicked the Floating Video Button
    },
    DomMediaScanResult {
        items: Vec<DomMediaCandidate>,
    },
    TranslateBatchRequest {
        request_id: String,
        mode: TranslateMode,
        texts: Vec<String>,
        anchor_x: Option<i32>,
        anchor_y: Option<i32>,
    },
}
```

### 3.5 Extended `TabSummary`, `BrowserStatePayload`, and `IpcEvent` (Rust → Top Chrome)

#### `TabSummary` additions
```rust
    pub unlock_copy: bool,
    pub is_translated: bool,
    pub media_count: usize,
```

#### `BrowserStatePayload` additions
```rust
    pub active_unlock_copy: bool,
    pub active_is_translated: bool,
    pub active_media_count: usize,
    pub download_threads: u8,
    pub min_image_bytes: u64,
    pub unlock_copy_default: bool,
    pub floating_video_button: bool,
    pub translate_target_lang: String,
```

#### New `IpcEvent` variants
```rust
    TabMediaData {
        tab_id: u64,
        items: Vec<DetectedMediaItem>,
    },
    DownloadViewsData {
        items: Vec<DownloadItemView>,
    },
    DownloadViewProgress {
        item: DownloadItemView,
    },
```
*(Existing `DownloadsData` / `DownloadProgress` can either be kept or superseded by `DownloadViewsData` / `DownloadViewProgress`; keeping `DownloadItemView` with `#[serde(flatten)] entry: DownloadEntry` ensures backwards-compatible JSON fields for `app.js` while exposing live `speed_bytes_per_sec`, `active_threads`, `peers`, `seeds`, `can_pause`, and `can_resume`.)*

---

## 4. WebView2 Native Hooks (`webview2-com 0.38.2`)

### 4.1 Media Sniffer Hook — `ICoreWebView2_2::add_WebResourceResponseReceived`

Attached to every Content WebView in `media_sniffer::attach_response_sniffer(webview, window_id, tab_id, proxy)`:

1. Cast `wry::WebViewExtWindows::webview(webview)` (`ICoreWebView2`) to `ICoreWebView2_2`.
2. Register `WebResourceResponseReceivedEventHandler::create(...)`:
   - Read `args.Request()?` → `Uri()`, `Headers()` (extract `Referer` and `User-Agent`).
   - Read `args.Response()?` → `StatusCode()` (accept `200` / `206`), `Headers()` (extract `Content-Type` and `Content-Length`).
   - Filter for media candidates:
     - URL path/query matches `.m3u8` (`MediaKind::Hls`) or `.mpd` (`MediaKind::Dash`), OR
     - `Content-Type` starts with `video/`, `audio/`, `image/`, `application/vnd.apple.mpegurl`, `application/x-mpegurl`, `application/dash+xml`.
   - Ignore `data:` / `blob:` / non-HTTP(S) URIs (MSE `blob:` players are captured via the lightweight `fetch`/`XHR` `initialization_script` sending `ContentIpcMessage::MediaDetected`).
   - Emit `UserEvent::MediaResponseSniffed { window_id, tab_id, candidate }` to the main event loop.
3. On `UserEvent::MediaResponseSniffed`:
   - Deduplicate per `(tab_id, normalized_url)` inside `TabMediaRegistry` (cleared on top-level navigation).
   - If `candidate.is_hls`, spawn a background worker calling `downloader_core::hls::fetch_and_parse_master(url, referer, user_agent)` to attach `Vec<MediaQualityOption>` (`1080p`, `720p`, `480p`, `Audio Only`), then emit updated `TabMediaData` + `StateUpdate` (`active_media_count`).
4. **Floating Video Download Button & DOM Scanner**:
   - Injected via `with_initialization_script` alongside the MSE `fetch`/`XHR` hook.
   - Tracks `mouseover` on `<video>` elements; when `window.__brFloatingVideoBtn === true`, anchors a compact pill button (`↓ Download`) at the top-right corner of the `<video>` bounding rect (styled in Shadow DOM or isolated high-`z-index` container to avoid page CSS bleed).
   - On `ScanTabDomMedia`, scans `<video>`, `<source>`, `meta[property="og:video"]`, highest-resolution `img[srcset]`/`<img src>`, and lightweight site-aware JSON/script extractors (Facebook, TikTok, Instagram, Twitter/X, YouTube/embed, streaming pages) and posts `ContentIpcMessage::DomMediaScanResult`.

### 4.2 Native Context-Menu Translation Hook — `ICoreWebView2_11::add_ContextMenuRequested`

Attached to every Content WebView in `translator::attach_context_menu(webview, window_id, tab_id, proxy, is_translated_flag)`:

1. Cast `ICoreWebView2` to `ICoreWebView2_11` and obtain `ICoreWebView2Environment9` (via `ICoreWebView2_2::Environment()?.cast::<ICoreWebView2Environment9>()`).
2. Register `ContextMenuRequestedEventHandler::create(...)`:
   - Inspect `let target = args.ContextMenuTarget()?;` and `let has_selection = target.HasSelection()?.as_bool();`.
   - Obtain `let menu_items = args.MenuItems()?;`.
   - Insert a native separator (`COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR`).
   - **Item 1 (conditional on `has_selection`)**:
     - Label: `"Dịch đoạn đã chọn"` (`CreateContextMenuItem(..., COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND)`).
     - `add_CustomItemSelected` emits `UserEvent::ContextMenuTranslateSelection { window_id, tab_id }`.
   - **Item 2 (always visible)**:
     - Label: `"Dịch toàn trang"`.
     - `add_CustomItemSelected` emits `UserEvent::ContextMenuTranslatePage { window_id, tab_id }`.
   - **Item 3 (conditional on `is_translated_flag.load(Ordering::Relaxed)`)**:
     - Label: `"Khôi phục trang gốc"`.
     - `add_CustomItemSelected` emits `UserEvent::ContextMenuRestorePage { window_id, tab_id }`.
3. **Execution Flow**:
   - `ContextMenuTranslateSelection`: evaluates JS in the Content WebView to read `window.getSelection().toString().trim()` + bounding rect, posting `ContentIpcMessage::TranslateBatchRequest { request_id, mode: TranslateMode::Selection, texts: vec![selection], anchor_x, anchor_y }`.
   - `ContextMenuTranslatePage` / `IpcCommand::TranslatePage`: evaluates a `TreeWalker` script skipping `<script>`, `<style>`, `<code>`, `<pre>`, `<noscript>`, `<textarea>`, storing original strings in `window.__brOrigTextMap = new WeakMap()`, and posting chunked `ContentIpcMessage::TranslateBatchRequest { mode: TranslateMode::Page, ... }`.
   - Rust `translator.rs` spawns a background thread executing `curl.exe --proto =https --proto-redir =https --max-redirs 5 -- ...`, parses translated strings, and injects the result back via `evaluate_script` using `textContent` / `node.nodeValue` only.
   - `ContextMenuRestorePage` / `IpcCommand::RestoreOriginalPage`: restores all text nodes from `WeakMap` and sets `tab.is_translated = false`.

### 4.3 Internal `magnet:` Hook (`with_navigation_handler`)

In `main.rs` Content WebView builder:
```rust
.with_navigation_handler(move |uri: String| {
    if uri.trim_start().to_ascii_lowercase().starts_with("magnet:") {
        let _ = nav_proxy.send_event(UserEvent::MagnetLinkRequested { window_id, uri });
        return false; // Block OS shell launch; route internally to torrent-core
    }
    true
})
```
Similarly, `IpcCommand::Navigate { input }` checks for `magnet:` before calling `resolve_omnibox_input` and routes directly into `StartTorrent { source: input }` (opening `#panel-downloads`).

---

## 5. UI & CSS Design System (`ui/chrome`)

All v3 additions follow BrowserRust's existing dark/light/incognito CSS token architecture (`styles.css`), 76px fixed chrome height (expanding cleanly via `SetDrawerOpen` when drawers open), and zero-`innerHTML` untrusted string rendering.

### 5.1 Navigation Toolbar Additions (`#nav-toolbar` → `.utility-group`)

Placed between `#btn-adblock` and the drawer buttons:

1. **Unlock Copy Toggle (`#btn-unlock-copy`)**:
   - Compact icon button (padlock / unlocked-clipboard SVG).
   - Synced to `state.active_unlock_copy`: adds `.is-active` (`color: var(--accent-primary); background: rgba(var(--accent-rgb), 0.14)`) and updates `aria-pressed` + tooltip (`"Unlock Copy: ON (this tab)"` / `"Unlock Copy: OFF"`).
   - Clicking sends `IpcCommand::ToggleUnlockCopy`.
2. **Media Sniffer Button (`#btn-panel-media`)**:
   - Video/film-strip icon button with live numeric badge `#media-badge` (styled identically to `#downloads-badge`, hidden when `active_media_count === 0`).
   - Clicking opens `#panel-media` and dispatches `IpcCommand::GetTabMedia` + `IpcCommand::ScanTabDomMedia`.

### 5.2 Media Drawer (`#panel-media` inside `#chrome-drawer`)

- **Header**: Title `"Media Sniffer"`, segmented tab switcher:
  - **Videos** (`#media-tab-videos`, active by default) — shows video/HLS/DASH/audio items.
  - **Images** (`#media-tab-images`) — shows detected images filtered by `min_image_bytes`.
  - Refresh/Rescan button (`#btn-rescan-media` → `ScanTabDomMedia`) + Drawer Close button.
- **Videos Tab**:
  - Each row displays sanitized `filename`, MIME/stream badge (`HLS`, `MP4`, `AUDIO`), and size (if known).
  - **Quality Selector Pills** (for HLS Master Playlists or multi-variant items): interactive pill strip (`1080p`, `720p`, `480p`, `Audio`) with `.is-selected` highlight; defaults to highest resolution.
  - **Download** button sends `IpcCommand::DownloadMedia { url, filename, referer, is_hls, audio_url }` and opens/pulses `#downloads-badge`.
- **Images Tab**:
  - Top action bar: inline min-size filter indicator (e.g. `Min size: 4 KB`, editable/synced with `min_image_bytes`) + **"Download All Images (N)"** primary button (`#btn-download-all-images` → `IpcCommand::DownloadAllImages { items }`).
  - Compact grid/list of filtered images showing dimensions (`WxH`), size (`KB`), filename, and per-image **Download** button.

### 5.3 Upgraded Downloads Drawer (`#panel-downloads`)

- **Torrent / Magnet Bar** (compact row directly below header, matching `.extensions-install-bar`):
  - Text input `#torrent-source-input` (`placeholder="Paste magnet:?xt=... link or path to .torrent file"`).
  - Button `#btn-start-torrent` (`"Add Torrent"` → `IpcCommand::StartTorrent { source }`).
- **Download Item Rows**:
  - Filename + engine pill (`8T` / `HLS` / `Torrent` / `Direct`).
  - Progress bar (`0–100%`) + live telemetry line:
    - Received / Total (`12.4 MB / 48.0 MB`)
    - Live speed (`4.82 MB/s`)
    - Threads badge (`8 threads`) for `MultiThread`/`Hls`, or Peers/Seeds badge (`14 peers · 6 seeds`) for `Torrent`.
  - Row actions (contextual by `state`):
    - `InProgress`: **Pause** (`PauseDownload`, when `can_pause`) + **Cancel** (`CancelDownload`).
    - `Paused`: **Resume** (`ResumeDownload`, when `can_resume`) + **Cancel** (`CancelDownload`).
    - `Completed`: **Open File** (`OpenDownloadFile`) + **Open Folder** (`OpenDownloadFolder`).

### 5.4 Settings v3 Controls (`#panel-settings`)

Append a `"v3 Features"` section inside `.settings-body` using the existing `.setting-row` / `.toggle-switch` / `.setting-select` patterns:

| Control | Element ID | Type & Range | IPC Command |
| :--- | :--- | :--- | :--- |
| Translate Target Language | `#setting-translate-lang` | `<select>` (`vi`, `en`, `ja`, `ko`, `zh-CN`, `fr`, `de`, `es`, `th`, `ru`, `pt`, `id`) | `SetTranslateTargetLang { lang }` |
| Multi-Thread Downloads | `#setting-download-threads` | `<input type="range" min="1" max="16">` + value label (`8 threads`) | `SetDownloadThreads { threads }` |
| Minimum Image Filter | `#setting-min-image-kb` | `<input type="number" min="0" max="10240">` (`KB`, converted `× 1024` to bytes) | `SetMinImageBytes { bytes }` |
| Default Unlock Copy | `#setting-unlock-copy-default` | `.toggle-switch` checkbox | `SetUnlockCopyDefault { enabled }` |
| Floating Video Button | `#setting-floating-video-btn` | `.toggle-switch` checkbox | `SetFloatingVideoButton { enabled }` |

All 5 controls hydrate immediately from `BrowserStatePayload` on every `StateUpdate` and persist immediately to SQLite on change.
