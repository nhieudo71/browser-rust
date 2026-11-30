# BrowserRust

A fast, lightweight desktop web browser with built-in ad-blocking, powered by a **Rust** core (`tao` + `wry` multi-WebView), **`adblock-rust`** (`adblock`), and **SQLite** (`rusqlite`).

---

## Features

- **Lightweight Rust Core & Native Shell**:
  - Uses Windows WebView2 (`wry` + `tao`) with a 2-layer multi-WebView architecture (a `76px` Top Chrome WebView + per-tab Content WebViews).
  - Compact release binary (`~5.67 MB` for `browser-app.exe` + `0.15 MB` `WebView2Loader.dll`) and low Rust-process idle memory (`~6.5 MB` private memory).
- **Built-in Ad-Blocking & Privacy (`adblock-core`)**:
  - Network-level request interception via WebView2 `WebResourceRequested` before ad/tracker resources are fetched (returning `204 No Content`).
  - Cosmetic CSS filtering (`<style id="browserrust-cosmetic-filter">`) injected on page load to hide leftover ad containers.
  - Real-time per-tab and global blocked-ad counters with session and global ON/OFF toggles.
- **Essential Desktop Browser UX (`ui/chrome`)**:
  - Multi-tab management (create, switch, close tabs, loading indicator, title sync).
  - Omnibox with URL normalization and search engine fallback (`DuckDuckGo`, `Google`, `Bing`, `Brave`).
  - Back, Forward, Reload/Stop navigation controls.
  - Persistent **Bookmarks**, **Browsing History** (with search & clear), and **Settings** stored locally in SQLite (`WAL` mode).
  - Dark, Light, and System theme support.

---

## Architecture

```text
BrowserRust/
├── Cargo.toml                  # Cargo workspace root
├── rust-toolchain.toml         # Pinned MSVC toolchain (1.99.1-x86_64-pc-windows-msvc)
├── crates/
│   ├── adblock-core/           # Thread-safe adblock-rust wrapper & bundled filter rules
│   ├── storage/                # SQLite persistence (bookmarks, history, settings)
│   └── browser-app/            # Main app (tao + wry multi-WebView, IPC, WebView2 adblock hook)
├── ui/
│   └── chrome/                 # Top Chrome Shell UI (HTML/CSS/JS)
├── project-specs/              # Project specification
├── project-docs/               # Architecture & implementation plan
└── project-tasks/              # Development tasklist & QA gates
```

---

## Prerequisites (Windows)

- **Windows 10 / 11** with **Microsoft Edge WebView2 Runtime** (pre-installed on modern Windows).
- **Rust MSVC toolchain** (automatically selected via `rust-toolchain.toml`: `1.99.1-x86_64-pc-windows-msvc`).
- Visual Studio Build Tools (C++ MSVC linker).

---

## Build & Run

```powershell
# Run in debug mode
cargo run -p browser-app

# Build optimized release binary (outputs to target\release\browser-app.exe)
cargo build --release -p browser-app

# Run all workspace unit & integration tests
cargo test --workspace
```

> **Note:** `crates/browser-app/build.rs` automatically copies `WebView2Loader.dll` into `target\<profile>\` so `browser-app.exe` can be launched directly.

## Preview a CocCoc Profile Import

The read-only preview lists Chromium profiles and counts eligible HTTP(S)
bookmarks/history. It does not write to CocCoc or BrowserRust storage.

```powershell
cargo run -p coccoc-import --example preview --offline -- "$env:LOCALAPPDATA\CocCoc\Browser\User Data"
```

Import confirmation and writing to BrowserRust storage are not implemented yet.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl + L` | Focus & select Omnibox |
| `Ctrl + T` | Open new tab |
| `Ctrl + W` | Close active tab |
| `Ctrl + R` / `F5` | Reload / Stop active tab |
| `Escape` | Close open drawer or blur Omnibox |

---

## Measured Performance (Release Build on Windows)

- **Release binary size**: `5.67 MB` (`browser-app.exe`) + `0.15 MB` (`WebView2Loader.dll`)
- **Warm startup to responsive window**: `113 ms – 250 ms`
- **Rust process idle memory**: `~6.50 MB` private memory (`~26 MB` working set, excluding WebView2 content processes)
- **`adblock-core` filtering latency**: `~1.85 µs / request`

---

## Customizing Filter Lists

The bundled filter list at `crates/adblock-core/assets/default_filters.txt` contains a curated starter set of EasyList/EasyPrivacy-style network and cosmetic rules. For broader real-world coverage, you can expand it or load full EasyList/EasyPrivacy rule files via `AdblockEngine::from_file(...)`.
