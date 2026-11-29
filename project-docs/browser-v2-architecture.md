# BrowserRust v2 — Technical Architecture & UX Specification

**Status**: Authoritative Specification (Tasks 8–12)  
**Baseline**: BrowserRust v1 MVP (`tao 0.34` + `wry 0.53.5` + `adblock 0.13` + `rusqlite 0.32`)  
**Target Platform**: Windows 10/11 (`x86_64-pc-windows-msvc`)  
**Strategy**: **Option E1** — Lightweight `wry` WebView2 core + Chrome-parity UX + Unpacked Manifest V3 (`content_scripts`, `storage.local`, `default_popup`) & `.user.js` Userscript Engine (`crates/extensions`).

---

## 1. Workspace Topology & Crate Boundaries (v2 Additions)

### 1.1 Updated Repository Layout

```text
BrowserRust/
├── Cargo.toml                            # Add "crates/extensions" to workspace members
├── crates/
│   ├── adblock-core/
│   │   ├── Cargo.toml
│   │   ├── assets/default_filters.txt    # Bundled fallback rules
│   │   └── src/lib.rs                    # + External filter dir loading, rule count, hot-reload
│   ├── storage/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                    # + downloads, extensions, extension_storage CRUD
│   │       └── models.rs                 # + DownloadEntry, DownloadState, ExtensionRecord, ExtensionKind
│   ├── extensions/                       # NEW CRATE (Task 12)
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                    # ExtensionRegistry, payload builder
│   │       ├── manifest.rs               # MV3 manifest.json parser
│   │       ├── userscript.rs             # ==UserScript== header parser
│   │       ├── matcher.rs                # Chrome match-pattern & @include glob matcher
│   │       └── bridge.rs                 # browser.storage.local + GM_* JS polyfill generator
│   └── browser-app/
│       ├── Cargo.toml                    # + extensions = { path = "../extensions" }, ureq = "2"
│       └── src/
│           ├── main.rs                   # Multi-window (Normal + Incognito), ShortcutAction, IPC
│           ├── ipc.rs                    # Extended IpcCommand, IpcEvent, ContentIpcMessage
│           ├── tab_manager.rs            # + closed_tabs stack, zoom, pin/mute, find-in-page, find_bar_open
│           ├── adblock_interceptor.rs    # + Arc<RwLock<AdblockEngine>> for live filter updates
│           ├── download_manager.rs       # NEW: WebView2 DownloadStarting + Shell open helpers
│           └── filter_updater.rs         # NEW: Background EasyList/EasyPrivacy downloader
└── ui/
    └── chrome/
        ├── index.html                    # + Find bar, Zoom pill, Downloads & Extensions drawers, Incognito badge
        ├── styles.css                    # + Find bar, pinned/muted tab, drawers, [data-incognito="true"] tokens
        └── app.js                        # + Layer-1 shortcuts, Find bar, Zoom pill, Downloads/Extensions UI
```

---

## 2. IPC Protocol Extensions (`crates/browser-app/src/ipc.rs`)

All v1 `IpcCommand` and `IpcEvent` variants remain **100% backwards-compatible**.

### 2.1 Top Chrome → Rust Commands (`IpcCommand`)

Serialized with `#[serde(tag = "type", content = "payload")]`:

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutActionId {
    NewTab,
    CloseTab,
    ReopenClosedTab,
    NextTab,
    PrevTab,
    SelectTab1,
    SelectTab2,
    SelectTab3,
    SelectTab4,
    SelectTab5,
    SelectTab6,
    SelectTab7,
    SelectTab8,
    SelectLastTab,
    FocusOmnibox,
    Back,
    Forward,
    Reload,
    HardReload,
    StopOrClosePopup,
    ToggleFullscreen,
    BookmarkPage,
    OpenHistory,
    OpenDownloads,
    OpenFind,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenDevtools,
    NewIncognitoWindow,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ZoomDirection {
    In,
    Out,
    Reset,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FindDirection {
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExtensionInstallKind {
    Unpacked,
    Userscript,
}
```

New variants added to `IpcCommand`:

```rust
pub enum IpcCommand {
    // --- Existing v1 variants (unchanged) ---
    Ready,
    NewTab { url: Option<String> },
    SwitchTab { tab_id: u64 },
    CloseTab { tab_id: u64 },
    Navigate { input: String },
    Back,
    Forward,
    Reload,
    Stop,
    ToggleBookmark,
    ToggleAdblock { scope: AdblockToggleScope },
    SetSearchEngine { engine: SearchEngineId },
    GetBookmarks,
    DeleteBookmark { id: i64 },
    GetHistory { query: Option<String>, limit: Option<u32> },
    ClearHistory,
    SetDrawerOpen { open: bool, panel_height: u32 },

    // --- New v2 variants ---
    ShortcutAction { action: ShortcutActionId },
    ReopenClosedTab,
    SetZoom { direction: ZoomDirection },
    FindInPage { query: String, direction: FindDirection },
    CloseFindBar,
    PinTab { tab_id: u64, pinned: bool },
    MuteTab { tab_id: u64, muted: bool },
    GetDownloads,
    OpenDownloadFile { id: i64 },
    OpenDownloadFolder { id: i64 },
    CancelDownload { id: i64 },
    ClearDownloads,
    NewIncognitoWindow,
    UpdateAdblockFilters,
    LoadCustomFiltersFile { path: String },
    InstallExtension { kind: ExtensionInstallKind, path: Option<String> }, // None => open native picker
    ToggleExtension { id: String, enabled: bool },
    RemoveExtension { id: String },
    GetExtensions,
    ExtensionStorageGet { extension_id: String, keys: Option<Vec<String>> },
    ExtensionStorageSet { extension_id: String, items: serde_json::Value },
}
```

### 2.2 Content WebView → Rust Messages (`ContentIpcMessage`)

Content WebViews have their own `with_ipc_handler` (separate from Top Chrome) and **only** accept a restricted, non-privileged enum:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum ContentIpcMessage {
    ContentShortcut { action: ShortcutActionId },
    FindResult { current: u32, total: u32 },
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
}
```

> **Security Boundary**: Content WebViews can **never** invoke `Navigate`, `ClearHistory`, `InstallExtension`, `OpenDownloadFile`, or any privileged `IpcCommand`. The Content `with_ipc_handler` deserializes strictly into `ContentIpcMessage`.

### 2.3 Rust → Top Chrome Events (`IpcEvent`)

Extended `TabSummary` & `BrowserStatePayload`:

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TabSummary {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub blocked_count: u64,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub zoom_factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BrowserStatePayload {
    pub tabs: Vec<TabSummary>,
    pub active_tab_id: u64,
    pub current_url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_loading: bool,
    pub is_bookmarked: bool,
    pub adblock_enabled: bool,
    pub adblock_global_enabled: bool,
    pub global_blocked_count: u64,
    pub per_tab_blocked_count: u64,
    pub search_engine: SearchEngineId,
    // --- New v2 fields ---
    pub is_incognito: bool,
    pub active_zoom_factor: f64,
    pub find_bar_open: bool,
    pub active_downloads_count: u32,
    pub filters_rule_count: u32,
    pub filters_last_updated: Option<i64>,
}
```

New `IpcEvent` variants:

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum IpcEvent {
    // --- Existing v1 ---
    StateUpdate(BrowserStatePayload),
    BookmarksData { bookmarks: Vec<Bookmark> },
    HistoryData { entries: Vec<HistoryEntry> },
    ErrorToast { message: String },

    // --- New v2 ---
    FocusOmnibox,
    OpenPanel { panel: String }, // "history" | "downloads" | "extensions" | "settings"
    FindBarState { open: bool, current: u32, total: u32 },
    DownloadsData { downloads: Vec<storage::DownloadEntry> },
    DownloadProgress(storage::DownloadEntry),
    ExtensionsData { extensions: Vec<storage::ExtensionRecord> },
    FilterUpdateStatus {
        updating: bool,
        rule_count: u32,
        last_updated: Option<i64>,
        error: Option<String>,
    },
}
```

---

## 3. 2-Layer Chrome-Standard Shortcut Interception

Because Top Chrome and Content WebViews are separate Win32 child `HWND`s, whichever WebView currently has keyboard focus receives `keydown` events. Both layers run the **exact same shortcut mapping** and forward to `ShortcutAction`.

### 3.1 Shortcut Mapping Table

| Key Combination | `ShortcutActionId` | Notes |
| :--- | :--- | :--- |
| `Ctrl+T` | `NewTab` | Opens new tab |
| `Ctrl+W`, `Ctrl+F4` | `CloseTab` | Closes active tab (if `is_pinned`, switches/ignores per §3.3) |
| `Ctrl+Shift+T` | `ReopenClosedTab` | Pops LIFO `closed_tabs` stack |
| `Ctrl+Tab` | `NextTab` | Cycles forward wrapping around |
| `Ctrl+Shift+Tab` | `PrevTab` | Cycles backward wrapping around |
| `Ctrl+1` .. `Ctrl+8` | `SelectTab1` .. `SelectTab8` | Selects 0-based index `0..7` if present |
| `Ctrl+9` | `SelectLastTab` | Selects last tab in `tab_order` |
| `Ctrl+L`, `Alt+D` | `FocusOmnibox` | Focuses & selects `#omnibox-input` in Top Chrome |
| `Alt+ArrowLeft` | `Back` | History back |
| `Alt+ArrowRight` | `Forward` | History forward |
| `Ctrl+R`, `F5` | `Reload` | Standard reload |
| `Ctrl+Shift+R`, `Ctrl+F5` | `HardReload` | Reload bypassing cache (`location.reload(true)` / `ClearBrowsingData` / cache-bust) |
| `Escape` | `StopOrClosePopup` | Closes Find bar / Drawer if open, else stops active load |
| `F11` | `ToggleFullscreen` | Toggles `Fullscreen::Borderless(None)` |
| `Ctrl+D` | `BookmarkPage` | Toggles bookmark for active tab |
| `Ctrl+H` | `OpenHistory` | Toggles History drawer |
| `Ctrl+J` | `OpenDownloads` | Toggles Downloads drawer |
| `Ctrl+F` | `OpenFind` | Opens Find-in-Page bar & focuses find input |
| `Ctrl++`, `Ctrl+=`, `Ctrl+NumpadAdd` | `ZoomIn` | Steps up `ZOOM_STEPS` |
| `Ctrl+-`, `Ctrl+NumpadSubtract` | `ZoomOut` | Steps down `ZOOM_STEPS` |
| `Ctrl+0`, `Ctrl+Numpad0` | `ZoomReset` | Resets zoom to `1.0` |
| `F12`, `Ctrl+Shift+I` | `OpenDevtools` | Calls `webview.open_devtools()` |
| `Ctrl+Shift+N` | `NewIncognitoWindow` | Spawns new InPrivate window |

### 3.2 Layer 2: Content WebView `initialization_script`

Injected into every Content WebView via `WebViewBuilder::with_initialization_script(CONTENT_SHORTCUT_INIT_JS)`:

```javascript
(() => {
  if (window.__browserRustShortcutsInit) return;
  window.__browserRustShortcutsInit = true;

  function resolveShortcut(e) {
    const ctrl = e.ctrlKey && !e.altKey && !e.metaKey;
    const alt = e.altKey && !e.ctrlKey && !e.metaKey;
    const shift = e.shiftKey;
    const key = e.key.toLowerCase();

    if (e.key === 'F5' && !ctrl && !alt && !shift) return 'reload';
    if (e.key === 'F5' && ctrl && !shift) return 'hard_reload';
    if (e.key === 'F11' && !ctrl && !alt && !shift) return 'toggle_fullscreen';
    if (e.key === 'F12' && !ctrl && !alt && !shift) return 'open_devtools';
    if (e.key === 'Escape' && !ctrl && !alt && !shift) return 'stop_or_close_popup';

    if (alt && !shift) {
      if (e.key === 'ArrowLeft') return 'back';
      if (e.key === 'ArrowRight') return 'forward';
      if (key === 'd') return 'focus_omnibox';
    }

    if (ctrl && !shift) {
      if (key === 't') return 'new_tab';
      if (key === 'w' || e.key === 'F4') return 'close_tab';
      if (e.key === 'Tab') return 'next_tab';
      if (key === 'l') return 'focus_omnibox';
      if (key === 'r') return 'reload';
      if (key === 'd') return 'bookmark_page';
      if (key === 'h') return 'open_history';
      if (key === 'j') return 'open_downloads';
      if (key === 'f') return 'open_find';
      if (key === '=' || key === '+' || e.code === 'NumpadAdd') return 'zoom_in';
      if (key === '-' || e.code === 'NumpadSubtract') return 'zoom_out';
      if (key === '0' || e.code === 'Numpad0') return 'zoom_reset';
      if (key >= '1' && key <= '8') return 'select_tab_' + key;
      if (key === '9') return 'select_last_tab';
    }

    if (ctrl && shift) {
      if (key === 't') return 'reopen_closed_tab';
      if (e.key === 'Tab') return 'prev_tab';
      if (key === 'r') return 'hard_reload';
      if (key === 'i') return 'open_devtools';
      if (key === 'n') return 'new_incognito_window';
    }
    return null;
  }

  window.addEventListener('keydown', (e) => {
    const action = resolveShortcut(e);
    if (!action) return;
    // Allow Escape inside page inputs only if find bar isn't open? We forward Escape
    // without preventDefault unless needed, or preventDefault for Chrome combos:
    if (action !== 'stop_or_close_popup') {
      e.preventDefault();
      e.stopPropagation();
    }
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      window.ipc.postMessage(JSON.stringify({
        type: 'ContentShortcut',
        payload: { action }
      }));
    }
  }, true);
})();
```

> **Note on `FocusOmnibox` (`Ctrl+L` / `Alt+D`)**: Because the Content WebView `HWND` currently has Win32 focus, Rust Core must call `chrome_webview.focus()` (via `wry::WebView::focus()`) **before** evaluating `IpcEvent::FocusOmnibox` so the cursor actually enters `#omnibox-input`.

### 3.3 Pinned Tab & Closed Tab Rules (`TabManager`)

- `closed_tabs: Vec<ClosedTabEntry>` (`{ url: String, title: String }`, capped at `32` entries).
- On `close_tab(tab_id)`:
  - If `tab.is_pinned` is `true` and closed via `Ctrl+W`, **ignore** `Ctrl+W` (standard Chrome protection against accidental close of pinned tabs; explicit context-menu "Unpin" or unpinning first allows closing).
  - Otherwise push `{ url, title }` to `closed_tabs` (skip `about:blank`).
- On `pin_tab(tab_id, pinned)`:
  - Update `tab.is_pinned = pinned`.
  - Re-sort `tab_order` stably so all pinned tabs remain contiguous at the left of the tab strip.

---

## 4. WebView2 Native APIs (`wry 0.53.5` + `webview2-com 0.38.2`)

Verified against `wry 0.53.5` and `webview2-com 0.38.2` in the workspace:

### 4.1 Per-Tab Zoom (`SetZoomFactor`)

- `wry 0.53.5` exposes `webview.zoom(scale_factor: f64) -> wry::Result<()>`, which directly calls `ICoreWebView2Controller::SetZoomFactor(scale_factor)`.
- Chrome-standard zoom steps:
  ```rust
  pub const ZOOM_STEPS: &[f64] = &[
      0.25, 0.33, 0.50, 0.67, 0.75, 0.80, 0.90,
      1.00, 1.10, 1.25, 1.50, 1.75, 2.00, 2.50, 3.00,
  ];
  ```
- Each `Tab` stores `zoom_factor: f64` (default `1.0`). Switching tabs reapplies `tab.webview.zoom(tab.zoom_factor)` if needed; `Ctrl++`/`Ctrl+-`/`Ctrl+0` updates `tab.zoom_factor`, calls `tab.webview.zoom(new_factor)`, and emits `StateUpdate`.

### 4.2 Tab Audio Mute (`SetIsMuted`)

- Obtain `ICoreWebView2` via `wry::WebViewExtWindows::webview(&tab.webview)`.
- Cast to `ICoreWebView2_8`:
  ```rust
  let core8: ICoreWebView2_8 = tab.webview.webview().cast()?;
  unsafe { core8.SetIsMuted(BOOL::from(muted))?; }
  ```
- Store `is_muted: bool` on `Tab` and emit `StateUpdate`.

### 4.3 Native Download Manager (`add_DownloadStarting`)

- In `download_manager::attach_download_handler(webview: &WebView, proxy: EventLoopProxy<UserEvent>, is_incognito: bool)`:
  1. Cast `webview.webview()` to `ICoreWebView2_4`.
  2. Register `DownloadStartingEventHandler`:
     - Extract `args.DownloadOperation()?` (`ICoreWebView2DownloadOperation`).
     - Read `uri` (`Uri()`), `save_path` (`ResultFilePath()`), `total_bytes` (`TotalBytesToReceive()`).
     - Derive `filename` from `Path::new(&save_path).file_name()`.
     - Register `BytesReceivedChangedEventHandler` and `StateChangedEventHandler` on `ICoreWebView2DownloadOperation` (storing active `ICoreWebView2DownloadOperation` in a thread-local/main-thread map keyed by `download_id: i64` so `CancelDownload` can call `op.Cancel()`).
     - Forward `UserEvent::DownloadStarted`, `UserEvent::DownloadProgress`, `UserEvent::DownloadStateChanged` to the main event loop via `EventLoopProxy`.
     - If `!is_incognito`, persist to SQLite `downloads` table; if `is_incognito`, keep in-memory only for that window.
  3. **Open File / Open Folder**:
     - `OpenDownloadFile { id }`: `std::process::Command::new("cmd").args(["/C", "start", "", &save_path]).spawn()` (or `ShellExecuteW`).
     - `OpenDownloadFolder { id }`: `std::process::Command::new("explorer").arg(format!("/select,{}", save_path)).spawn()`.

### 4.4 DevTools & Fullscreen

- **DevTools (`F12` / `Ctrl+Shift+I`)**: `tab.webview.open_devtools()` (natively exposed on `wry::WebView`).
- **Fullscreen (`F11`)**: Toggle `window.set_fullscreen(Some(tao::window::Fullscreen::Borderless(None)))` / `window.set_fullscreen(None)`.

### 4.5 Incognito / InPrivate Mode (`Ctrl+Shift+N`)

- `wry 0.53.5` natively supports `WebViewBuilder::with_incognito(true)`, which internally calls `ICoreWebView2ControllerOptions::SetIsInPrivateModeEnabled(true)`.
- **Multi-Window Architecture (`main.rs`)**:
  - Refactor single-window state into `BrowserWindowState` stored in `windows: HashMap<WindowId, BrowserWindowState>`.
  - Each `UserEvent` carries `window_id: WindowId` so callbacks route to the exact window that owns the tab.
  - `BrowserWindowState` has `is_incognito: bool`.
  - When `is_incognito == true`:
    - All Content WebViews in that window are built with `.with_incognito(true)`.
    - `storage.record_history(...)` is **skipped** on `PageLoadFinished`.
    - Downloads are tracked in-memory only (not written to SQLite `downloads`).
    - `StateUpdate` sends `is_incognito: true` so Top Chrome renders the Incognito theme & badge.

### 4.6 EasyList / EasyPrivacy Filter Updater (`filter_updater.rs`)

- Filter storage directory: `%LOCALAPPDATA%\BrowserRust\filters\` (`easylist.txt`, `easyprivacy.txt`, optional `custom.txt`).
- `AdblockEngine` in `crates/adblock-core` gains:
  - `AdblockEngine::from_filter_dir(dir: &Path) -> Result<(Self, u32), AdblockError>` (reads `easylist.txt`, `easyprivacy.txt`, `custom.txt` if present, falling back to `default_filters.txt`), returning `(engine, rule_count)`.
  - `rule_count(&self) -> u32`.
- `browser-app` wraps the active engine in `Arc<RwLock<AdblockEngine>>`.
- `UpdateAdblockFilters` spawns a background `std::thread::spawn` using `ureq` (no `tokio` runtime needed) to fetch:
  - EasyList: `https://easylist.to/easylist/easylist.txt`
  - EasyPrivacy: `https://easylist.to/easylist/easyprivacy.txt`
- Writes atomically to `.tmp` then renames, compiles a new `AdblockEngine`, swaps `*shared_engine.write().unwrap() = new_engine`, persists `filters_last_updated` + `filters_rule_count` in `storage`, and emits `IpcEvent::FilterUpdateStatus`.

---

## 5. SQLite Schema Additions (`crates/storage`)

Append to `SCHEMA_SQL` in `crates/storage/src/lib.rs`:

```sql
CREATE TABLE IF NOT EXISTS downloads (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    url            TEXT NOT NULL,
    filename       TEXT NOT NULL,
    save_path      TEXT NOT NULL,
    total_bytes    INTEGER NOT NULL DEFAULT 0,
    received_bytes INTEGER NOT NULL DEFAULT 0,
    state          TEXT NOT NULL, -- 'in_progress' | 'completed' | 'failed' | 'cancelled'
    started_at     INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_downloads_started_at
    ON downloads (started_at DESC);

CREATE TABLE IF NOT EXISTS extensions (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    version       TEXT NOT NULL,
    kind          TEXT NOT NULL, -- 'mv3_unpacked' | 'userscript'
    source_path   TEXT NOT NULL,
    enabled       INTEGER NOT NULL DEFAULT 1,
    manifest_json TEXT NOT NULL,
    installed_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS extension_storage (
    extension_id TEXT NOT NULL,
    key          TEXT NOT NULL,
    value_json   TEXT NOT NULL,
    PRIMARY KEY (extension_id, key),
    FOREIGN KEY (extension_id) REFERENCES extensions(id) ON DELETE CASCADE
);

INSERT OR IGNORE INTO settings (key, value) VALUES ('filters_last_updated', '');
INSERT OR IGNORE INTO settings (key, value) VALUES ('filters_rule_count', '73');
```

### 5.1 New Models (`crates/storage/src/models.rs`)

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadEntry {
    pub id: i64,
    pub url: String,
    pub filename: String,
    pub save_path: String,
    pub total_bytes: i64,
    pub received_bytes: i64,
    pub state: DownloadState,
    pub started_at: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    Mv3Unpacked,
    Userscript,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExtensionRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: ExtensionKind,
    pub source_path: String,
    pub enabled: bool,
    pub manifest_json: String,
    pub installed_at: i64,
}
```

### 5.2 New `Storage` Methods

- **Downloads**: `insert_download`, `update_download_progress`, `update_download_state`, `list_downloads`, `get_download`, `clear_downloads` (deletes non-in-progress rows).
- **Extensions**: `upsert_extension`, `set_extension_enabled`, `remove_extension`, `list_extensions`.
- **Extension Storage**: `get_extension_storage(extension_id, keys: Option<&[String]>) -> HashMap<String, serde_json::Value>`, `set_extension_storage(extension_id, items: &Map<String, Value>)`.
- **Settings**: `get_filter_metadata() -> (Option<i64>, u32)`, `set_filter_metadata(last_updated: i64, rule_count: u32)`.

---

## 6. Crate `crates/extensions` Design (Option E1)

### 6.1 Data Model & Parsers

1. **MV3 `manifest.json` (`src/manifest.rs`)**:
   - Validates `manifest_version == 3`, `name`, `version`.
   - Parses `content_scripts: Vec<ContentScriptRule>`:
     - `matches: Vec<String>`
     - `exclude_matches: Vec<String>`
     - `js: Vec<String>` (relative paths inside extension folder)
     - `css: Vec<String>` (relative paths inside extension folder)
     - `run_at: RunAt` (`DocumentStart` | `DocumentEnd` | `DocumentIdle`, default `DocumentIdle`)
   - Parses optional `action.default_popup: Option<String>`.
   - Deterministic ID generation: SHA-256 or FNV-1a hex hash of canonical `source_path` (prefixed `mv3_`).

2. **`.user.js` Userscript (`src/userscript.rs`)**:
   - Parses `// ==UserScript==` ... `// ==/UserScript==` metadata block:
     - `@name`, `@version`, `@description`
     - `@match` (Chrome match pattern), `@include` (glob pattern with `*`), `@exclude`
     - `@run-at` (`document-start`, `document-end`, `document-idle`)
   - Deterministic ID: FNV-1a hex hash of canonical `source_path` (prefixed `us_`).

### 6.2 URL Pattern Matcher (`src/matcher.rs`)

- Supports:
  - `<all_urls>` (matches `http://` and `https://`)
  - Chrome match patterns: `<scheme>://<host>/<path>` where:
    - `<scheme>`: `*` (matches `http` or `https`), `http`, or `https`
    - `<host>`: `*`, `*.domain.com` (matches `domain.com` and any subdomain `a.b.domain.com`), or exact host
    - `<path>`: wildcard `*` converted to regex/glob matching
  - Userscript `@include` globs (`*` matches any sequence of characters).
- `ExtensionRegistry::scripts_for_url(url: &str, run_at: RunAt) -> Vec<InjectedPayload>` returns ordered `{ extension_id, css_chunks, js_chunks }` for all **enabled** extensions matching `url` and not excluded by `exclude_matches`/`@exclude`.

### 6.3 `browser.storage.local` + `GM_*` JS Polyfill Bridge (`src/bridge.rs`)

Each injected extension JS payload is wrapped in an isolated IIFE with a lightweight shim:

```javascript
(() => {
  const __extId = "<EXTENSION_ID>";
  window.__browserRustExtCallbacks = window.__browserRustExtCallbacks || {};

  function callStorage(type, payload) {
    return new Promise((resolve) => {
      const request_id = __extId + "_" + Math.random().toString(36).slice(2);
      window.__browserRustExtCallbacks[request_id] = resolve;
      window.ipc.postMessage(JSON.stringify({
        type,
        payload: { request_id, extension_id: __extId, ...payload }
      }));
    });
  }

  const storageLocal = {
    get(keys) {
      const keyList = typeof keys === 'string' ? [keys]
        : Array.isArray(keys) ? keys : null;
      return callStorage('ExtensionStorageGet', { keys: keyList });
    },
    set(items) {
      return callStorage('ExtensionStorageSet', { items: items || {} });
    }
  };

  const browser = { storage: { local: storageLocal } };
  const chrome = browser;
  const GM_getValue = async (key, def) => {
    const res = await storageLocal.get([key]);
    return res && key in res ? res[key] : def;
  };
  const GM_setValue = (key, val) => storageLocal.set({ [key]: val });

  // --- User / Extension Script Body ---
  {SCRIPT_BODY}
})();
```

When Rust receives `ContentIpcMessage::ExtensionStorageGet` / `ExtensionStorageSet`, it queries/updates SQLite `extension_storage` and calls `webview.evaluate_script`:
```javascript
window.__browserRustExtCallbacks["<request_id>"]?.(<JSON_RESULT>);
delete window.__browserRustExtCallbacks["<request_id>"];
```

---

## 7. UI & CSS Design System Additions (`ui/chrome`)

### 7.1 Dynamic Chrome Height with Find Bar & Drawers

To preserve v1's zero-clipping Windows child `HWND` guarantee:
- Base Top Chrome: `76px` (`36px` tab bar + `40px` nav toolbar).
- **Find-in-Page Bar (`#find-bar`)**: `40px` row rendered directly below `#nav-toolbar` when `find_bar_open == true`.
  - `TabManager::compute_layout_rects` adds `FIND_BAR_HEIGHT (40.0)` to `chrome_h` when `find_bar_open == true`, shifting `content_rect.y` down cleanly so nothing is clipped!
- **Drawers (`#chrome-drawer`)**: `360px` max height for Bookmarks, History, **Downloads**, **Extensions**, and Settings.

### 7.2 New UI Components

1. **Omnibox Zoom Pill (`#btn-zoom-pill`)**:
   - Placed inside `#omnibox-form` to the left of `#btn-bookmark`.
   - Hidden when `active_zoom_factor === 1.0`; shows `{Math.round(zoom * 100)}%` (e.g. `125%`) when `!== 1.0`. Clicking sends `SetZoom { direction: "reset" }`.
2. **Find-in-Page Bar (`#find-bar`)**:
   - Input `#find-input`, match counter `#find-count` (`0 / 0`), `#btn-find-prev` (`Shift+Enter`), `#btn-find-next` (`Enter`), `#btn-find-close` (`Esc` / `×`).
   - Rust executes a deterministic `TreeWalker` text-node highlighter in the active Content WebView (`<mark data-br-find="1">`), scrolling the active match into view and posting `ContentIpcMessage::FindResult { current, total }`.
3. **Tab Pin & Mute Indicators + Context Menu**:
   - `.tab-item.is-pinned`: `flex: 0 0 38px; min-width: 38px; max-width: 38px; justify-content: center;` — hides `.tab-title` and `.tab-close` so pinned tabs cannot be closed accidentally.
   - `.tab-mute-btn`: compact speaker icon shown on muted tabs (or on hover) to toggle `MuteTab`.
   - Right-click on `.tab-item` opens a compact inline action strip or native Win32 context menu (`Pin / Unpin Tab`, `Mute / Unmute Tab`, `Close Tab`).
4. **Downloads Drawer (`#panel-downloads`, `Ctrl+J`)**:
   - Toolbar button `#btn-panel-downloads` with active count badge.
   - Lists `DownloadEntry` items with filename, progress bar (`received / total`), status pill, **Open File**, **Open Folder**, **Cancel** (when `in_progress`), and **Clear History**.
5. **Extensions Manager Drawer (`#panel-extensions`)**:
   - Toolbar button `#btn-panel-extensions` (puzzle icon).
   - Actions: **Install Unpacked Extension** (folder picker), **Install Userscript (`.user.js`)** (file picker).
   - Lists installed extensions with `name`, `version`, `kind` badge (`MV3` / `Userscript`), Enable/Disable toggle switch, and Remove button.
6. **Settings Filter Updater**:
   - Inside `#panel-settings`: displays current rule count (`filters_rule_count`) and last-updated timestamp, plus **"Update EasyList & EasyPrivacy"** button (`UpdateAdblockFilters`).
7. **Incognito Window Theme (`[data-incognito="true"]`)**:
   - Applied to `document.documentElement` when `state.is_incognito === true`:
     ```css
     [data-incognito="true"] {
       --bg-chrome: #1b1526;
       --bg-toolbar: #251d33;
       --bg-surface: #2e2440;
       --accent-primary: #a855f7;
     }
     ```
   - Displays an `"Incognito"` pill badge (`#incognito-badge`) in the tab bar next to `#btn-new-tab`.
