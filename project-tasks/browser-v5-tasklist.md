# BrowserRust v5 Development Tasks (Anti-Detect Profiles, Google Sync & Modern UI)

## Specification Summary
- **Baseline:** BrowserRust v4 + `coccoc-import` (135/135 tests passing, 100% `--offline` via existing `Cargo.lock`).
- **Fixed Decisions:**
  1. Engine: WebView2 only (`wry 0.53` + `tao 0.34` + `webview2-com 0.38`).
  2. Sync backend: Google Drive `appDataFolder` with E2E encryption (`ring` PBKDF2-HMAC-SHA256 + ChaCha20-Poly1305).
  3. Google OAuth Client ID: User-configurable in Settings; system browser OAuth 2.0 PKCE + loopback.
  4. Tab layout: Vertical tabs by default, with Settings toggle to switch between Vertical and Horizontal tabs.
  5. Baseline integration: Reuse `crates/coccoc-import` for browser/Takeout import (read-only, no cookies); anti-detect profile cookie import/export is isolated to Task 28.

---

## Development Tasks

### [x] Task 24: Profile, Proxy & Fingerprint Storage Schema (`crates/storage`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - New SQLite tables: `profile_groups`, `proxies` (password DPAPI-encrypted), `profiles`, `profile_fingerprints`, `sync_state`, `sync_tombstones`.
  - Schema migration adding `profile_id` (default `'default'`) to `history`, `bookmarks`, `session_tabs` and ensuring a `'default'` profile exists.
  - CRUD methods in `Storage` + models in `crates/storage/src/models.rs`.
- **QA Gate**: Migration tests on legacy DB + fresh DB; CRUD unit tests; `cargo test --workspace --offline` passes.

### [x] Task 25: Consistent Seeded Fingerprint Engine (`crates/fingerprint-core`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - New crate `crates/fingerprint-core`.
  - Deterministic PRNG seeded by `u64` profile seed.
  - Curated real Windows/Chrome device profiles (UA, Client Hints, WebGL vendor/renderer, CPU cores, deviceMemory, screen resolution, fonts, languages, timezone).
  - Consistency validator catching mismatches (OS vs GPU, cores vs memory, UA vs Client Hints).
  - Native-looking JS injection script generator (Canvas, WebGL, Audio, ClientRects noise, navigator/screen overrides, `Function.prototype.toString` masking).
- **QA Gate**: 1,000 generated fingerprints pass validator with 0 contradictions; deterministic repeatability test passes.

### [x] Task 26: Dual-Layer Fingerprint Injection & WebRTC Protection (`crates/browser-app`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - CDP emulation hooks via WebView2 `CallDevToolsProtocolMethod` (`Emulation.setUserAgentOverride`, `setTimezoneOverride`, `setLocaleOverride`, `setGeolocationOverride`, `setHardwareConcurrencyOverride`).
  - Document-start init script injection for Canvas/WebGL/Audio/ClientRects noise across main frame & iframes.
  - WebRTC IP handling policy (`--force-webrtc-ip-handling-policy=disable_non_proxied_udp`) and per-profile WebView2 environment args.
- **QA Gate**: Unit tests for CDP payload builders and WebRTC policy flags; clean build & workspace tests pass.

### [x] Task 27: Proxy Manager & Local Auth Forwarder (`crates/proxy-core`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - New crate `crates/proxy-core` using `tokio`, `tokio-socks`, `reqwest`.
  - Local HTTP/CONNECT forwarder on `127.0.0.1:<port>` forwarding through upstream HTTP/HTTPS or SOCKS5 proxies (with optional username/password auth).
  - Proxy checker returning external IP, country, timezone, lat/lon, and latency.
  - Helper to map checked proxy geo/timezone directly onto a profile's fingerprint.
- **QA Gate**: Unit & local loopback integration tests for HTTP and SOCKS5 forwarding + auth header encoding.

### [x] Task 28: Multi-Profile Launcher, Isolation & Cookie Import/Export (`crates/browser-app`)
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Deliverables**:
  - Per-profile isolated `WebContext` directory (`%LOCALAPPDATA%\BrowserRust\Profiles\<id>`) with single-instance lock file.
  - Multi-window support keyed by `profile_id` with profile badge color and scoped history/bookmarks.
  - Profile cookie import/export (JSON & Netscape formats) via WebView2 `ICoreWebView2CookieManager`.
- **QA Gate**: Lock contention test, JSON/Netscape parser/serializer round-trip tests, workspace tests pass.

### [x] Task 29: Profile Manager Dashboard UI (`ui/chrome` + IPC)
- **Assigned Agent**: `agency-frontend-developer` + `agency-backend-architect`
- **Deliverables**:
  - Full Profile Manager panel/view (`#panel-profiles`): table/grid of profiles, groups, tags, search/filter, batch create, batch start/stop, proxy assignment + live check, notes, fingerprint editor, clone profile, cookie import/export modal.
  - Safe DOM rendering (no `innerHTML` with untrusted strings).
- **QA Gate**: IPC serialization tests + UI verification; batch create 50 profiles < 3s.

### [x] Task 30: Encrypted Profile Backup & Restore (`.brprofile`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - Export/import `.brprofile` archive encrypted with passphrase (`ring` PBKDF2-HMAC-SHA256 + ChaCha20-Poly1305) containing profile metadata, fingerprint, proxy config, and exported cookies.
- **QA Gate**: Round-trip encrypt/decrypt test, wrong-passphrase rejection test, tamper detection test.

### [x] Task 31: Google OAuth 2.0 Desktop Sign-In (`crates/sync-core` + `browser-app`)
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Deliverables**:
  - New crate `crates/sync-core` with PKCE (`S256`), loopback HTTP callback server (`127.0.0.1`), system browser launch (`ShellExecute` / `open`), token exchange & refresh.
  - DPAPI-encrypted refresh token storage; configurable Google Client ID in Settings.
  - Account chip in UI (avatar, email, sign-in/sign-out/revoke).
- **QA Gate**: PKCE & OAuth URL builder tests, loopback callback parser tests, zero token leakage into content IPC/logs.

### [x] Task 32: E2E Encrypted Google Drive Sync (`crates/sync-core`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - Google Drive `appDataFolder` REST client (`reqwest`) for encrypted change-log sync.
  - E2E encryption (`ring` PBKDF2 + ChaCha20-Poly1305) for `history`, `bookmarks`, `settings`, and profile metadata (excluding cookies).
  - LWW merge + tombstone deletion + offline retry queue; opt-in per profile, strictly disabled in Incognito.
- **QA Gate**: Merge/conflict LWW tests, E2E round-trip tests, Incognito exclusion test.

### [x] Task 33: Chrome, Edge, CocCoc & Google Takeout Importer (`crates/coccoc-import` + `browser-app`)
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Deliverables**:
  - Extend `crates/coccoc-import` to discover Chrome, Edge, and CocCoc profiles (read-only) and parse Google Takeout `BrowserHistory.json`.
  - Wire import preview & idempotent commit into Settings UI targeting the active profile.
- **QA Gate**: Tests for Chrome/Edge/Takeout parsing, deduplication, and 100k-row performance benchmark (< 10s).

### [x] Task 34: Modern UI Redesign — Vertical Tabs, Command Palette & Split View (`ui/chrome` + `browser-app`)
- **Assigned Agent**: `agency-ux-architect` + `agency-frontend-developer`
- **Deliverables**:
  - Design system tokens (Dark/Light, glass/mica surfaces, crisp typography, smooth motion).
  - **Vertical Tabs as default** (collapsible left sidebar with profile badge & workspace switcher) + **Settings toggle** to switch between Vertical and Horizontal tabs.
  - **Command Palette (`Ctrl+K`)** for tabs, history, bookmarks, profiles, and browser commands.
  - **Split View** (side-by-side dual Content WebViews inside one window).
  - Updated New Tab Page & profile-colored window accent.
- **QA Gate**: Layout geometry tests (vertical sidebar + split view bounds), Dark/Light visual review against `web-design-guidelines`.

### [x] Task 35: Local REST API & CDP Automation Endpoint (`crates/browser-app`)
- **Assigned Agent**: `agency-backend-architect`
- **Deliverables**:
  - Local `axum` server bound strictly to `127.0.0.1` with DPAPI-persisted Bearer token auth.
  - Endpoints: `GET /api/v1/profiles`, `POST /api/v1/profiles`, `POST /api/v1/profiles/{id}/start`, `POST /api/v1/profiles/{id}/stop`, `GET /api/v1/health`.
  - Start endpoint launches profile with `--remote-debugging-port=<port>` and returns `ws://127.0.0.1:<port>/...` for Playwright/Puppeteer `connectOverCDP`.
- **QA Gate**: Auth rejection (401) + valid Bearer token integration tests.

### [x] Task 36: Final Integration, Security Audit & Release Verification
- **Assigned Agent**: `agency-reality-checker`
- **Deliverables**:
  - Full `cargo test --workspace --offline` and `cargo build --release -p browser-app --offline`.
  - Security & privacy regression checklist (DPAPI encryption, no token/secret in content IPC, loopback-only API, Incognito zero-persistence).
  - Final pipeline completion report.
