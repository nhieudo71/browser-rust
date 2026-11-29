# BrowserRust Development Tasks

## Specification Summary
**Project Name**: BrowserRust (Lightweight Ad-Blocking Desktop Browser)
**Original Requirements** (quoted from `project-specs/browser-setup.md`):
- **Target OS & Core Language**: `"Windows (Primary, using WebView2 via wry + tao)"`, `"Rust (rustc 1.99.1, cargo 1.99.1)"`
- **Architecture**: `"Direction A — Rust Core (tao + wry multi-webview) + adblock-rust + rusqlite"`
- **Fast & Lightweight**: `"Small binary footprint, fast startup (< 1s), minimal RAM overhead outside WebView2 content processes."`
- **Built-in Ad-Blocking & Privacy**:
  - `"Network-level request blocking using adblock (adblock-rust) with EasyList / EasyPrivacy rules before resources are fetched."`
  - `"Cosmetic filtering (CSS injection) to hide leftover ad containers."`
  - `"Per-tab and global blocked-ad counter."`
- **Essential Desktop Browser UX**:
  - `"Multi-tab management (create, switch, close tabs, tab title & loading indicator)."`
  - `"Omnibox (URL navigation + search engine fallback, Back/Forward/Reload/Stop)."`
  - `"Persistent Bookmarks & Browsing History (rusqlite)."`
  - `"Settings toggle (Adblock ON/OFF per session or globally, default search engine)."`

**Technical Stack**:
- Windowing & WebView: `tao`, `wry` (Windows WebView2 `WebResourceRequested` / custom interception)
- Ad-Blocking: `adblock` (`adblock-rust`)
- Async Runtime / IPC: `tokio`, `serde`, `serde_json`
- Local Storage: `rusqlite` (bundled SQLite)
- Browser Shell UI: HTML/CSS/JS inside a dedicated top Chrome WebView communicating with Rust core via `wry` IPC

**Scope Boundaries (No Scope Creep)**:
- Strictly MVP features listed in `project-specs/browser-setup.md`.
- Out of scope: browser extensions, user profiles, cloud sync, download manager, password manager, incognito/private windows, custom themes.

---

## Development Tasks

### [x] Task 1: Workspace Initialization & Single-Window WebView2 PoC
- **Assigned Agent**: `agency-rapid-prototyper`
- **Spec Requirements**:
  - `"Target OS: Windows (Primary, using WebView2 via wry + tao)"`
  - `"Core Language: Rust (rustc 1.99.1, cargo 1.99.1)"`
  - `"Architecture: Direction A — Rust Core (tao + wry multi-webview) + adblock-rust + rusqlite"`
  - `"Fast & Lightweight: Small binary footprint, fast startup (< 1s)"`
- **Description**:
  Initialize the Cargo workspace at the repository root with placeholder crates (`crates/adblock-core`, `crates/storage`, `crates/browser-app`) and build a minimal working `tao` + `wry` desktop window that renders a default URL inside Windows WebView2.
- **Concrete Deliverables & Files to Create/Modify**:
  - `Cargo.toml` (workspace root defining members `crates/adblock-core`, `crates/storage`, `crates/browser-app` and shared dependencies)
  - `crates/adblock-core/Cargo.toml` & `crates/adblock-core/src/lib.rs` (minimal stub crate)
  - `crates/storage/Cargo.toml` & `crates/storage/src/lib.rs` (minimal stub crate)
  - `crates/browser-app/Cargo.toml` & `crates/browser-app/src/main.rs` (`tao` event loop, window creation, single `wry` WebView loading a default URL)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` completes with 0 errors.
  - `cargo run -p browser-app` launches a native Windows window displaying the target web page via WebView2 without crashing or panicking.
  - Window closes cleanly on exit; capture screenshot or stdout log as evidence.

---

### [x] Task 2: `adblock-core` Crate — Network & Cosmetic Filtering Engine
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Network-level request blocking using adblock (adblock-rust) with EasyList / EasyPrivacy rules before resources are fetched."`
  - `"Cosmetic filtering (CSS injection) to hide leftover ad containers."`
  - `"Per-tab and global blocked-ad counter."`
- **Description**:
  Implement the `adblock-core` crate wrapping `adblock` (`adblock-rust`). Load EasyList / EasyPrivacy filter rules from bundled/local rule files (with safe fallback/default rules for deterministic offline tests), expose a thread-safe engine API to check network requests (`url`, `source_url`, `request_type`) before fetching, generate cosmetic CSS selectors/stylesheets for a page URL, and track blocked counts.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/adblock-core/Cargo.toml` (`adblock`, `serde`, `thiserror` / standard errors)
  - `crates/adblock-core/src/lib.rs` (`AdblockEngine` struct, `check_network_request`, `cosmetic_css_for_url`, rule loading)
  - `crates/adblock-core/assets/` (bundled EasyList / EasyPrivacy subset or filter rule file(s) used by default)
  - `crates/adblock-core/tests/` or inline `#[cfg(test)]` unit tests
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test -p adblock-core` passes 100% of unit tests.
  - Tests verify: known ad/tracker URLs return `matched = true` (blocked), clean first-party URLs return `matched = false` (allowed), cosmetic CSS is returned for matching ad-container rules, and engine initialization succeeds cleanly.

---

### [x] Task 3: `storage` Crate — SQLite Persistence for Bookmarks, History & Settings
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Persistent Bookmarks & Browsing History (rusqlite)."`
  - `"Settings toggle (Adblock ON/OFF per session or globally, default search engine)."`
  - `"Local Storage: rusqlite (bundled SQLite)"`
- **Description**:
  Implement the `storage` crate using `rusqlite` (with `bundled` feature). Create schema initialization/migrations for `bookmarks`, `history`, and `settings` tables (aligned with `project-docs/browser-architecture.md`) and provide clean CRUD functions for bookmarks (add, remove, list, is_bookmarked), history (record visit, list recent, search/clear), and settings (get/set `adblock_enabled`, get/set `default_search_engine`).
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/storage/Cargo.toml` (`rusqlite` with `bundled`, `serde`, `serde_json`)
  - `crates/storage/src/lib.rs` (database connection/init, schema setup, public `Storage` API)
  - `crates/storage/src/models.rs` (`Bookmark`, `HistoryEntry`, `BrowserSettings` structs)
  - Unit tests using in-memory and temporary-file SQLite databases
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test -p storage` passes 100% of unit tests.
  - Tests verify: schema auto-creation on fresh DB, bookmark add/list/delete, history insert/query/ordering, settings read/write defaults (`adblock_enabled`, `default_search_engine`), and data persistence across DB reopen.

---

### [x] Task 4: Top Chrome Shell UI (`ui/chrome`)
- **Assigned Agent**: `agency-frontend-developer`
- **Spec Requirements**:
  - `"Browser Shell UI: HTML/CSS/JS inside a dedicated top Chrome WebView communicating with Rust core via wry IPC."`
  - `"Multi-tab management (create, switch, close tabs, tab title & loading indicator)."`
  - `"Omnibox (URL navigation + search engine fallback, Back/Forward/Reload/Stop)."`
  - `"Per-tab and global blocked-ad counter."`
  - `"Settings toggle (Adblock ON/OFF per session or globally, default search engine)."`
  - `"Persistent Bookmarks & Browsing History (rusqlite)."`
- **Description**:
  Build the lightweight HTML/CSS/JS Top Chrome UI served in the top Chrome WebView. Include:
  1. Tab bar: tab items with title, loading indicator, close button, and new-tab (`+`) button.
  2. Navigation toolbar: Back, Forward, Reload/Stop buttons, Omnibox input (URL or search query), Bookmark star toggle button, Adblock shield badge showing per-tab & global blocked-ad count + quick ON/OFF toggle, and panel toggle buttons for Bookmarks, History, and Settings.
  3. Lightweight dropdown/drawer UI for Bookmarks list, History list, and Settings (Adblock global/session toggle, default search engine selector).
  4. IPC bridge client (`window.ipc.postMessage(...)` and incoming state update handler) matching the schema in `project-docs/browser-architecture.md`.
- **Concrete Deliverables & Files to Create/Modify**:
  - `ui/chrome/index.html`
  - `ui/chrome/styles.css`
  - `ui/chrome/app.js`
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - UI renders cleanly inside the top Chrome WebView (or standalone browser check) with no console/JS errors.
  - All required controls are visible and interactive: New Tab, Close Tab, Tab Switch, Back, Forward, Reload/Stop, Omnibox, Bookmark toggle, Adblock counter badge & toggle, Bookmarks/History/Settings panels.
  - Layout remains intact without overlapping or clipped controls when window width is resized (e.g., 800px to 1440px).

---

### [x] Task 5: Multi-WebView Tab Manager, Navigation Controls & IPC Bridge
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Architecture: Direction A — Rust Core (tao + wry multi-webview)"`
  - `"Multi-tab management (create, switch, close tabs, tab title & loading indicator)."`
  - `"Omnibox (URL navigation + search engine fallback, Back/Forward/Reload/Stop)."`
  - `"Browser Shell UI: HTML/CSS/JS inside a dedicated top Chrome WebView communicating with Rust core via wry IPC."`
- **Description**:
  Implement the `tao` + `wry` multi-webview architecture in `browser-app`: a fixed-height Top Chrome WebView hosting `ui/chrome` and dynamically managed Content WebViews (one per tab) positioned below the top chrome bar (or sized appropriately when dropdown panels open, per `browser-architecture.md`). Wire `wry` IPC messages between `ui/chrome` and Rust core for tab lifecycle (create, switch, close), title/URL/loading-state sync, window resize synchronization, and navigation commands (URL normalization, search engine fallback URL construction, Back, Forward, Reload, Stop).
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/Cargo.toml` (add `serde`, `serde_json`, `tokio`, `url` if needed)
  - `crates/browser-app/src/ipc.rs` (typed IPC request/event structs matching `project-docs/browser-architecture.md`)
  - `crates/browser-app/src/tab_manager.rs` (tab creation, switching, visibility/bounds management, closing, active tab state)
  - `crates/browser-app/src/main.rs` (wire Top Chrome WebView, IPC handler, resize handling, navigation & search fallback)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test -p browser-app` pass.
  - Launch app and verify: creating 3+ tabs, switching between tabs, closing tabs, navigating via URL (e.g., `https://example.com`) and search query fallback, using Back/Forward/Reload/Stop, and resizing the window without content clipping or crashes.

---

### [x] Task 6: WebView2 Ad-Blocking Interception, Cosmetic CSS Injection & Counters
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Network-level request blocking using adblock (adblock-rust) with EasyList / EasyPrivacy rules before resources are fetched."`
  - `"Cosmetic filtering (CSS injection) to hide leftover ad containers."`
  - `"Per-tab and global blocked-ad counter."`
  - `"Windowing & WebView: tao, wry (with Windows WebView2 WebResourceRequested / custom interception)"`
- **Description**:
  Hook Windows WebView2 `WebResourceRequested` (or `wry` custom/web-resource interception) on every Content WebView to evaluate outgoing resource requests via `adblock-core` before they are fetched, cancelling/blocking matched ad and tracker requests when Adblock is enabled. Inject cosmetic CSS rules via `adblock-core` on page load/document start to hide leftover ad containers. Maintain per-tab and global blocked-ad counters and push real-time updates over IPC to the Top Chrome Adblock badge.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/adblock_interceptor.rs` (WebView2 `WebResourceRequested` hook, request-type mapping, empty/blocked response handling, cosmetic CSS injection script)
  - `crates/browser-app/src/tab_manager.rs` (per-tab blocked-ad counter + global counter tracking)
  - `crates/browser-app/src/main.rs` (wire adblock interceptor & IPC counter updates)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test --workspace` passes.
  - Launch BrowserRust and open an ad-heavy or test ad-blocking page: verify network ad requests are blocked before fetch, leftover ad containers are hidden by cosmetic CSS, and both per-tab and global blocked-ad counters increment on the Top Chrome badge.
  - Verify toggling Adblock OFF allows requests through without incrementing counters.

---

### [x] Task 7: Storage Integration, Settings Persistence & End-to-End Wiring
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Persistent Bookmarks & Browsing History (rusqlite)."`
  - `"Settings toggle (Adblock ON/OFF per session or globally, default search engine)."`
- **Description**:
  Connect `crates/storage` to `crates/browser-app` and `ui/chrome` via IPC so that:
  1. Completed page navigations automatically record entries in SQLite `history` and can be viewed/opened/cleared from the History panel.
  2. Clicking the Bookmark button adds/removes the current tab URL & title in SQLite `bookmarks`, and bookmarks can be viewed/opened/deleted from the Bookmarks panel.
  3. Changing Adblock ON/OFF (global persistent setting or per-session override) and selecting the default search engine in Settings updates runtime behavior immediately and persists across app restarts.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/main.rs` & `crates/browser-app/src/ipc.rs` (handle Bookmark, History, and Settings IPC commands and emit state updates)
  - `ui/chrome/app.js` & `ui/chrome/index.html` (bind Bookmarks, History, and Settings panels to live IPC data)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test --workspace` passes.
  - End-to-end test: add a bookmark, navigate to pages to generate history, change default search engine and Adblock setting, close and relaunch BrowserRust, and verify bookmarks, history, and settings persist accurately.

---

## Quality & Verification Gates
- [ ] Every task passes `cargo check --workspace` and relevant `cargo test` suites.
- [ ] Every task is verified with real execution evidence (logs/screenshots) by `agency-evidence-collector` before moving to the next task.
- [ ] No background daemon processes left running after QA checks.
- [ ] Phase 4 verification (`agency-performance-benchmarker` & `agency-reality-checker`) confirms startup time (< 1s target), memory overhead, and real-world ad-blocking.
