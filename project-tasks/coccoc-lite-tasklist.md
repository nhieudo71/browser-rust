# CocCoc Lite v5 Tasks

Baseline: existing BrowserRust v4 implementation. Do not rewrite working engine
or browser functionality without a measured gap.

## Decisions

- [x] Keep `wry` + WebView2; reuse current host.
- [x] Limit profile data to bookmarks, history, and portable settings.
- [x] Exclude CocCoc proprietary code/assets/APIs, Tor, torrent, cashback and
      default-on telemetry from v5 MVP.
- [ ] Record filter-list licenses, attribution, source/version and update
      integrity before adding subscriptions.

## Development

- [ ] Task 24: Audit current architecture/dependencies and record v5 ADR/license
      inventory; do not duplicate existing features.
- [ ] Task 25: Refactor `browser-app` monolith in behavior-preserving,
      independently tested slices.
- [x] Task 26a: Implement read-only profile discovery and import preview.
      New `coccoc-import` crate parses bookmarks, history and supported portable
      settings; four crate tests and a real-profile preview pass. This does not
      yet write imported records into BrowserRust storage.
- [ ] Task 26b: Wire an explicit user confirmation flow to the transactional,
      idempotent `Storage::import_profile_records` API; preserve timestamps and
      report duplicates/skips. The storage API is implemented/tested, but no UI
      or IPC path calls it yet. Never write to the CocCoc profile.
- [ ] Task 27: Audit/extend adblock subscriptions, per-site policy and
      integrity/attribution only where current implementation has a verified gap.
- [ ] Task 28: Audit translation, Vietnamese spellcheck and vertical-tab parity;
      implement only verified gaps.
- [ ] Task 29: Audit download behavior and harden confirmed gaps; no DRM,
      paywall, authentication, or access-control bypass.
- [ ] Task 30: Establish reproducible CocCoc/Chrome/Edge process-tree baseline,
      then evaluate cache limits/tab discard.
- [ ] Task 31: Security review of profile import, IPC, updater and release
      dependencies; disable any excluded feature before release.
- [ ] Task 32: Full offline tests, Windows smoke tests, release docs and
      evidence-based readiness decision.

## Gates

- Each task needs focused tests before advancing; maximum 3 fix/QA cycles.
- Never mark complete based only on code presence.
- Import preview must not mutate either source profile or BrowserRust storage.
- Confirmed import must be idempotent and source-profile read-only.
- Torrent exclusion means UI/IPC cannot start a torrent in an MVP build; do not
  merely hide its button. Verify magnet and `.torrent` rejection.
- Final performance status defaults to NEEDS WORK until raw measurements exist.
