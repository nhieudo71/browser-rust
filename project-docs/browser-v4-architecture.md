# BrowserRust v4 — Technical Architecture & UX Specification

**Status**: Authoritative Specification (Tasks 19–23)  
**Baseline**: BrowserRust v3 (`tao 0.34` + `wry 0.53` WebView2 + `webview2-com 0.38.2` + `adblock-core` + `storage` + `extensions` + `downloader-core` + `torrent-core`, 87/87 tests passing)  
**Target Platform**: Windows 10/11 (`x86_64-pc-windows-msvc`), Rust edition `2024` (`rust-version = "1.85"`)  
**Scope**: HTML5 Video Fullscreen, Multi-Provider BYOK AI Engine (`crates/ai-core`), DPAPI + SQLite Persistence (`crates/storage`), Privileged AI IPC & Page Context Isolation (`crates/browser-app`), and AI Chat / Search / BYOK Settings UI (`ui/chrome`).

---

## 1. Workspace Topology & `--offline` Dependencies

### 1.1 Updated Repository Layout

```text
BrowserRust/
├── Cargo.toml                                # Add "crates/ai-core" to workspace members
├── crates/
│   ├── ai-core/                              # NEW CRATE (Task 20) — Multi-provider BYOK + SSE
│   │   ├── Cargo.toml                        # reqwest 0.13 (default-tls, json), tokio 1, serde, serde_json, thiserror, url
│   │   └── src/
│   │       ├── lib.rs                        # Public exports & AiError
│   │       ├── provider.rs                   # AiProviderKind, default base URLs, wire protocol mapping
│   │       ├── security.rs                   # validate_base_url, mask_api_key
│   │       ├── models.rs                     # GET {base_url}/models discovery, filtering, deterministic sort
│   │       ├── stream.rs                     # Incremental UTF-8 SSE line/event parser over chunk()
│   │       └── client.rs                     # Unified ChatRequest / StreamDelta async streaming client
│   ├── storage/
│   │   ├── Cargo.toml                        # + windows 0.61 (Win32_Security_Cryptography, Win32_Foundation)
│   │   └── src/
│   │       ├── crypto.rs                     # NEW (Task 21): Windows DPAPI CryptProtectData / CryptUnprotectData + LocalFree
│   │       ├── models.rs                     # + AiProviderPublicConfig, AiProviderSecretConfig, AiConversation, AiMessage, active_ai_provider
│   │       └── lib.rs                        # + ai_providers, ai_conversations, ai_messages DDL + CRUD
│   └── browser-app/
│       ├── Cargo.toml                        # + ai-core
│       └── src/
│           ├── ipc.rs                        # + ToggleAiPanel, AI IpcCommands, ContentIpcMessage::PageContextExtracted, AI IpcEvents
│           ├── tab_manager.rs                # + compute_layout_rects_with_fullscreen, is_video_fullscreen, was_fullscreen_before_video
│           ├── ai_manager.rs                 # NEW (Task 22): Tokio runtime, stream cancellation, 12k char cap, Incognito RAM isolation
│           └── main.rs                       # + ContainsFullScreenElementChanged hook, Esc passthrough, AI IPC & page context wiring
└── ui/
    └── chrome/
        ├── index.html                        # + #btn-omnibox-ai, #btn-panel-ai, #panel-ai (Chat + BYOK Settings tabs)
        ├── styles.css                        # + 440px AI drawer, sparkle button, markdown & code-copy styles, BYOK form tokens
        └── app.js                            # + ? / @ai omnibox routing, Safe Markdown DOM renderer (0 innerHTML), 600ms model discovery
```

### 1.2 Offline Build Lock Alignment (`Cargo.lock`)

All new dependencies already resolve in `Cargo.lock` so `cargo check --workspace --offline` and `cargo test --workspace --offline` remain 100% deterministic:

| Crate | File | Exact Locked Version & Features |
| :--- | :--- | :--- |
| `reqwest` | `crates/ai-core/Cargo.toml` | `0.13` (`0.13.5` in `Cargo.lock`), `default-features = false, features = ["default-tls", "json"]` |
| `tokio` | `crates/ai-core/Cargo.toml` & `crates/browser-app/Cargo.toml` | `1` (`1.54.1` in `Cargo.lock`), `features = ["rt-multi-thread", "sync", "time"]` |
| `windows` | `crates/storage/Cargo.toml` | `0.61` (`0.61.3` in `Cargo.lock`), `features = ["Win32_Foundation", "Win32_Security_Cryptography"]` |
| `webview2-com` | `crates/browser-app/Cargo.toml` | `0.38` (`0.38.2` in `Cargo.lock`) — existing dependency |

---

## 2. HTML5 Video Fullscreen Layout & Event Flow (Task 19)

### 2.1 Layout Contract (`crates/browser-app/src/tab_manager.rs`)

Replace direct layout math in `compute_layout_rects` by delegating to a pure, testable helper:

```rust
pub fn compute_layout_rects_with_fullscreen(
    w: f64,
    h: f64,
    drawer_open: bool,
    drawer_h: u32,
    find_open: bool,
    html5_fullscreen: bool,
) -> (Rect, Rect)
```

Behavior:
- Clamp `w = w.max(0.0)` and `h = h.max(0.0)`.
- **When `html5_fullscreen == true`**:
  - `chrome_rect = Rect { position: (0.0, 0.0), size: (w, 0.0) }`
  - `content_rect = Rect { position: (0.0, 0.0), size: (w, h) }` (100% of window viewport).
- **When `html5_fullscreen == false`**:
  - `base_chrome = CHROME_HEIGHT (76.0) + if find_open { FIND_BAR_HEIGHT (40.0) } else { 0.0 }`
  - `effective_drawer = if drawer_open { (drawer_h as f64).min((h - base_chrome).max(0.0)) } else { 0.0 }`
  - `chrome_h = (base_chrome + effective_drawer).min(h)`
  - `chrome_rect = (0.0, 0.0, w, chrome_h)`
  - `content_rect = (0.0, chrome_h, w, (h - chrome_h).max(0.0))`
- Existing `compute_layout_rects(w, h, find_open, drawer_open, drawer_h)` remains as a backwards-compatible wrapper calling `compute_layout_rects_with_fullscreen(w, h, drawer_open, drawer_h, find_open, false)`.

### 2.2 Per-Tab & Window Fullscreen State

- **`Tab` (`tab_manager.rs`)**:
  - `pub is_video_fullscreen: bool` (initialized `false` on `create_tab`).
- **`TabManager` (`tab_manager.rs`)**:
  - `html5_fullscreen_active: bool` (mirrors whether the currently active tab is in HTML5 fullscreen).
  - `shared_html5_fullscreen: Arc<AtomicBool>` (shared with `attach_accelerator_key_handler` so the WebView2 COM callback checks fullscreen state lock-free).
  - `chrome_rect()` and `content_rect()` pass `self.html5_fullscreen_active` to `compute_layout_rects_with_fullscreen(...)`.
- **`BrowserWindowState` (`main.rs`)**:
  - `was_fullscreen_before_video: bool` (records whether `F11` borderless fullscreen was already active before HTML5 video fullscreen began).

### 2.3 WebView2 COM Hook & Event Loop Flow

```text
Content WebView (<video> fullscreen)
  │  ICoreWebView2::add_ContainsFullScreenElementChanged
  ▼
ContainsFullScreenElementChangedEventHandler
  │  sender.ContainsFullScreenElement(&mut is_full)
  ▼
UserEvent::VideoFullscreenChanged { window_id, tab_id, is_fullscreen }
  │
  ├── [Entering: is_fullscreen == true && tab_id == active_tab_id]
  │     1. If !tab_manager.html5_fullscreen_active():
  │          win.was_fullscreen_before_video = win.window.fullscreen().is_some();
  │     2. tab.is_video_fullscreen = true;
  │        tab_manager.set_html5_fullscreen_active(true);
  │     3. If win.window.fullscreen().is_none():
  │          win.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
  │     4. win.chrome_webview.set_visible(false);
  │     5. Recompute logical size -> tab_manager.resize_all(...) -> content_rect = (0, 0, w, h)
  │
  └── [Exiting: is_fullscreen == false || tab switch || tab close]
        1. Clear tab.is_video_fullscreen = false;
           tab_manager.set_html5_fullscreen_active(false);
        2. win.chrome_webview.set_visible(true);
        3. Recompute bounds -> restore chrome_rect (76px + find/drawer) & content_rect
        4. If !win.was_fullscreen_before_video:
             win.window.set_fullscreen(None);
           win.was_fullscreen_before_video = false;
```

### 2.4 Tab Switch, Tab Close, `F11`, and `Esc` Passthrough Rules

1. **Tab Switch (`switch_tab`)**:
   - If the previously active tab had `is_video_fullscreen == true`, reset `prev.is_video_fullscreen = false` (and invoke `document.fullscreenElement && document.exitFullscreen()` asynchronously on `prev.webview` if still mounted), restore `html5_fullscreen_active` to match the newly active tab (typically `false`), show `chrome_webview`, re-apply `chrome_rect`/`content_rect`, and restore `F11` vs non-fullscreen via `was_fullscreen_before_video`.
2. **Tab Close (`close_tab`)**:
   - If the closed tab was the active fullscreen tab, clean up `html5_fullscreen_active = false`, show `chrome_webview`, restore window fullscreen state per `was_fullscreen_before_video`, and size the newly activated (or replacement) tab to normal `content_rect`.
3. **Window Resize (`WindowEvent::Resized`)**:
   - Calls `win.tab_manager.resize_all(...)`; while `html5_fullscreen_active == true`, `content_rect()` returns `(0, 0, w, h)` and `chrome_webview` remains hidden (`set_visible(false)`).
4. **`F11` (`ShortcutActionId::ToggleFullscreen`) while in HTML5 Video Fullscreen**:
   - Pressing `F11` toggles `was_fullscreen_before_video = !was_fullscreen_before_video` (or exits both video and window fullscreen consistently without leaving Top Chrome stuck hidden).
5. **`Esc` Passthrough (`attach_accelerator_key_handler`)**:
   - In `AcceleratorKeyPressedEventHandler`:
     ```rust
     if let Some(action) = map_accelerator_key_to_shortcut(vk, ctrl, shift, alt) {
         if action == ShortcutActionId::StopOrEscape
             && html5_fullscreen_flag.load(Ordering::Relaxed)
         {
             // Do NOT call args.SetHandled(true) and do NOT emit StopOrEscape.
             // WebView2 natively exits HTML5 fullscreen and fires
             // ContainsFullScreenElementChanged(false).
             return Ok(());
         }
         if action != ShortcutActionId::StopOrEscape {
             unsafe { args.SetHandled(true)? };
         }
         let _ = proxy.send_event(UserEvent::ShortcutAction { window_id, action });
     }
     ```
   - Additionally, in `handle_shortcut_action` for `ShortcutActionId::StopOrEscape`, guard with `if win.tab_manager.html5_fullscreen_active() { return; }` as defense-in-depth against Top Chrome `Esc` events during video fullscreen.

---

## 3. `crates/ai-core` Architecture (Task 20)

### 3.1 Provider Enum & Default Base URLs (`provider.rs`)

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum AiProviderKind {
    Gemini,
    Claude,
    Agnes,
    OpenAi,
}
```

| Variant | Wire ID (`as_str`) | Default Base URL | Wire Protocol |
| :--- | :--- | :--- | :--- |
| `Gemini` | `"gemini"` | `"https://generativelanguage.googleapis.com/v1beta"` | Google Generative Language API |
| `Claude` | `"claude"` | `"https://api.anthropic.com/v1"` | Anthropic Messages API (`anthropic-version: 2023-06-01`) |
| `Agnes` | `"agnes"` | `"https://api.agnes.ai/v1"` | OpenAI-compatible (`/models`, `/chat/completions`, free-form Base URL) |
| `OpenAi` | `"openai"` | `"https://api.openai.com/v1"` | OpenAI API (`/models`, `/chat/completions`) |

### 3.2 Base URL Validation & Key Masking (`security.rs`)

#### `validate_base_url(raw: &str) -> Result<String, AiError>`
1. Trim whitespace; reject empty strings.
2. Parse via `url::Url::parse(trimmed)`.
3. Reject URLs with embedded credentials: `!parsed.username().is_empty() || parsed.password().is_some()`.
4. Reject URLs with query strings (`parsed.query().is_some()`) or fragments (`parsed.fragment().is_some()`).
5. Enforce scheme + host allowlist:
   - `"https"`: allowed if `parsed.host().is_some()`.
   - `"http"`: allowed **strictly** when `parsed.host()` is loopback:
     - `url::Host::Domain(d)` where `d.eq_ignore_ascii_case("localhost")`
     - `url::Host::Ipv4(ip)` where `ip == std::net::Ipv4Addr::LOCALHOST` (`127.0.0.1`)
     - `url::Host::Ipv6(ip)` where `ip == std::net::Ipv6Addr::LOCALHOST` (`::1`, i.e., `http://[::1]`)
   - All other schemes (`file:`, `ftp:`, `javascript:`, `data:`, etc.) and all non-loopback `http://` hosts (including `http://0.0.0.0`, LAN IPs, and public domains) are rejected with `AiError::InvalidBaseUrl`.
6. Normalize by stripping trailing slashes (`normalized.trim_end_matches('/').to_string()`).

#### `mask_api_key(key: &str) -> String`
- Trim whitespace; if empty, return `""`.
- Never return the plaintext key or expose more than prefix + last 4 chars:
  - If `chars.count() <= 4`: return `"••••"`.
  - If `chars.count() <= 8`: return `format!("••••{last4}")`.
  - Otherwise, recognize known prefixes (`"sk-ant-"`, `"sk-proj-"`, `"sk-"`, `"AIza"`, `"ag-"`) or fall back to first 3 characters as `prefix`, and return `format!("{prefix}••••{last4}")` (e.g., `"sk-••••abcd"`).

### 3.3 Auto Model Discovery (`models.rs`)

`pub async fn discover_models(client: &reqwest::Client, provider: AiProviderKind, base_url: &str, api_key: &str) -> Result<Vec<AiDiscoveredModel>, AiError>`

| Provider | Endpoint | Request Headers | Response JSON Shape & Filtering |
| :--- | :--- | :--- | :--- |
| `Gemini` | `GET {base_url}/models` | `x-goog-api-key: <api_key>` | `{ "models": [{ "name": "models/gemini-2.5-flash", "displayName": "...", "supportedGenerationMethods": ["generateContent"] }] }` — keep only models supporting `"generateContent"`; strip `"models/"` prefix for `id`. |
| `Claude` | `GET {base_url}/models` | `x-api-key: <api_key>`<br>`anthropic-version: 2023-06-01` | `{ "data": [{ "id": "claude-...", "display_name": "..." }] }` — map `id` and optional `display_name`. |
| `Agnes` & `OpenAi` | `GET {base_url}/models` | `Authorization: Bearer <api_key>` | `{ "data": [{ "id": "..." }] }` — filter out non-chat models (`embedding`, `embed`, `whisper`, `tts`, `dall-e`, `moderation`, `rerank`, `babbage`, `davinci`, `transcribe`, `sora`, `realtime`, `audio-preview`, `image`). |

**Sorting & Fallback**:
- Sort discovered models deterministically (preferred/flagship chat families first, then descending version / lexicographical `id`), deduplicating by `id`.
- On HTTP `401`/`403`, network error, or non-JSON response, return typed `AiError::AuthFailed` / `AiError::HttpStatus` so the UI displays a non-blocking status and keeps the manual **Custom Model** input available.

### 3.4 SSE Streaming (`stream.rs`, `client.rs`)

- **HTTP Client**: `reqwest::Client::builder().timeout(Duration::from_secs(120)).build()` using `reqwest 0.13` (`default-tls`, `json`).
- **Chunked Reader**: Reads raw bytes via `while let Some(chunk) = response.chunk().await?` into a `Vec<u8>` / `String` buffer (`SseLineBuffer`), splitting on `\n` (stripping trailing `\r`) **only** when a complete line arrives so multi-byte UTF-8 characters and split JSON lines across TCP/TLS chunks never corrupt or drop tokens.
- **Provider Streaming Contracts**:

| Provider | Endpoint & Method | Request Headers & Body | SSE Delta Extraction |
| :--- | :--- | :--- | :--- |
| `OpenAi` & `Agnes` | `POST {base_url}/chat/completions` | `Authorization: Bearer <api_key>`<br>Body: `{ model, messages, stream: true, temperature, max_tokens }` | `data: [DONE]` → `StreamDelta::Done`<br>`data: <json>` → `choices[0].delta.content` → `StreamDelta::Token` |
| `Claude` | `POST {base_url}/messages` | `x-api-key: <api_key>`<br>`anthropic-version: 2023-06-01`<br>Body: `{ model, max_tokens: 4096, system?, messages, stream: true }` | `event: content_block_delta` / `data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"..."}}` → `Token`<br>`data: {"type":"message_stop"}` → `Done`<br>`data: {"type":"error",...}` → `Error` |
| `Gemini` | `POST {base_url}/models/{model}:streamGenerateContent?alt=sse` | `x-goog-api-key: <api_key>`<br>Body: `{ systemInstruction?, contents: [{ role: "user"\|"model", parts: [{ text }] }], generationConfig }` | `data: <json>` → concatenate `candidates[0].content.parts[*].text` → `Token`; emit `Done` at EOF / `finishReason` |

- **Cancellation**: Accepts an `Arc<AtomicBool>` or `tokio::sync::watch::Receiver<bool>` / `Notify` cancellation signal checked before and between `response.chunk().await` awaits (`tokio::select!`), aborting the HTTP stream immediately when the user clicks **Stop** or closes the window/tab.

---

## 4. DPAPI + SQLite Schema (`crates/storage`, Task 21)

### 4.1 Windows DPAPI Module (`crates/storage/src/crypto.rs`)

Under `#[cfg(target_os = "windows")]` using `windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN}` and `windows::Win32::Foundation::{HLOCAL, LocalFree}`:

```rust
pub fn encrypt_secret(plaintext: &str) -> Result<Vec<u8>, StorageError>
pub fn decrypt_secret(ciphertext: &[u8]) -> Result<String, StorageError>
```

- **Empty handling**:
  - `encrypt_secret("")` returns `Ok(Vec::new())` (no empty DPAPI blob stored; `has_key` evaluates to `false`).
  - `decrypt_secret(&[])` returns `Ok(String::new())`.
- **DPAPI invocation**:
  - `encrypt_secret`: wraps `plaintext.as_bytes()` in `CRYPT_INTEGER_BLOB` (`pbData`, `cbData`), calls `CryptProtectData(&in_blob, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out_blob)`, copies `[0..out_blob.cbData]` to `Vec<u8>`, and unconditionally frees `out_blob.pbData` via `LocalFree(Some(HLOCAL(out_blob.pbData.cast())))`.
  - `decrypt_secret`: wraps `ciphertext` in `CRYPT_INTEGER_BLOB`, calls `CryptUnprotectData(&in_blob, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out_blob)`, copies plaintext bytes, frees `out_blob.pbData` via `LocalFree`, and converts to `String::from_utf8(...)`.
- **Tampered/corrupted ciphertext**: `CryptUnprotectData` fails and maps to `StorageError::Crypto(String)` (never panics, never returns partial bytes).

### 4.2 Exact SQLite DDL (`crates/storage/src/lib.rs`)

Appended to `SCHEMA_SQL` (which already executes `PRAGMA journal_mode = WAL;` and `PRAGMA foreign_keys = ON;`):

```sql
INSERT OR IGNORE INTO settings (key, value) VALUES ('active_ai_provider', 'gemini');

CREATE TABLE IF NOT EXISTS ai_providers (
    id                TEXT PRIMARY KEY,
    base_url          TEXT NOT NULL,
    api_key_encrypted BLOB NOT NULL,
    model             TEXT NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ai_conversations (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    provider   TEXT NOT NULL,
    model      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ai_conversations_updated_at
    ON ai_conversations (updated_at DESC);

CREATE TABLE IF NOT EXISTS ai_messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    FOREIGN KEY (conversation_id) REFERENCES ai_conversations(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_ai_messages_conv_id
    ON ai_messages (conversation_id, id ASC);
```

### 4.3 Public Masked DTO vs. Internal Secret Getter (`models.rs`, `lib.rs`)

```rust
/// UI-safe provider configuration (never contains plaintext or ciphertext API keys).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiProviderPublicConfig {
    pub id: String,
    pub base_url: String,
    pub masked_key: String,
    pub has_key: bool,
    pub model: String,
    pub updated_at: i64,
}

/// Backend-only decrypted provider configuration (intentionally does NOT implement Serialize).
#[derive(Clone, PartialEq, Eq)]
pub struct AiProviderSecretConfig {
    pub id: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiConversation {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiMessage {
    pub id: i64,
    pub conversation_id: String,
    pub role: String, // "user" | "assistant" | "system"
    pub content: String,
    pub created_at: i64,
}
```

- `BrowserSettings` gains `pub active_ai_provider: String` (default `"gemini"`, validated against `gemini | claude | agnes | openai`).
- **Storage API Separation**:
  - `list_ai_providers_public(&self)` / `get_ai_provider_public(&self, id: &str)` → decrypt only long enough to compute `masked_key` (`mask_api_key`) and return `AiProviderPublicConfig` (or `AiProviderPublicConfig` with empty `masked_key` and `has_key: false` when `api_key_encrypted` is empty).
  - `get_ai_provider_secret(&self, id: &str) -> Result<Option<AiProviderSecretConfig>, StorageError>` → backend-only getter used exclusively by `ai_manager.rs` when issuing `ai-core` HTTP requests. `AiProviderSecretConfig` does **not** implement `serde::Serialize` and redacts `api_key` in its custom `fmt::Debug` impl.
  - `upsert_ai_provider(&self, id: &str, base_url: &str, new_api_key: Option<&str>, model: &str)` → if `new_api_key` is `Some(k)`, encrypts with `crypto::encrypt_secret(k)`; if `None`, preserves existing `api_key_encrypted` blob (or `b""` if inserting a new row without a key).
  - `clear_ai_provider_key(&self, id: &str)` → sets `api_key_encrypted = b""` and updates `updated_at`.
  - Conversation CRUD: `create_ai_conversation`, `list_ai_conversations`, `get_ai_messages`, `append_ai_message`, `update_ai_conversation_title`, `delete_ai_conversation` (cascades to `ai_messages` via `PRAGMA foreign_keys = ON`).

---

## 5. IPC Extensions & Trust Boundaries (`crates/browser-app/src/ipc.rs`, Tasks 22–23)

### 5.1 Shortcut Action

Add to `ShortcutActionId`:
```rust
    ToggleAiPanel, // Ctrl+Shift+A (VK 0x41 with Ctrl+Shift) -> "toggle_ai_panel"
```

### 5.2 Privileged `IpcCommand` Variants (Top Chrome → Rust ONLY)

Added to `IpcCommand` (`#[serde(tag = "type", content = "payload")]`):

```rust
    // --- New v4 AI & BYOK commands (Chrome WebView only) ---
    AiGetConfig,
    AiSaveProviderConfig {
        provider: String,
        base_url: String,
        #[serde(default)]
        api_key: Option<String>,
        model: String,
        #[serde(default)]
        set_active: bool,
    },
    AiClearProviderKey {
        provider: String,
    },
    AiSetActiveProvider {
        provider: String,
    },
    AiDiscoverModels {
        provider: String,
        base_url: String,
        #[serde(default)]
        api_key: Option<String>,
    },
    AiSendMessage {
        #[serde(default)]
        conversation_id: Option<String>,
        prompt: String,
        #[serde(default)]
        include_page_context: bool,
    },
    AiStopStream,
    AiListConversations,
    AiSelectConversation {
        id: String,
    },
    AiNewConversation,
    AiDeleteConversation {
        id: String,
    },
```

### 5.3 Restricted `ContentIpcMessage` Extension (Content WebView → Rust)

```rust
    // --- New v4 untrusted page-text response ---
    PageContextExtracted {
        request_id: String,
        title: String,
        url: String,
        text: String,
    },
```

**Security Boundary Invariants**:
1. `ContentIpcMessage` **never** deserializes any `IpcCommand` (especially `AiGetConfig`, `AiSaveProviderConfig`, `AiClearProviderKey`, `AiDiscoverModels`, `AiSendMessage`, `AiStopStream`, `AiListConversations`, `AiSelectConversation`, `AiNewConversation`, `AiDeleteConversation`).
2. `PageContextExtracted` is only accepted when `request_id` matches a pending Rust-initiated page-context extraction nonce on `(window_id, tab_id)`. Unsolicited `PageContextExtracted` messages from arbitrary pages are silently dropped.
3. Rust sanitizes and truncates `text` to **at most 12,000 Unicode scalar values** (`const MAX_PAGE_CONTEXT_CHARS: usize = 12_000;`) using `text.chars().take(MAX_PAGE_CONTEXT_CHARS).collect::<String>()` so multi-byte UTF-8 sequences are never split mid-codepoint.
4. No API key, provider secret, or AI conversation history is ever pushed into any Content WebView.

### 5.4 `IpcEvent` Variants (Rust → Top Chrome)

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiModelOption {
    pub id: String,
    pub display_name: String,
}
```

Added to `IpcEvent`:

```rust
    AiConfigData {
        active_provider: String,
        providers: Vec<AiProviderPublicConfig>, // masked_key ONLY
    },
    AiModelsDiscovered {
        provider: String,
        base_url: String,
        models: Vec<AiModelOption>,
        error: Option<String>,
    },
    AiConversationsData {
        active_conversation_id: Option<String>,
        conversations: Vec<AiConversation>,
    },
    AiMessagesData {
        conversation_id: String,
        messages: Vec<AiMessage>,
    },
    AiStreamChunk {
        conversation_id: String,
        delta: String,
    },
    AiStreamDone {
        conversation_id: String,
        cancelled: bool,
        error: Option<String>,
    },
    AiPanelOpened {
        prefill: Option<String>,
    },
```

`BrowserStatePayload` also adds two non-secret summary fields:
- `pub active_ai_provider: String`
- `pub active_ai_model: String`

### 5.5 Incognito Isolation (`crates/browser-app/src/ai_manager.rs`)

- Normal windows (`is_incognito == false`) persist AI conversations and messages in SQLite (`ai_conversations`, `ai_messages`).
- Incognito windows (`is_incognito == true`) store all conversations and messages strictly in an in-memory map `HashMap<WindowId, IncognitoAiStore>` inside `AiManager` (cleared on window close, zero SQLite writes to `ai_conversations` or `ai_messages`).
- Incognito windows may read the user's configured BYOK provider key via DPAPI (read-only) so AI Search/Chat works in Private windows without persisting any prompt, page context, or response to disk.

---

## 6. AI Chat, Search & BYOK Settings UI (`ui/chrome`, Tasks 22–23)

### 6.1 Navigation & Omnibox Triggers

1. **Omnibox Prefix Routing (`#omnibox-form` submit)**:
   - Before calling `Navigate`, trim input:
     - If input starts with `"? "` or case-insensitive `"@ai "` (or equals `"@ai"` / `"?"`):
       - Strip prefix (`query`).
       - Open `#panel-ai` (Chat tab), and if `query` is non-empty, immediately submit `AiSendMessage { conversation_id: activeAiConvId, prompt: query, include_page_context: false }`.
2. **Omnibox Ask AI Sparkle Button (`#btn-omnibox-ai`)**:
   - Placed inside `.omnibox-actions` directly before `#btn-zoom-pill` and `#btn-bookmark`.
   - Compact `24px × 24px` pill/icon button with sparkle SVG (`aria-label="Ask AI"`, `title="Ask AI (? or @ai)"`).
   - Clicking:
     - If `#omnibox-input` has non-empty text that differs from `state.current_url` (and isn't a raw URL), strips optional `? `/`@ai ` prefix, opens `#panel-ai`, and submits it as an AI query.
     - Otherwise, opens `#panel-ai` with **Include Page Context** checked and focuses `#ai-prompt-input` so the user can immediately summarize or ask about the active page.
3. **Toolbar AI Button (`#btn-panel-ai`)**:
   - Placed in `.utility-group` (next to `#btn-panel-settings`), bound to `Ctrl+Shift+A` (`ShortcutActionId::ToggleAiPanel`), toggling `#panel-ai`.

### 6.2 `#panel-ai` Drawer (`440px` Expanded Height)

- **Drawer Height Contract**:
  - Standard drawers (`bookmarks`, `history`, `media`, `downloads`, `extensions`, `settings`) continue using `360px`.
  - `#panel-ai` uses **`440px`** (`AI_DRAWER_PANEL_HEIGHT = 440`), sending `SetDrawerOpen { open: true, panel_height: 440 }` and updating `#chrome-drawer` height via `.chrome-drawer.is-ai-tall` (`height: 440px;`) so multi-turn chat threads and BYOK settings have comfortable vertical space.
- **Header & Tab Switcher**:
  - Title `"AI Assistant"`, segmented tab buttons:
    - `#ai-tab-chat` (**Chat**, active by default)
    - `#ai-tab-settings` (**BYOK Settings**)
  - Active provider/model pill (`#ai-active-badge`, e.g., `Gemini · gemini-2.5-flash`) — clicking switches to **BYOK Settings**.
  - Close button (`data-close-drawer`).

### 6.3 Chat Tab (`#ai-pane-chat`)

- **Conversation Toolbar**:
  - `<select id="ai-conversation-select">` listing saved (or in-memory Incognito) conversations.
  - `#btn-ai-new-chat` (**+ New Chat** → `AiNewConversation`).
  - `#btn-ai-delete-chat` (**Delete** → `AiDeleteConversation`).
- **Context & Stream Area**:
  - `#ai-messages` scrollable message thread:
    - User bubbles (right-aligned or accent-bordered) and Assistant cards (surface background, model label, **Copy** response button, streaming cursor indicator while active).
- **Composer**:
  - Checkbox `#ai-include-context` (`Include page context (≤ 12,000 chars)`).
  - `<textarea id="ai-prompt-input">` (`Enter` to send, `Shift+Enter` for newline).
  - `#btn-ai-send` (**Send** → `AiSendMessage`) and `#btn-ai-stop` (**Stop** → `AiStopStream`, shown during streaming).

### 6.4 Safe Markdown DOM Renderer (`renderSafeMarkdown`, 0 `innerHTML`)

Implemented in `ui/chrome/app.js` using **exclusively** `document.createElement(...)`, `document.createTextNode(...)`, `.textContent`, and `className` (**zero `innerHTML` anywhere**):

- **Block elements**:
  - Fenced code blocks (` ```lang ... ``` `) → `<div class="ai-code-block">` with header (`lang` label + **Copy** button using `navigator.clipboard.writeText(codeText)`) and `<pre><code>` populated strictly via `.textContent`.
  - Headings (`#`, `##`, `###`) → `<h3>` / `<h4>` / `<h5>` (styled cleanly for compact drawer scale).
  - Unordered (`- ` / `* `) and ordered (`1. `) lists → `<ul>` / `<ol>` + `<li>`.
  - Paragraphs → `<p>`.
- **Inline elements** (parsed safely by character scanning into text/element nodes):
  - Inline code (`` `...` ``) → `<code>` with `.textContent`.
  - Bold (`**...**`) → `<strong>` with `.textContent`.
  - Italic (`*...*`) → `<em>` with `.textContent`.
  - Links (`[label](url)`) → rendered as `<button type="button" class="ai-md-link">` (opening in a new tab via `NewTab { url }`) **only** when `url` starts with `https://` or `http://`; `javascript:`, `data:`, `file:`, etc. are rendered as harmless plain text.
  - Raw HTML tags like `<img src=x onerror=alert(1)>` or `<script>` are inserted via `document.createTextNode(...)` and appear literally as harmless escaped text.

### 6.5 BYOK Settings Tab (`#ai-pane-settings`)

Accessible both from `#panel-ai` (**BYOK Settings** tab) and via a deep-link button inside `#panel-settings` (keeping a single source of truth without duplicate form IDs):

| Control | Element ID | Behavior & Validation |
| :--- | :--- | :--- |
| Provider Selector | `#ai-provider-select` | `gemini`, `claude`, `agnes`, `openai`. Switching loads that provider's saved `base_url`, `masked_key`, and `model` from `AiConfigData` (and sets active provider). |
| Base URL Input | `#ai-base-url-input` | Editable text input prefilled with provider default. Inline validation message (`#ai-base-url-error`) flags non-HTTPS / non-loopback URLs immediately and on Rust `validate_base_url` error. |
| Reset Default Button | `#btn-ai-reset-base-url` | Restores `https://generativelanguage.googleapis.com/v1beta`, `https://api.anthropic.com/v1`, `https://api.agnes.ai/v1`, or `https://api.openai.com/v1`. |
| API Key Input | `#ai-api-key-input` | `<input type="password" autocomplete="off">` — never prefilled with raw key. Placeholder / badge `#ai-masked-key-badge` displays `Saved: sk-••••abcd` when `has_key === true`. |
| Clear Key Button | `#btn-ai-clear-key` | Sends `AiClearProviderKey { provider }`, clearing input and stored DPAPI blob. |
| Auto Model Discovery | `#btn-ai-discover-models` + `600ms` debounce | Typing/pasting in `#ai-api-key-input` or `#ai-base-url-input` debounces `600ms` (when key is present or `has_key` is saved and URL is valid) and sends `AiDiscoverModels`. Manual button triggers immediately and shows `#ai-discover-status` spinner/result. |
| Model Dropdown | `#ai-model-select` | Populated with `AiModelsDiscovered.models` (plus current saved model and a `"custom"` option). |
| Custom Model Fallback | `#ai-custom-model-input` | Shown automatically when `/models` returns empty/error or user selects `"Custom model..."`, allowing manual model entry for custom proxies. |
| Save Config Button | `#btn-ai-save-config` | Sends `AiSaveProviderConfig { provider, base_url, api_key: nonEmptyOrNull, model, set_active: true }`, persists via DPAPI + SQLite, and clears the transient password input after `AiConfigData` confirms save. |

---

## 7. Security & Verification Checklist

1. **No Raw Key Exposure**: `AiProviderPublicConfig` and `AiConfigData` contain only `masked_key` (`sk-••••abcd`) and `has_key`; `AiProviderSecretConfig` does not implement `Serialize`.
2. **DPAPI Encryption at Rest**: All non-empty keys in `ai_providers.api_key_encrypted` are encrypted via `CryptProtectData(..., CRYPTPROTECT_UI_FORBIDDEN)` and freed with `LocalFree`.
3. **SSRF / Scheme Guard**: `validate_base_url` allows only `https://` and explicit loopback (`http://localhost`, `http://127.0.0.1`, `http://[::1]`); blocks `file://`, `javascript:`, remote `http://`, and URL credentials.
4. **Content IPC Isolation**: `ContentIpcMessage` rejects all AI commands; `PageContextExtracted` requires a matching Rust-issued `request_id` nonce and enforces a strict `12,000`-character cap.
5. **XSS-Free Markdown**: `renderSafeMarkdown` uses zero `innerHTML`; only `document.createElement` / `.textContent`.
6. **Incognito Isolation**: Incognito AI chats reside purely in `AiManager` RAM with zero SQLite inserts into `ai_conversations` or `ai_messages`.
7. **HTML5 Fullscreen Safety**: `Esc` passes through to WebView2 only when `html5_fullscreen_active == true`, and Top Chrome + window bounds + `F11` state restore cleanly on exit, tab switch, and tab close.
