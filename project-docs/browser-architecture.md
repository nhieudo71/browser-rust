# BrowserRust — Technical Architecture & UX Foundation

**Status**: Authoritative Specification (Tasks 1–7)  
**Target Platform**: Windows 10/11 (x86_64) via WebView2 (`tao` + `wry`)  
**Toolchain**: `rustc 1.99.1` / `cargo 1.99.1`  
**Scope**: Strictly MVP features defined in `project-specs/browser-setup.md` and `project-tasks/browser-tasklist.md`.

---

## 1. Cargo Workspace & Crate Structure

### 1.1 Repository Layout

```text
BrowserRust/
├── Cargo.toml                        # Workspace root
├── crates/
│   ├── adblock-core/
│   │   ├── Cargo.toml
│   │   ├── assets/
│   │   │   └── default_filters.txt   # Bundled EasyList + EasyPrivacy rules
│   │   └── src/
│   │       └── lib.rs                # AdblockEngine, RequestResult, cosmetic CSS
│   ├── storage/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                # SQLite Storage API & schema init
│   │       └── models.rs             # Bookmark, HistoryEntry, BrowserSettings
│   └── browser-app/
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs               # tao EventLoop, window, IPC dispatch
│           ├── ipc.rs                # Typed JSON IPC commands & state events
│           ├── tab_manager.rs        # Multi-WebView tab lifecycle & bounds
│           └── adblock_interceptor.rs# WebView2 WebResourceRequested + CSS inject
└── ui/
    └── chrome/
        ├── index.html                # Top Chrome Shell markup + drawer containers
        ├── styles.css                # Design tokens, dark/light/system themes, layout
        └── app.js                    # State store, DOM rendering, window.ipc bridge
```

### 1.2 Root `Cargo.toml` & Shared Dependencies

All dependencies below are compatible with `rustc 1.99.1` on Windows (`x86_64-pc-windows-msvc`).

```toml
[workspace]
resolver = "2"
members = [
    "crates/adblock-core",
    "crates/storage",
    "crates/browser-app",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.85"

[workspace.dependencies]
tao = "0.34"
wry = "0.53"
adblock = "0.10"
rusqlite = { version = "0.32", features = ["bundled"] }
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
thiserror = "2.0"
url = "2.5"
```

> **Windows WebView2 COM Alignment Rule**:
> `browser-app` uses `wry::WebViewExtWindows` to access `ICoreWebView2` and `ICoreWebView2Environment`. When adding `webview2-com` and `windows-core` to `crates/browser-app/Cargo.toml`, **match the exact minor versions used by `wry` in `Cargo.lock`** (e.g., `webview2-com = "0.38"`, `windows-core = "0.61"` or whichever version `wry` resolves to) so COM trait types (`ICoreWebView2`, `EventRegistrationToken`) are identical and do not cause `E0308` type-mismatch errors.
>
> **Startup & Footprint Rule**:
> Keep `tokio` out of the critical startup path unless needed for background tasks. `tao`'s event loop and WebView2 COM callbacks run on the main Windows STA thread; `adblock-core` (`Send + Sync`) and `storage` (`Mutex<Connection>`) execute synchronously in sub-millisecond time, keeping cold startup `< 1s` and memory overhead minimal.

### 1.3 Crate Boundaries

| Crate | Responsibility | Public Exports |
| :--- | :--- | :--- |
| `adblock-core` | Compiles EasyList/EasyPrivacy rules; evaluates network requests; generates cosmetic CSS selectors. | `AdblockEngine`, `NetworkCheckResult`, `AdblockError` |
| `storage` | Manages SQLite DB connection, schema creation, and CRUD for bookmarks, history, and settings. | `Storage`, `Bookmark`, `HistoryEntry`, `BrowserSettings`, `SearchEngineId`, `StorageError` |
| `browser-app` | Owns `tao` window, Top Chrome WebView, Content WebView tab pool, IPC bridge, and WebView2 interception. | Binary entry point (`main.rs`) |

---

## 2. 2-Layer Multi-WebView Layout & Windowing Architecture

### 2.1 Window Configuration

- **Window**: Single `tao::window::Window`
- **Title**: `"BrowserRust"`
- **Initial Inner Size**: `1280 x 800` logical pixels
- **Minimum Inner Size**: `800 x 600` logical pixels (`window.set_min_inner_size(Some(LogicalSize::new(800.0, 600.0)))`)

### 2.2 Solving the Windows Child `HWND` Clipping Problem

On Windows, `wry::WebViewBuilder::build_as_child(&window)` creates a native Win32 child `HWND` for each WebView. Sibling child `HWND`s **cannot** composite CSS `overflow: visible` or `z-index` over one another: if the Top Chrome WebView is fixed at `76px` height and a Content WebView sits at `y = 76`, any dropdown/drawer rendered inside the Top Chrome WebView will be **clipped at `y = 76`** by the Content WebView's `HWND`.

**Mandatory Architecture — Dynamic Top Bounds + Content Offset**:
1. **Collapsed State (`drawer_open == false`)**:
   - `chrome_webview` bounds: `x = 0, y = 0, width = W, height = 76`
   - Active `content_webview` bounds: `x = 0, y = 76, width = W, height = H - 76`
2. **Expanded State (`drawer_open == true`, `panel_height = P`)**:
   - `ui/chrome` sends `SetDrawerOpen { open: true, panel_height: P }` (where `P` is clamped to `min(P, H - 76)`, typically `360`–`400` logical px).
   - `browser-app` immediately resizes:
     - `chrome_webview` bounds: `x = 0, y = 0, width = W, height = 76 + P`
     - Active `content_webview` bounds: `x = 0, y = 76 + P, width = W, height = (H - 76 - P).max(0)`
3. **Why this approach**:
   - Zero reliance on `WS_EX_TRANSPARENT` or GPU alpha-compositing quirks across Windows drivers.
   - Zero click-through bugs; `chrome_webview` receives 100% of pointer/keyboard input inside the drawer.
   - Instant, deterministic layout restoration when `Escape` or a toggle button closes the drawer (`SetDrawerOpen { open: false, panel_height: 0 }`).

### 2.3 Multi-Tab Content WebView Management (`TabManager`)

- **Top Chrome WebView (`chrome_webview`)**:
  - Loaded once at startup via `with_custom_protocol("chrome", ...)` serving `ui/chrome/{index.html, styles.css, app.js}` embedded at compile time with `include_str!`.
  - URL: `"chrome://localhost/index.html"` (on Windows `wry`, custom protocol `"chrome"` maps to `http://chrome.localhost/index.html` or `chrome://localhost/index.html` — normalize consistently in the protocol handler).
- **Content WebViews (`tabs: HashMap<u64, TabState>`)**:
  - Each tab creates a `wry::WebView` via `WebViewBuilder::new().with_url(...).with_bounds(...).with_document_title_changed_handler(...).with_on_page_load_handler(...).build_as_child(&window)`.
  - **Visibility**: Only `active_tab_id` has `webview.set_visible(true)`. All background tabs have `webview.set_visible(false)`.
  - **Switching Tabs**:
    1. Set previous active tab's `webview.set_visible(false)`.
    2. Set new active tab's `webview.set_bounds(content_rect)` (in case the window was resized while it was hidden) and `webview.set_visible(true)`.
    3. Emit `StateUpdate` to `chrome_webview`.
  - **Closing Tabs**:
    - Removing `TabState` from the `HashMap` drops the `wry::WebView` and destroys its child `HWND`.
    - If the last tab is closed, automatically create a fresh default tab (`about:blank` or `https://duckduckgo.com` / configured new-tab page) so the window always has ≥ 1 tab.
- **Window Resize (`WindowEvent::Resized(physical_size)`)**:
  - Convert `physical_size` to `LogicalSize<f64>` using `window.scale_factor()`.
  - Recompute `chrome_rect` and `content_rect` using current `drawer_height`.
  - Call `chrome_webview.set_bounds(chrome_rect)` and `active_webview.set_bounds(content_rect)`.

---

## 3. IPC Protocol Schema (`ui/chrome` ↔ `browser-app`)

### 3.1 Transport

- **UI → Rust**: `window.ipc.postMessage(JSON.stringify(message))` received by `chrome_webview`'s `with_ipc_handler`.
- **Rust → UI**: `tao::event_loop::EventLoopProxy<AppEvent>` wakes the main thread, which executes:
  ```rust
  let json = serde_json::to_string(&event)?;
  chrome_webview.evaluate_script(&format!("window.__browserRust.onMessage({json});"))?;
  ```

### 3.2 UI → Rust Commands (`IpcCommand`)

Serialized with `#[serde(tag = "type", content = "payload")]`:

```rust
#[derive(Debug, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum IpcCommand {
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
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdblockToggleScope {
    Global,
    Session,
}
```

#### Omnibox URL Normalization & Search Fallback Rules (Rust Core)
When `Navigate { input }` arrives:
1. Trim whitespace. If empty, ignore.
2. If `input` starts with `http://`, `https://`, or `about:`, parse directly with `url::Url::parse`.
3. Else if `input` contains no spaces and either contains `.` (e.g., `example.com`) or starts with `localhost`, prepend `https://` (or `http://` for `localhost`) and validate with `url::Url::parse`.
4. Otherwise, treat as a search query and format using `default_search_engine` (`percent-encoding` query):
   - `duckduckgo` (default): `https://duckduckgo.com/?q={query}`
   - `google`: `https://www.google.com/search?q={query}`
   - `bing`: `https://www.bing.com/search?q={query}`
   - `brave`: `https://search.brave.com/search?q={query}`

### 3.3 Rust → UI Events (`IpcEvent`)

Serialized with `#[serde(tag = "type", content = "payload")]`:

```rust
#[derive(Debug, Serialize)]
#[serde(tag = "type", content = "payload")]
pub enum IpcEvent {
    StateUpdate(BrowserStatePayload),
    BookmarksData { bookmarks: Vec<Bookmark> },
    HistoryData { entries: Vec<HistoryEntry> },
    ErrorToast { message: String },
}

#[derive(Debug, Serialize)]
pub struct TabSummary {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub blocked_count: u64,
}

#[derive(Debug, Serialize)]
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
}
```

---

## 4. WebView2 Ad-Blocking Pipeline

### 4.1 `adblock-core` Engine Design

```rust
pub struct AdblockEngine {
    engine: adblock::Engine,
}

pub struct NetworkCheckResult {
    pub matched: bool,
    pub exception: bool,
    pub rule: Option<String>,
}
```

- **Rule Loading**:
  - `AdblockEngine::new_default()` loads bundled EasyList + EasyPrivacy rules from `crates/adblock-core/assets/default_filters.txt` via `include_str!("../assets/default_filters.txt")`, parsing with `FilterSet::new(true)` + `add_filters(..., FilterFormat::Standard)`, then `Engine::from_filter_set(filter_set, true)`.
  - `AdblockEngine::from_rules(rules: &[&str])` allows deterministic unit testing with custom rule sets.
- **Network Request Evaluation**:
  - `check_network_request(&self, url: &str, source_url: &str, request_type: &str) -> NetworkCheckResult`
  - Constructs `adblock::request::Request::new(url, source_url, request_type)`. If `Request::new` returns `Err` (malformed URL), return `NetworkCheckResult { matched: false, exception: false, rule: None }`.
- **Cosmetic Filtering**:
  - `cosmetic_css_for_url(&self, url: &str) -> Option<String>`
  - Calls `self.engine.url_cosmetic_resources(url)`.
  - Combines `hide_selectors` into `{selectors} { display: none !important; }` (chunked if needed) and appends `style_injects`. Returns `None` if both are empty.

### 4.2 WebView2 `WebResourceRequested` Interception (`browser-app`)

Every Content WebView attaches the interceptor immediately after `build_as_child(&window)`:

1. Obtain `ICoreWebView2` via `webview.webview()` (`wry::WebViewExtWindows`) and `ICoreWebView2Environment` via `webview.environment()`.
2. Register filter:
   ```rust
   core_webview.AddWebResourceRequestedFilter(
       w!("*"),
       COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
   )?;
   ```
3. Attach `WebResourceRequestedEventHandler`:
   - If `!adblock_enabled.load(Ordering::Relaxed)`, return `Ok(())` immediately (pass-through).
   - Extract target `uri` from `args.Request()?.Uri()`.
   - Map `args.ResourceContext()?` to `adblock` request types:
     - `DOCUMENT` → `"document"`
     - `STYLESHEET` → `"stylesheet"`
     - `IMAGE` → `"image"`
     - `SCRIPT` → `"script"`
     - `FONT` → `"font"`
     - `XML_HTTP_REQUEST` → `"xmlhttprequest"`
     - `MEDIA` → `"media"`
     - `WEBSOCKET` → `"websocket"`
     - `_` → `"other"`
   - Determine `source_url` from `Referer` request header (fallback to the tab's current URL).
   - **Important**: Never block top-level `about:blank` or `chrome://` URLs.
   - Call `adblock_engine.check_network_request(&uri, &source_url, req_type)`.
   - If `result.matched`:
     - Build empty `ICoreWebView2WebResourceResponse`:
       `environment.CreateWebResourceResponse(None, 204, w!("No Content"), w!("Content-Type: text/plain"))`
     - Call `args.SetResponse(Some(&response))`.
     - Increment `per_tab_blocked_count` and `global_blocked_count`, then send `AppEvent::AdBlocked { tab_id }` via `EventLoopProxy` to update the Top Chrome badge.

### 4.3 Cosmetic CSS Injection

Inside `WebViewBuilder::with_on_page_load_handler`:
- On `PageLoadEvent::Finished(url)`:
  - If `adblock_enabled` is `true`, call `adblock_engine.cosmetic_css_for_url(&url)`.
  - If `Some(css)` is returned, inject into the page via `webview.evaluate_script`:
    ```js
    (() => {
      const id = 'browserrust-cosmetic-css';
      let el = document.getElementById(id);
      if (!el) {
        el = document.createElement('style');
        el.id = id;
        (document.head || document.documentElement).appendChild(el);
      }
      el.textContent = <JSON_ESCAPED_CSS>;
    })();
    ```

---

## 5. SQLite Schema (`crates/storage`)

### 5.1 Database Location & Pragmas

- **Default Path**: `%LOCALAPPDATA%\BrowserRust\browser.db` (fallback: `./browser.db` if `LOCALAPPDATA` is unset). Parent directory is created automatically via `std::fs::create_dir_all`.
- **Initialization Pragmas**:
  ```sql
  PRAGMA journal_mode = WAL;
  PRAGMA foreign_keys = ON;
  ```

### 5.2 Tables & Default Values

```sql
CREATE TABLE IF NOT EXISTS bookmarks (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    url        TEXT NOT NULL UNIQUE,
    title      TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS history (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    url        TEXT NOT NULL,
    title      TEXT NOT NULL,
    visited_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_visited_at
    ON history (visited_at DESC);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT OR IGNORE INTO settings (key, value) VALUES ('adblock_enabled', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('default_search_engine', 'duckduckgo');
```

### 5.3 Models & Public `Storage` API

- `Bookmark { pub id: i64, pub url: String, pub title: String, pub created_at: i64 }`
- `HistoryEntry { pub id: i64, pub url: String, pub title: String, pub visited_at: i64 }`
- `SearchEngineId` enum: `DuckDuckGo`, `Google`, `Bing`, `Brave` (serialized lowercase: `"duckduckgo"`, `"google"`, `"bing"`, `"brave"`).
- `BrowserSettings { pub adblock_enabled: bool, pub default_search_engine: SearchEngineId }`
- `Storage` methods:
  - `open(path: impl AsRef<Path>) -> Result<Self, StorageError>`
  - `open_in_memory() -> Result<Self, StorageError>`
  - `add_bookmark(&self, url: &str, title: &str) -> Result<Bookmark, StorageError>`
  - `remove_bookmark_by_url(&self, url: &str) -> Result<bool, StorageError>`
  - `remove_bookmark_by_id(&self, id: i64) -> Result<bool, StorageError>`
  - `list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError>`
  - `is_bookmarked(&self, url: &str) -> Result<bool, StorageError>`
  - `record_history(&self, url: &str, title: &str) -> Result<(), StorageError>`
  - `list_history(&self, query: Option<&str>, limit: usize) -> Result<Vec<HistoryEntry>, StorageError>`
  - `clear_history(&self) -> Result<(), StorageError>`
  - `get_settings(&self) -> Result<BrowserSettings, StorageError>`
  - `set_adblock_enabled(&self, enabled: bool) -> Result<(), StorageError>`
  - `set_default_search_engine(&self, engine: SearchEngineId) -> Result<(), StorageError>`

---

## 6. UX & CSS Design System (`ui/chrome`)

### 6.1 Chrome Geometry & Layout Hierarchy

```text
+------------------------------------------------------------------------+
| [Tab 1 (x)] [Tab 2 (x)] [+]                                   (36px)   |  <- #tab-bar
+------------------------------------------------------------------------+
| [<] [>] [R] | [ https://example.com                 (*) ] | [Shield 4] |  <- #nav-toolbar (40px)
|             |                                             | [BM][H][S] |
+------------------------------------------------------------------------+
| (Optional Drawer: Bookmarks / History / Settings, max 380px)           |  <- #chrome-drawer
+------------------------------------------------------------------------+
```

- **Total Collapsed Height**: `76px` (`--tab-bar-height: 36px` + `--toolbar-height: 40px`).
- **Minimum Width**: `800px` (tested `800px`–`1440px` with zero wrapping or clipping).
  - Tab items: `flex: 1 1 160px; min-width: 80px; max-width: 220px;` with `text-overflow: ellipsis`.
  - Omnibox: `flex: 1 1 200px; min-width: 160px;`.
  - Icon buttons: fixed `28px x 28px`, `flex-shrink: 0`.

### 6.2 CSS Design Tokens (`ui/chrome/styles.css`)

Dark-first default with Light and System theme support (`[data-theme="light"]`, `[data-theme="dark"]`, and `@media (prefers-color-scheme: light)`):

```css
:root {
  /* Dark Theme (Default) */
  --bg-chrome: #181a1f;
  --bg-toolbar: #21242b;
  --bg-surface: #282c34;
  --bg-surface-hover: #323742;
  --bg-input: #121418;
  --text-primary: #eceef2;
  --text-secondary: #9aa1b0;
  --border-subtle: #2f343e;
  --accent-primary: #4f8cff;
  --accent-shield-on: #22c55e;
  --accent-shield-off: #6b7280;
  --accent-bookmark: #f59e0b;
  --danger: #ef4444;

  /* Geometry & Spacing (4px grid) */
  --tab-bar-height: 36px;
  --toolbar-height: 40px;
  --chrome-height: 76px;
  --space-1: 4px;
  --space-2: 8px;
  --space-3: 12px;
  --space-4: 16px;
  --radius-sm: 6px;
  --radius-md: 8px;
  --radius-pill: 9999px;

  /* Typography */
  --font-ui: "Segoe UI", system-ui, -apple-system, sans-serif;
  --font-mono: "Cascadia Code", Consolas, monospace;
  --text-xs: 11px;
  --text-sm: 12px;
  --text-base: 13px;
}

[data-theme="light"] {
  --bg-chrome: #e7eaef;
  --bg-toolbar: #f5f7fa;
  --bg-surface: #ffffff;
  --bg-surface-hover: #e5e9f0;
  --bg-input: #ffffff;
  --text-primary: #181a1f;
  --text-secondary: #5c6370;
  --border-subtle: #d0d7de;
}
```

### 6.3 Required Interactive Controls & Shortcuts

| Control | Selector / ID | Behavior |
| :--- | :--- | :--- |
| Tab Strip | `#tab-list`, `#btn-new-tab` | Render tabs with loading spinner/dot, title, close button (`x`), and `+` new tab button. |
| Navigation | `#btn-back`, `#btn-forward`, `#btn-reload` | Disabled states synced to `can_go_back` / `can_go_forward`; `#btn-reload` toggles Reload / Stop icon based on `is_loading`. |
| Omnibox | `#omnibox-form`, `#omnibox-input` | `Enter` sends `Navigate { input }`. `Ctrl+L` focuses and selects text. |
| Bookmark Star | `#btn-bookmark` | Toggles active amber state (`is_bookmarked`), sends `ToggleBookmark`. |
| Adblock Badge | `#btn-adblock` | Displays shield icon + `per_tab_blocked_count` (tooltip/popover shows `global_blocked_count`). Click toggles session or opens quick popover. |
| Panel Toggles | `#btn-panel-bookmarks`, `#btn-panel-history`, `#btn-panel-settings` | Opens/closes `#chrome-drawer` and emits `SetDrawerOpen { open, panel_height }`. `Escape` closes drawer. |
| Theme Toggle | `#theme-toggle` (inside Settings drawer) | Switches `dark` / `light` / `system` via `localStorage`. |
