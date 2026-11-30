# CocCoc Lite v5 Architecture Notes

## Current baseline

The v4 workspace already contains a Rust desktop shell (`tao` + `wry`/WebView2),
network ad filtering, persistence, AI and download features. The release binary
is built from this repository. Retain these components unless an audit or
benchmark demonstrates a concrete reason to change them.

## Profile importer boundary

`crates/coccoc-import` is an unprivileged data reader, not a profile migrator
with access to credentials. It recognizes Chromium profile directories and
returns serializable preview records. It opens `History` with
`SQLITE_OPEN_READ_ONLY`; it only reads `Bookmarks` and `Preferences`. Storage
has a transactional, idempotent insert API that validates HTTP(S) URLs and
preserves visit timestamps. The UI/IPC confirmation path that calls it is not
implemented yet.

Data flow:

```text
CocCoc User Data (read-only)
  ├─ Bookmarks JSON ──> HTTP(S) bookmark preview
  ├─ History SQLite ──> HTTP(S) history preview (Chrome epoch converted)
  └─ Preferences JSON ──> allowlisted portable settings preview
                                  │
                  user confirmation (not wired yet)
                                  ▼
              Storage::import_profile_records
                                  ▼
                     BrowserRust SQLite
```

Do not copy Chrome macros, CocCoc-specific settings, Local State secrets,
Cookies, Login Data, Web Data, extension files, or signed snippets. A live
profile may have SQLite WAL/locking behavior; import errors must be surfaced
without changing the source. BrowserRust writes only after explicit user
confirmation and should deduplicate/reconcile on repeated imports.

## Release scope

Keep WebView2's own rendering, GPU, network and sandbox implementation. Exclude
CocCoc-owned code/assets and APIs. Tor, torrent, cashback, and default-on
telemetry are excluded from the MVP, but removing the current torrent crate
requires a separate behavior/security-tested task because it is currently
referenced by `browser-app`.

Filter-list licensing and redistribution rights are not inferred from a URL.
Record attribution and applicable terms, enforce bounded/integrity-checked
updates, and retain known-good rules after failed updates before shipping any
additional subscriptions.
