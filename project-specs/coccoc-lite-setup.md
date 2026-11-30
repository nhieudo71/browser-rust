# CocCoc Lite — v5 Project Specification

## Goal

Continue the existing BrowserRust application as a lightweight, Vietnamese-first
browser. Reuse its Rust + `tao`/`wry` + WebView2 architecture and implement only
browser-host features that are not supplied by the engine. Do not modify,
redistribute, or depend on CocCoc proprietary browser binaries, code, APIs,
branding, server snippets, or filter subscriptions.

## Fixed decisions

- Keep `wry` + WebView2; do not start a CEF migration/spike without new evidence.
- Preserve WebView2's renderer, network, GPU and sandbox processes.
- Import only bookmarks, browsing history and explicitly portable settings.
- Profile discovery and preview must be read-only. No cookies, passwords, tokens,
  extensions, or other secrets are in scope.
- Do not ship Tor, torrent, cashback or default-on telemetry in the v5 MVP.
  Existing torrent code is not deleted as part of this decision; its release/UI
  disablement needs an independently tested change.
- Filter lists must be sourced and redistributed only after license/attribution
  review. CocCoc-specific lists and signed snippets are excluded.
- Media downloads must respect access controls and terms; no DRM/paywall/auth
  bypass.

## Existing implementation to reuse

`browser-app` already uses `tao` + `wry`/WebView2, has multi-tab UI and IPC,
adblock interception and filter updating, history/bookmark persistence, BYOK AI,
download management and DPAPI-backed key storage. `storage` already persists
bookmarks/history/settings in SQLite. Do not add parallel abstractions without
demonstrating a missing capability.

## Import scope

`coccoc-import` discovers Chromium profile directories, parses the Bookmarks
JSON, reads History with SQLite read-only flags, and creates a preview. Only
HTTP(S) bookmarks/history are eligible. Convert Chromium's microseconds since
1601 to Unix seconds. Source files must remain unchanged. Preview and discovery
are implemented first; user-confirmed, idempotent insertion into BrowserRust
storage and settings mapping require separate QA before being called complete.

Settings are imported only when they map safely to BrowserRust's supported
settings. Chromium search URL macros and CocCoc-specific preferences must not be
copied as if they were portable settings.

## Quality gates

- `cargo check --workspace --offline`
- `cargo test --workspace --offline`
- Import tests cover malformed/missing files, Unicode, invalid schemes, duplicate
  URLs, Chrome timestamp conversion, read-only source access and preview without
  destination writes.
- Manual Windows smoke test must verify the actual CocCoc profile remains
  unchanged. Do not inspect/import credentials or cookies.
- Performance improvements require reproducible baseline and process-tree
  measurements; no unmeasured RAM/startup claims.
