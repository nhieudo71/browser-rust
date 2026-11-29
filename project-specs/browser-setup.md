# Project Specification: BrowserRust (Lightweight Ad-Blocking Desktop Browser)

## 1. Overview
- **Project Name**: BrowserRust
- **Target OS**: Windows (Primary, using WebView2 via `wry` + `tao`)
- **Core Language**: Rust (`rustc 1.99.1`, `cargo 1.99.1`)
- **Architecture**: Direction A — Rust Core (`tao` + `wry` multi-webview) + `adblock-rust` + `rusqlite`

## 2. Core Objectives
1. **Fast & Lightweight**: Small binary footprint, fast startup (< 1s), minimal RAM overhead outside WebView2 content processes.
2. **Built-in Ad-Blocking & Privacy**:
   - Network-level request blocking using `adblock` (`adblock-rust`) with EasyList / EasyPrivacy rules before resources are fetched.
   - Cosmetic filtering (CSS injection) to hide leftover ad containers.
   - Per-tab and global blocked-ad counter.
3. **Essential Desktop Browser UX**:
   - Multi-tab management (create, switch, close tabs, tab title & loading indicator).
   - Omnibox (URL navigation + search engine fallback, Back/Forward/Reload/Stop).
   - Persistent Bookmarks & Browsing History (`rusqlite`).
   - Settings toggle (Adblock ON/OFF per session or globally, default search engine).

## 3. Technical Stack
- **Windowing & WebView**: `tao`, `wry` (with Windows WebView2 `WebResourceRequested` / custom interception)
- **Ad-Blocking**: `adblock` (`adblock-rust`)
- **Async Runtime / IPC**: `tokio`, `serde`, `serde_json`
- **Local Storage**: `rusqlite` (bundled SQLite)
- **Browser Shell UI**: HTML/CSS/JS inside a dedicated top Chrome WebView communicating with Rust core via `wry` IPC.

## 4. Quality & Verification Gates
- Every task must pass `cargo check` / `cargo test` and visual/functional QA with evidence (`agency-evidence-collector`).
- Final integration and performance benchmarks (`agency-performance-benchmarker` & `agency-reality-checker`) must verify startup time, memory usage, and real-world ad-blocking on test pages.
