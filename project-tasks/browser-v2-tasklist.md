# BrowserRust v2 Development Tasks (Chrome Parity & Extensions)

## Specification Summary
**Project Name**: BrowserRust v2 (Chrome Parity: Shortcuts, Features & Lightweight Extensions)
**Baseline**: BrowserRust v1 MVP (`tao` + `wry` WebView2 + `adblock-core` + `rusqlite`, binary `5.67 MB`, commit `2c4015c`)
**Approved Extension Strategy**: **Option E1** — Keep `tao` + `wry` WebView2 lightweight core (~6–8 MB binary, low RAM) + Unpacked Manifest V3 (`content_scripts` JS/CSS, `matches`, `storage.local`) & `.user.js` Userscript Engine (`crates/extensions`).

**Original Requirements** (from `project-docs/upgrade-plan-v2.md`):
- **2-Layer Chrome-Standard Shortcuts**: `"Bắt phím tắt đồng bộ ở 2 tầng: 1. ui/chrome/app.js (khi Top Chrome đang focus). 2. Inject initialization_script nhẹ vào mọi Content WebView để bắt tổ hợp phím Chrome (Ctrl+..., Alt+..., F5, F11, F12) và gửi IpcCommand::ShortcutAction về Rust Core."`
- **Core Chrome Parity Features**:
  - `"Reopen Closed Tab (Ctrl+Shift+T): Lưu stack các tab đã đóng (url, title) trong TabManager."`
  - `"Zoom Controls (Ctrl++/- /0): Điều chỉnh ICoreWebView2Controller::SetZoomFactor theo từng tab + hiển thị huy hiệu % trên Omnibox khi khác 100%."`
  - `"Find in Page (Ctrl+F): Thanh tìm kiếm nổi (Next / Prev / Match count / Esc để đóng)."`
  - `"Download Manager (Ctrl+J): Hook sự kiện WebView2 DownloadStarting (ICoreWebView2DownloadOperation), theo dõi tiến độ tải xuống, lưu lịch sử vào SQLite bảng downloads, hiển thị Drawer Downloads (mở file / mở thư mục)."`
  - `"DevTools (F12 / Ctrl+Shift+I): Gọi webview.open_devtools() tích hợp sẵn của WebView2."`
  - `"Mute Tab & Pin Tab: Chuột phải hoặc nút trên tab để tắt tiếng (ICoreWebView2::SetIsMuted) và ghim tab (thu gọn chiều rộng, không đóng nhầm)."`
  - `"Incognito / Private Window (Ctrl+Shift+N): Cửa sổ mới dùng WebView2 InPrivate mode (IsInPrivateModeEnabled(true)), tách biệt cookie/cache và không ghi History vào SQLite."`
  - `"Full EasyList/EasyPrivacy Updater: Tùy chọn tải/cập nhật bộ lọc EasyList đầy đủ trong Settings thay vì chỉ 73 rule mặc định."`
- **Option E1 Lightweight Extensions**:
  - `"Cài được Userscripts (.user.js) và Chrome Extension giải nén (Unpacked Manifest V3) sử dụng content_scripts (JS/CSS), matches, storage.local, popup UI"`

**Technical Stack**:
- Windowing & WebView: `tao` (`0.34`), `wry` (`0.53`, Windows WebView2 COM APIs via `webview2-com` / `windows` crate as needed for `SetZoomFactor`, `SetIsMuted`, `DownloadStarting`, `IsInPrivateModeEnabled`)
- Ad-Blocking: `adblock` (`0.13`) in `crates/adblock-core`
- Local Storage: `rusqlite` (`0.32`, bundled SQLite) in `crates/storage`
- Extension Engine: `crates/extensions` (new workspace member)
- Browser Shell UI: `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js`

**Scope Boundaries (No Scope Creep)**:
- Strictly Option E1: no CEF migration, no `.crx` Chrome Web Store binary installer, no `chrome.webRequest` or full MV3 Service Worker background engine.
- Focus on functional parity, deterministic IPC, and keeping binary footprint and startup fast.

---

## Development Tasks

### [x] Task 8: Chrome-Standard 2-Layer Keyboard Shortcuts, DevTools, Fullscreen & Reopen Closed Tab
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Bắt phím tắt đồng bộ ở 2 tầng: 1. ui/chrome/app.js (khi Top Chrome đang focus). 2. Inject initialization_script nhẹ vào mọi Content WebView để bắt tổ hợp phím Chrome (Ctrl+..., Alt+..., F5, F11, F12) và gửi IpcCommand::ShortcutAction về Rust Core."`
  - `"Tabs: Ctrl+T (Tab mới), Ctrl+W / Ctrl+F4 (Đóng tab), Ctrl+Shift+T (Mở lại tab vừa đóng), Ctrl+Tab / Ctrl+Shift+Tab (Chuyển tab kế/trước), Ctrl+1..8 (Chọn tab 1–8), Ctrl+9 (Tab cuối)."`
  - `"Điều hướng & Trang: Ctrl+L / Alt+D (Focus Omnibox), Alt+Left / Alt+Right (Back/Forward), Ctrl+R / F5 (Reload), Ctrl+Shift+R (Hard Reload bỏ cache), Esc (Dừng tải / đóng popup), F11 (Fullscreen)."`
  - `"Công cụ & Tiện ích: Ctrl+D (Lưu Bookmark), Ctrl+H (Mở History), Ctrl+J (Mở Downloads), Ctrl+F (Tìm trong trang), Ctrl++ / Ctrl+- / Ctrl+0 (Zoom In/Out/Reset), F12 / Ctrl+Shift+I (Mở DevTools), Ctrl+Shift+N (Cửa sổ Ẩn danh)."`
  - `"Reopen Closed Tab (Ctrl+Shift+T): Lưu stack các tab đã đóng (url, title) trong TabManager."`
  - `"DevTools (F12 / Ctrl+Shift+I): Gọi webview.open_devtools() tích hợp sẵn của WebView2."`
- **Description**:
  Implement a unified 2-layer Chrome-standard keyboard shortcut system across Top Chrome and all Content WebViews:
  1. **IPC & Shortcut Enum (`crates/browser-app/src/ipc.rs`)**: Add `IpcCommand::ShortcutAction { action: String }` (or typed enum) covering all Chrome-standard actions (`new_tab`, `close_tab`, `reopen_closed_tab`, `next_tab`, `prev_tab`, `select_tab_index(u8)`, `select_last_tab`, `focus_omnibox`, `back`, `forward`, `reload`, `hard_reload`, `stop_or_close_popup`, `toggle_fullscreen`, `bookmark_page`, `open_history`, `open_downloads`, `open_find`, `zoom_in`, `zoom_out`, `zoom_reset`, `open_devtools`, `new_incognito_window`).
  2. **Content WebView `initialization_script` (`crates/browser-app/src/main.rs` / `tab_manager.rs`)**: Inject a lightweight `keydown` listener into every Content WebView that intercepts Chrome shortcut combinations (preventing default browser handling where needed, e.g., `Ctrl+T`, `Ctrl+W`, `Ctrl+Shift+T`, `Ctrl+L`, `Alt+D`, `Ctrl+R`, `Ctrl+Shift+R`, `F5`, `F11`, `F12`, `Ctrl+Shift+I`, `Ctrl+1..9`, `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Alt+Left/Right`, `Ctrl+F`, `Ctrl+J`, `Ctrl+H`, `Ctrl+D`, `Ctrl++/-/0`, `Ctrl+Shift+N`, `Esc`) and posts `IpcCommand::ShortcutAction` via `window.ipc.postMessage(...)` to Rust Core.
  3. **Top Chrome Listener (`ui/chrome/app.js`)**: Mirror the same keydown interception in `ui/chrome/app.js` when Top Chrome has focus so shortcuts behave identically regardless of which WebView is focused. Focus Omnibox (`Ctrl+L` / `Alt+D`) focuses & selects the Omnibox input in Top Chrome.
  4. **TabManager & Window Actions (`crates/browser-app/src/tab_manager.rs`, `main.rs`)**:
     - Maintain a `closed_tabs` LIFO stack (`url`, `title`) in `TabManager`; `reopen_closed_tab` pops the most recent entry and opens a new tab at that URL.
     - Implement `Ctrl+1..8` (switch to 0-based index `0..7` if present), `Ctrl+9` (switch to last tab), `Ctrl+Tab` / `Ctrl+Shift+Tab` (cycle next/prev tab).
     - Implement `Alt+Left` / `Alt+Right` (Back/Forward), `Ctrl+Shift+R` (Hard Reload bypassing cache via `location.reload(true)` / WebView2 cache-bypass script or reload), `F11` (toggle `tao::window::Fullscreen::Borderless(None)` on the window), and `F12` / `Ctrl+Shift+I` (`webview.open_devtools()`).
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/ipc.rs` (add `ShortcutAction` IPC command & any focus/panel trigger events)
  - `crates/browser-app/src/tab_manager.rs` (`closed_tabs` stack, `reopen_closed_tab`, `select_tab_by_index`, `cycle_tab`)
  - `crates/browser-app/src/main.rs` (content `initialization_script` for shortcuts, `ShortcutAction` dispatcher, `F11` fullscreen toggle, `F12`/`Ctrl+Shift+I` DevTools, `Ctrl+Shift+R` hard reload)
  - `ui/chrome/app.js` (Top Chrome `keydown` handler + Omnibox focus/select handler)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass with 0 errors.
  - Unit tests verify `TabManager` closed-tab stack (`push` on close, LIFO `pop` on reopen, empty stack safety) and `Ctrl+1..9` / `Ctrl+Tab` index math.
  - Live app verification (with both Content WebView focused and Top Chrome focused):
    - `Ctrl+T` opens a new tab; `Ctrl+W` closes active tab; `Ctrl+Shift+T` reopens the just-closed tab at its previous URL.
    - `Ctrl+1..9` and `Ctrl+Tab` / `Ctrl+Shift+Tab` switch tabs accurately.
    - `Ctrl+L` / `Alt+D` focuses and selects Omnibox text.
    - `Alt+Left` / `Alt+Right` navigate Back/Forward; `Ctrl+Shift+R` triggers hard reload.
    - `F11` toggles borderless fullscreen on and off; `F12` / `Ctrl+Shift+I` opens WebView2 DevTools.

---

### [x] Task 9: Zoom Controls, Find in Page, Pin Tab & Mute Tab
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Zoom Controls (Ctrl++/- /0): Điều chỉnh ICoreWebView2Controller::SetZoomFactor theo từng tab + hiển thị huy hiệu % trên Omnibox khi khác 100%."`
  - `"Find in Page (Ctrl+F): Thanh tìm kiếm nổi (Next / Prev / Match count / Esc để đóng)."`
  - `"Mute Tab & Pin Tab: Chuột phải hoặc nút trên tab để tắt tiếng (ICoreWebView2::SetIsMuted) và ghim tab (thu gọn chiều rộng, không đóng nhầm)."`
- **Description**:
  Implement per-tab Zoom, Find in Page, and Tab Pin/Mute capabilities across Rust Core and Top Chrome UI:
  1. **Per-Tab Zoom (`crates/browser-app/src/tab_manager.rs`, `main.rs`, `ui/chrome/`)**:
     - Track `zoom_factor: f64` (default `1.0`) per tab in `TabManager`, stepping along Chrome-standard increments (e.g. `0.25` to `3.0`: `0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0`) on `Ctrl++`, `Ctrl+-`, and resetting to `1.0` on `Ctrl+0`.
     - Apply zoom to the active tab's WebView2 via `ICoreWebView2Controller::SetZoomFactor` (or `wry` `webview.zoom(factor)` if exposed by `wry 0.53`, otherwise via `webview2-com` controller handle).
     - Emit `zoom_factor` in tab state IPC; display a clickable `%` badge inside the Omnibox (e.g., `125%`) whenever `zoom_factor != 1.0` (clicking resets to `100%`).
  2. **Find in Page (`ui/chrome/`, `crates/browser-app/src/main.rs`, `ipc.rs`)**:
     - Pressing `Ctrl+F` opens a floating Find bar in Top Chrome (with search input, match counter `current / total`, Next `Enter`, Prev `Shift+Enter`, and Close `Esc` / `×` button).
     - Rust Core executes a deterministic find/highlight script in the active Content WebView (highlighting matches, scrolling to current match, and returning `{ current, total }` via IPC back to the Find bar; clearing highlights when closed).
  3. **Pin Tab & Mute Tab (`crates/browser-app/src/tab_manager.rs`, `main.rs`, `ui/chrome/`)**:
     - Track `is_pinned: bool` and `is_muted: bool` per tab in `TabManager`.
     - Add a tab context menu (right-click on tab) and/or compact tab action controls for **Pin/Unpin Tab** and **Mute/Unmute Tab**.
     - **Pin Tab**: Moves/keeps pinned tabs on the left of the tab strip, renders them compactly (favicon/initial + compact width), and hides the close (`×`) button so pinned tabs cannot be accidentally closed (and `Ctrl+W` respects/skips or requires unpinning per standard UX—document exact behavior).
     - **Mute Tab**: Calls WebView2 `ICoreWebView2::SetIsMuted(is_muted)` on the tab's WebView and displays a muted speaker indicator on the tab.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/ipc.rs` (Zoom, FindInPage, PinTab, MuteTab commands & state events)
  - `crates/browser-app/src/tab_manager.rs` (`zoom_factor`, `is_pinned`, `is_muted` fields, pinned tab ordering/guard)
  - `crates/browser-app/src/main.rs` (WebView2 `SetZoomFactor` / `zoom()`, `SetIsMuted`, Find-in-Page JS bridge)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Omnibox zoom `%` badge, floating Find bar, pinned tab compact styling, mute indicator, tab context menu)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass.
  - Unit tests verify zoom step clamping/reset and pinned tab state/ordering in `TabManager`.
  - Live app verification:
    - `Ctrl++`, `Ctrl+-`, `Ctrl+0` scale page content and show/hide the Omnibox `%` badge accurately.
    - `Ctrl+F` opens the Find bar, highlights matches on a loaded page, updates `current / total` on Next/Prev, and `Esc` closes and clears highlights.
    - Right-clicking (or clicking control on) a tab toggles Pin (compact width, left-aligned, no accidental close button) and Mute (toggles WebView2 audio mute state & tab icon).

---

### [x] Task 10: Download Manager (`Ctrl+J`, WebView2 `DownloadStarting` & SQLite `downloads`)
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Download Manager (Ctrl+J): Hook sự kiện WebView2 DownloadStarting (ICoreWebView2DownloadOperation), theo dõi tiến độ tải xuống, lưu lịch sử vào SQLite bảng downloads, hiển thị Drawer Downloads (mở file / mở thư mục)."`
- **Description**:
  Implement an end-to-end Download Manager backed by WebView2's native `DownloadStarting` event and SQLite persistence:
  1. **SQLite `downloads` Schema & CRUD (`crates/storage/src/models.rs`, `crates/storage/src/lib.rs`)**:
     - Add `downloads` table (`id`, `url`, `file_name`, `file_path`, `total_bytes`, `received_bytes`, `status` [`in_progress`, `completed`, `failed`, `cancelled`], `created_at`).
     - Add `DownloadEntry` struct and storage methods: `insert_download`, `update_download_progress`, `complete_download`, `list_downloads`, `clear_downloads`.
  2. **WebView2 `DownloadStarting` Hook (`crates/browser-app/src/main.rs` / `download_manager.rs`)**:
     - Hook `ICoreWebView2_4::add_DownloadStarting` on every Content WebView.
     - Capture `ICoreWebView2DownloadOperation` (URI, `ResultFilePath`, `TotalBytesToReceive`), register `BytesReceivedChanged` and `StateChanged` event handlers, and stream progress/completion events to the Rust event loop / IPC.
     - Support IPC commands to open a downloaded file (`ShellExecuteW` / `cmd /C start` or `explorer`), open its containing folder (`explorer /select,<path>`), cancel an active download, or clear completed history.
  3. **Downloads Drawer UI (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add a Downloads toolbar button (with active download badge) and `Ctrl+J` shortcut to toggle the Downloads drawer.
     - Render each download with filename, progress bar / `%` or file size, status, **Open File** button, **Open Folder** button, and **Clear History** button.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/storage/src/models.rs` (`DownloadEntry`, `DownloadStatus`)
  - `crates/storage/src/lib.rs` (`downloads` table migration & CRUD methods + unit tests)
  - `crates/browser-app/src/download_manager.rs` (WebView2 `DownloadStarting` hook, progress/state callbacks, open file/folder helpers)
  - `crates/browser-app/src/ipc.rs` & `crates/browser-app/src/main.rs` (wire download events & IPC commands)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Downloads drawer UI & `Ctrl+J` toggle)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test -p storage` passes all new `downloads` table tests (insert, progress update, completion, list, clear).
  - `cargo test --workspace` passes.
  - Live app verification: trigger a real file download (e.g., downloading a small test file or binary from a test URL), verify `Ctrl+J` opens the Downloads drawer showing live progress and `completed` status, verify **Open Folder** opens Windows Explorer to the downloaded file, and verify the download record persists in SQLite after restarting BrowserRust.

---

### [x] Task 11: Incognito / InPrivate Window (`Ctrl+Shift+N`) & Full EasyList/EasyPrivacy Filter Updater
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Incognito / Private Window (Ctrl+Shift+N): Cửa sổ mới dùng WebView2 InPrivate mode (IsInPrivateModeEnabled(true)), tách biệt cookie/cache và không ghi History vào SQLite."`
  - `"Full EasyList/EasyPrivacy Updater: Tùy chọn tải/cập nhật bộ lọc EasyList đầy đủ trong Settings thay vì chỉ 73 rule mặc định."`
- **Description**:
  Add privacy-isolated InPrivate windows and a full EasyList/EasyPrivacy filter list updater:
  1. **Incognito / InPrivate Window (`crates/browser-app/src/main.rs`, `tab_manager.rs`, `ui/chrome/`)**:
     - Pressing `Ctrl+Shift+N` (or clicking "New Incognito Window" in UI) spawns a new browser window instance configured with WebView2 `IsInPrivateModeEnabled(true)` (isolated cookies/cache/localStorage).
     - Mark the window/session as `is_incognito = true`: suppress all SQLite `history` recording (and avoid persisting incognito downloads if applicable, or mark ephemeral) while keeping Adblock active.
     - Visually distinguish the Incognito Top Chrome bar (dark/purple-tinted header + "Incognito" badge) in `ui/chrome`.
  2. **Full EasyList/EasyPrivacy Filter Updater (`crates/adblock-core/src/lib.rs`, `crates/storage`, `crates/browser-app`, `ui/chrome/`)**:
     - Extend `adblock-core` to support loading external filter list files from the app's local data directory (e.g., `%LOCALAPPDATA%\BrowserRust\filters\easylist.txt` & `easyprivacy.txt`), falling back to bundled `default_filters.txt` if not downloaded yet.
     - Add an async/non-blocking filter updater (using `reqwest` or `ureq` / Windows HTTP) that downloads EasyList and EasyPrivacy from their official URLs, validates/parses them into `AdblockEngine`, atomically swaps the active engine (`Arc<RwLock<AdblockEngine>>` or similar), and records last-updated timestamp + rule count in `storage` settings.
     - Add an **"Update Adblock Filters (EasyList + EasyPrivacy)"** button, rule count display, and last-updated status in the Settings panel (`ui/chrome/index.html`, `app.js`).
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/adblock-core/Cargo.toml` & `crates/adblock-core/src/lib.rs` (load from external filter dir + reload/hot-swap engine + rule count reporting)
  - `crates/storage/src/lib.rs` & `models.rs` (persist `filters_last_updated` and `filters_rule_count` in settings)
  - `crates/browser-app/Cargo.toml` (HTTP client for filter download if needed, e.g. `ureq` or `reqwest`)
  - `crates/browser-app/src/main.rs` & `ipc.rs` (`IsInPrivateModeEnabled(true)` multi-window support, suppress history in incognito, filter update IPC handler)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Incognito theme/badge, Settings "Update Filters" button & status)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test --workspace` passes (including unit tests for `adblock-core` external filter loading & rule count).
  - Live app verification:
    - `Ctrl+Shift+N` opens a visibly distinct Incognito window; navigating to a URL in Incognito does **not** add an entry to SQLite `history` (verified via History panel / DB check), and cookies/sessions are isolated from the normal window.
    - Clicking "Update Filters" in Settings downloads EasyList/EasyPrivacy, updates the active `adblock-core` rule count (from 73 to >50,000 rules), and persists across app restart.

---

### [x] Task 12: Lightweight Extension Engine (`crates/extensions` — Unpacked MV3 & `.user.js`) + Extensions Manager UI
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Option E1: Giữ wry nhẹ + Unpacked MV3 Subset & Userscript Engine"`
  - `"Cài được Userscripts (.user.js) và Chrome Extension giải nén (Unpacked Manifest V3) sử dụng content_scripts (JS/CSS), matches, storage.local, popup UI"`
  - `"Extension Engine (crates/extensions): Parse manifest.json (MV3 content scripts) & .user.js, lưu danh sách extension vào SQLite, inject script/CSS theo URL pattern, cấp browser.storage.local IPC."`
  - `"Extensions drawer (cài từ thư mục / file .user.js, bật/tắt, gỡ bỏ)"`
- **Description**:
  Build the Option E1 lightweight extension engine as a dedicated workspace crate (`crates/extensions`) and integrate it with `storage`, `browser-app`, and `ui/chrome`:
  1. **New Crate `crates/extensions` (`Cargo.toml`, `src/lib.rs`, `src/manifest.rs`, `src/userscript.rs`, `src/matcher.rs`)**:
     - **MV3 `manifest.json` Parser**: Parse `manifest_version: 3`, `name`, `version`, `description`, `content_scripts` (`matches`, `exclude_matches`, `js`, `css`, `run_at`), and optional `action.default_popup`.
     - **`.user.js` Userscript Parser**: Parse `==UserScript==` metadata block (`@name`, `@version`, `@description`, `@match`, `@include`, `@exclude`, `@run-at`).
     - **URL Pattern Matcher**: Match Chrome match patterns (`<all_urls>`, `*://*.example.com/*`, scheme/host/path wildcards) against tab URLs to return ordered JS/CSS payloads for injection.
  2. **SQLite Persistence (`crates/storage/src/lib.rs`, `models.rs`)**:
     - Add `extensions` table (`id`, `name`, `version`, `kind` [`mv3_unpacked` | `userscript`], `source_path`, `enabled`, `installed_at`) and `extension_storage` table (`extension_id`, `key`, `value_json`) to back `browser.storage.local`.
  3. **Injection & `browser.storage.local` IPC (`crates/browser-app/src/main.rs`, `ipc.rs`)**:
     - On Content WebView navigation/document load, inject matching enabled extension CSS (via `<style>` injection) and JS (wrapped with a lightweight `browser.storage.local` / `chrome.storage.local` shim backed by `wry` IPC -> SQLite `extension_storage`).
     - Support opening an extension's `default_popup` HTML (if present) in a small popup/drawer or panel.
  4. **Extensions Manager Drawer (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add an Extensions toolbar button (puzzle icon) opening the Extensions Manager drawer.
     - Provide buttons to **Install Unpacked Extension (folder)** and **Install Userscript (`.user.js` file)** (using native Windows file/folder picker or path input), list installed extensions with name/version/kind, toggle **Enable/Disable**, and **Remove**.
- **Concrete Deliverables & Files to Create/Modify**:
  - `Cargo.toml` (add `"crates/extensions"` to workspace members)
  - `crates/extensions/Cargo.toml`, `crates/extensions/src/lib.rs`, `manifest.rs`, `userscript.rs`, `matcher.rs` (plus unit tests)
  - `crates/storage/src/lib.rs` & `crates/storage/src/models.rs` (`extensions` & `extension_storage` tables + CRUD)
  - `crates/browser-app/Cargo.toml`, `src/main.rs`, `src/ipc.rs` (extension loading, URL-matched JS/CSS injection, `storage.local` IPC bridge, install/toggle/remove handlers)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Extensions Manager drawer UI)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test -p extensions` passes 100% of unit tests (MV3 `manifest.json` parsing, `.user.js` header parsing, URL match patterns).
  - `cargo test --workspace` passes.
  - Live app verification:
    - Install a sample Unpacked MV3 extension (with `content_scripts` JS/CSS) and a sample `.user.js` script via the Extensions Manager drawer.
    - Open a matching URL and verify the extension's CSS and JS execute on the page and `browser.storage.local.set/get` persists across page reloads.
    - Disable and remove an extension in the Extensions drawer and verify it no longer injects on reload.

---

## Quality & Verification Gates
- [ ] Every task passes `cargo check --workspace` and relevant `cargo test` suites.
- [ ] Every task is verified with real execution evidence (logs/screenshots) by `agency-evidence-collector` before moving to the next task.
- [ ] No background daemon processes left running after QA checks.
- [ ] Phase 4 verification (`agency-performance-benchmarker` & `agency-reality-checker`) confirms lightweight binary size (~6–8 MB target), fast cold start, low RAM overhead, and full Chrome parity end-to-end.
