# BrowserRust v4 Development Tasks (HTML5 Video Fullscreen & BYOK AI Search + Chat)

## Specification Summary
**Project Name**: BrowserRust v4 (HTML5 Video Fullscreen & Multi-Provider BYOK AI Search + Chat)
**Baseline**: BrowserRust v3 (`tao` `0.34` + `wry` `0.53` WebView2 + `adblock-core` + `storage` + `extensions` + `downloader-core` + `torrent-core`, 87/87 tests passing, release binary `15.87 MB`)

**Original Requirements** (from `project-docs/upgrade-plan-v4.md`):
- **HTML5 Video Fullscreen**:
  - `"Hook WebView2 native ICoreWebView2::add_ContainsFullScreenElementChanged (webview2-com 0.38.2) trên mỗi Content WebView."`
  - `"Khi bấm Fullscreen trên video (YouTube, Facebook, HTML5 <video>): Bật Fullscreen::Borderless(None) cho cửa sổ tao. Ẩn Top Chrome (chrome_webview.set_visible(false)) và mở rộng Content WebView phủ trọn 100% viewport (0, 0, W, H)."`
  - `"Khi bấm Esc hoặc thoát fullscreen trên video (ContainsFullScreenElementChanged -> false), khôi phục Top Chrome (76px) và thoát fullscreen nếu trước đó không ở F11."`
  - `"Khi đang ở video fullscreen, không chặn phím Esc tại native accelerator handler để WebView2 tự thoát mượt mà."`
- **Multi-Provider BYOK AI Engine (`crates/ai-core`)**:
  - `"Dùng trực tiếp reqwest 0.13 (default-tls, json) + tokio 1 (đã có sẵn trong Cargo.lock, build 100% --offline), hỗ trợ SSE streaming (response.chunk().await)."`
  - `"Hỗ trợ 4 nhà cung cấp + Base URL tự do: 1. Gemini (https://generativelanguage.googleapis.com/v1beta) 2. Claude (https://api.anthropic.com/v1) 3. Agnes (https://api.agnes.ai/v1 — chuẩn OpenAI-compatible, chỉnh tự do Base URL) 4. OpenAI (https://api.openai.com/v1)"`
  - `"Tự động dò Model (Auto Model Discovery): Ngay khi nhập/dán API Key hoặc đổi Base URL (debounce 600ms + nút Dò Model), gọi GET {base_url}/models, lọc/sắp xếp model chat và tự điền dropdown (cho phép nhập tay model nếu proxy không mở /models)."`
  - `"Bảo mật BYOK: Mã hóa API Key bằng Windows DPAPI (CryptProtectData / CryptUnprotectData) trước khi lưu vào SQLite (ai_providers); UI chỉ nhận masked_key (sk-••••abcd); validate_base_url chỉ cho phép https:// hoặc loopback (http://localhost, http://127.0.0.1, http://[::1]); ContentIpcMessage không bao giờ chạm tới AI IPC/API Key."`
- **AI Search & AI Chat (`#panel-ai`)**:
  - `"AI Search: Gõ ? <câu hỏi> hoặc @ai <câu hỏi> trên Omnibox, hoặc bấm nút Ask AI ngay trong Omnibox."`
  - `"AI Chat Panel (#panel-ai, Ctrl+Shift+A): Multi-turn streaming chat, nhiều cuộc trò chuyện, tóm tắt / hỏi theo nội dung trang đang mở (giới hạn 12,000 ký tự), Safe Markdown renderer (chỉ dùng DOM API + .textContent, 0 innerHTML), nút Copy code/phản hồi, cách ly Incognito hoàn toàn trong RAM."`

**Technical Stack**:
- Windowing & WebView: `tao` (`0.34`), `wry` (`0.53`), `webview2-com` (`0.38.2`), `windows` (`0.61` with DPAPI `Win32_Security_Cryptography` / `CryptProtectData` & `CryptUnprotectData`)
- New Crate: `crates/ai-core` (`reqwest 0.13` with `default-tls` + `json`, `tokio 1`, `serde`, `serde_json`, `thiserror`, `url` — 100% `--offline` using crates already present in `Cargo.lock`)
- Storage: `crates/storage` (`rusqlite 0.32`, new `crypto.rs` DPAPI module, tables `ai_providers`, `ai_conversations`, `ai_messages`, plus `active_ai_provider` in `settings`)
- Browser Shell UI: `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js`

**Scope Boundaries (No Scope Creep)**:
- No external cloud proxy or telemetry; all AI requests go directly from the user's machine to the configured BYOK provider `base_url`.
- No plaintext API keys returned over IPC to Top Chrome or Content WebViews; UI only ever receives `masked_key` (`sk-••••abcd` or equivalent).
- No `innerHTML` in the AI Markdown renderer; strictly DOM element construction + `.textContent`.
- Keep Incognito isolation intact: incognito AI conversations and page-context chats remain strictly in memory and never write to SQLite.
- Offline build compatibility (`cargo build --offline` / `cargo test --offline`) preserved via existing `Cargo.lock` dependencies.

---

## Development Tasks

### [x] Task 19: HTML5 Video Fullscreen (`ContainsFullScreenElementChanged`, Chrome Hide/Restore & `Esc` Passthrough)
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Hook WebView2 native ICoreWebView2::add_ContainsFullScreenElementChanged (webview2-com 0.38.2) trên mỗi Content WebView."`
  - `"Khi bấm Fullscreen trên video (YouTube, Facebook, HTML5 <video>): Bật Fullscreen::Borderless(None) cho cửa sổ tao. Ẩn Top Chrome (chrome_webview.set_visible(false)) và mở rộng Content WebView phủ trọn 100% viewport (0, 0, W, H)."`
  - `"Khi bấm Esc hoặc thoát fullscreen trên video (ContainsFullScreenElementChanged -> false), khôi phục Top Chrome (76px) và thoát fullscreen nếu trước đó không ở F11."`
  - `"Khi đang ở video fullscreen, không chặn phím Esc tại native accelerator handler để WebView2 tự thoát mượt mà."`
- **Description**:
  Implement native HTML5 video fullscreen support across `tao`, `wry`, and WebView2 COM on every Content WebView:
  1. **Per-Tab / Per-Window Video Fullscreen State (`crates/browser-app/src/tab_manager.rs`, `main.rs`)**:
     - Track `is_video_fullscreen: bool` per tab (or per active content tab) and `pre_video_f11_fullscreen: bool` on the browser window state so exiting video fullscreen restores `F11` borderless fullscreen if it was already active beforehand, or exits fullscreen cleanly otherwise.
     - Add a `UserEvent::VideoFullscreenChanged { window_id, tab_id, is_fullscreen }` event routed through `EventLoopProxy`.
  2. **WebView2 `ContainsFullScreenElementChanged` Hook (`crates/browser-app/src/main.rs`)**:
     - In `create_content_webview` (alongside existing WebView2 COM hooks), query `ICoreWebView2` and register `ContainsFullScreenElementChangedEventHandler` via `ICoreWebView2::add_ContainsFullScreenElementChanged`.
     - Inside the callback, read `webview.ContainsFullScreenElement(&mut is_full)` and send `UserEvent::VideoFullscreenChanged` to the `tao` event loop.
  3. **Viewport Layout & Top Chrome Visibility (`crates/browser-app/src/main.rs`)**:
     - When entering video fullscreen for the active tab:
       - Record whether the window was already in `F11` fullscreen (`win.window.fullscreen().is_some()`).
       - Set `win.window.set_fullscreen(Some(Fullscreen::Borderless(None)))` if not already fullscreen.
       - Hide Top Chrome via `win.chrome_webview.set_visible(false)`.
       - Resize the active Content WebView bounds to `(0, 0, W, H)` covering 100% of the viewport (updating the layout helper so window `Resized` events preserve 100% bounds while `is_video_fullscreen` is active).
     - When exiting video fullscreen (`ContainsFullScreenElementChanged -> false`), switching away from the fullscreen tab, or closing the fullscreen tab:
       - Show Top Chrome via `win.chrome_webview.set_visible(true)`.
       - Restore normal Content WebView bounds below the `76px` Top Chrome bar.
       - Call `win.window.set_fullscreen(None)` only if the window was not in `F11` fullscreen before video fullscreen started.
  4. **`Esc` Key Passthrough (`crates/browser-app/src/main.rs`)**:
     - Ensure the native WebView2 `AcceleratorKeyPressed` handler does **not** swallow or intercept `VK_ESCAPE` (`Esc`) while the tab/window is in video fullscreen so WebView2/HTML5 exits fullscreen smoothly.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/tab_manager.rs` (per-tab `is_video_fullscreen` tracking + unit tests for tab switch / close cleanup)
  - `crates/browser-app/src/main.rs` (`ContainsFullScreenElementChanged` COM hook, `UserEvent::VideoFullscreenChanged`, chrome visibility & 100% viewport bounds layout, restore on exit/switch/close, `Esc` passthrough)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass with 0 errors.
  - Unit tests verify video fullscreen state resets properly on tab switch and tab close, and `pre_video_f11_fullscreen` restoration logic behaves accurately.
  - Live app verification on an HTML5 `<video>` test page (and/or YouTube embed):
    - Clicking fullscreen on `<video>` hides Top Chrome (`76px` bar disappears), enters borderless fullscreen, and expands the video to 100% of `(0, 0, W, H)`.
    - Pressing `Esc` exits video fullscreen, restores Top Chrome (`76px`), and restores the non-fullscreen window (or keeps `F11` if `F11` was active prior to video fullscreen).
    - Switching or closing a fullscreen tab via shortcut cleanly restores Top Chrome and window bounds.

---

### [x] Task 20: `crates/ai-core` Multi-Provider BYOK Engine (Providers, Base URL Validation, Auto Model Discovery & SSE Streaming)
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Dùng trực tiếp reqwest 0.13 (default-tls, json) + tokio 1 (đã có sẵn trong Cargo.lock, build 100% --offline), hỗ trợ SSE streaming (response.chunk().await)."`
  - `"Hỗ trợ 4 nhà cung cấp + Base URL tự do: 1. Gemini (https://generativelanguage.googleapis.com/v1beta) 2. Claude (https://api.anthropic.com/v1) 3. Agnes (https://api.agnes.ai/v1 — chuẩn OpenAI-compatible, chỉnh tự do Base URL) 4. OpenAI (https://api.openai.com/v1)"`
  - `"Tự động dò Model (Auto Model Discovery): Ngay khi nhập/dán API Key hoặc đổi Base URL (debounce 600ms + nút Dò Model), gọi GET {base_url}/models, lọc/sắp xếp model chat và tự điền dropdown (cho phép nhập tay model nếu proxy không mở /models)."`
  - `"validate_base_url chỉ cho phép https:// hoặc loopback (http://localhost, http://127.0.0.1, http://[::1])."`
- **Description**:
  Create a new workspace crate `crates/ai-core` implementing multi-provider BYOK AI chat completion, SSE streaming, Auto Model Discovery, URL validation, and key masking using `reqwest 0.13` and `tokio 1` (already present in `Cargo.lock` for `--offline` builds):
  1. **Workspace & Crate Setup (`Cargo.toml`, `crates/ai-core/Cargo.toml`)**:
     - Add `"crates/ai-core"` to workspace `members` and add `reqwest = { version = "0.13", default-features = false, features = ["default-tls", "json"] }` + `tokio = { version = "1", features = ["rt-multi-thread", "sync", "time"] }` (matching exact locked features in `Cargo.lock` so `cargo check --offline` succeeds).
  2. **Provider Registry & Security Validation (`crates/ai-core/src/provider.rs`, `security.rs`)**:
     - Define `AiProviderKind`: `Gemini`, `Claude`, `Agnes`, `OpenAi` with default base URLs:
       - `Gemini`: `https://generativelanguage.googleapis.com/v1beta`
       - `Claude`: `https://api.anthropic.com/v1`
       - `Agnes`: `https://api.agnes.ai/v1` (OpenAI-compatible protocol, free-form editable Base URL)
       - `OpenAi`: `https://api.openai.com/v1`
     - Implement `validate_base_url(raw: &str) -> Result<String, AiError>`: normalize trailing slash, strictly allow `https://` URLs or explicit loopback HTTP (`http://localhost`, `http://127.0.0.1`, `http://[::1]` with optional port); reject `http://` non-loopback, `file://`, `javascript:`, credentials-in-URL (`user:pass@host`), and malformed URLs.
     - Implement `mask_api_key(key: &str) -> String`: format as `<prefix>••••<last4>` (e.g. `sk-••••abcd` or `••••abcd` for short keys, returning empty string when empty) so raw keys never leave Rust toward the UI.
  3. **Auto Model Discovery (`crates/ai-core/src/models.rs`)**:
     - Implement `discover_models(client, provider, base_url, api_key) -> Result<Vec<ModelInfo>, AiError>` calling `GET {base_url}/models` with provider-appropriate auth headers (`x-goog-api-key` for Gemini, `x-api-key` + `anthropic-version: 2023-06-01` for Claude, `Authorization: Bearer <key>` for Agnes/OpenAI).
     - Parse OpenAI-compatible `{ data: [{ id, ... }] }`, Anthropic `{ data: [{ id, display_name }] }`, and Gemini `{ models: [{ name, displayName, supportedGenerationMethods }] }` payloads.
     - Filter out non-chat models (embeddings, TTS, whisper, dall-e, moderation, rerank) and sort recommended/chat models deterministically; return clear errors on `401`/`403`/timeout so UI can still allow manual model entry.
  4. **SSE Streaming Client (`crates/ai-core/src/stream.rs`, `client.rs`)**:
     - Implement unified `ChatMessage { role, content }`, `ChatRequest { provider, base_url, api_key, model, messages, max_tokens, temperature }`, and `StreamDelta` (`Token(String)`, `Done`, `Error(String)`).
     - Implement SSE line/event parser consuming `response.chunk().await` cleanly across chunk boundaries for:
       - OpenAI & Agnes (`POST {base_url}/chat/completions`, `stream: true`, `data: {"choices":[{"delta":{"content":"..."}}]}`, `data: [DONE]`)
       - Claude (`POST {base_url}/messages`, `stream: true`, `content_block_delta` / `text_delta` / `message_stop`)
       - Gemini (`POST {base_url}/models/{model}:streamGenerateContent?alt=sse`, `candidates[0].content.parts[0].text`)
     - Support cooperative cancellation via `tokio_util`/watch or `Arc<AtomicBool>` / `CancellationToken`-style channel.
  5. **Unit Tests**:
     - Test `validate_base_url` (HTTPS accepted, localhost/127.0.0.1/[::1] HTTP accepted, remote `http://example.com`, `file://`, embedded credentials rejected).
     - Test `mask_api_key` across normal, short, and empty keys.
     - Test model discovery response parsing & chat-model filtering/sorting for Gemini, Claude, and OpenAI/Agnes JSON payloads.
     - Test SSE chunk boundary splitting and delta extraction for Gemini, Claude, and OpenAI/Agnes streams.
- **Concrete Deliverables & Files to Create/Modify**:
  - `Cargo.toml` (add `"crates/ai-core"` to workspace `members`)
  - `crates/ai-core/Cargo.toml`
  - `crates/ai-core/src/lib.rs`
  - `crates/ai-core/src/provider.rs`
  - `crates/ai-core/src/security.rs`
  - `crates/ai-core/src/models.rs`
  - `crates/ai-core/src/stream.rs`
  - `crates/ai-core/src/client.rs`
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace --offline` and `cargo test -p ai-core --offline` pass with 0 errors/warnings.
  - Unit tests verify:
    - All 4 default provider Base URLs (`Gemini`, `Claude`, `Agnes`, `OpenAI`) and custom Base URL normalization.
    - `validate_base_url` allows `https://` and loopback HTTP (`localhost`, `127.0.0.1`, `[::1]`) and rejects remote `http://`, `file://`, and `user:pass@` URLs.
    - `mask_api_key` never exposes full secret material.
    - Model discovery JSON parsers filter non-chat models and sort chat models for Gemini, Claude, OpenAI/Agnes.
    - SSE parsers assemble fragmented multi-chunk payloads accurately without dropping tokens or panicking on `[DONE]`/keepalive lines.

---

### [x] Task 21: Encrypted BYOK Key Storage (Windows DPAPI) & AI Chat History Tables (`crates/storage`)
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Bảo mật BYOK: Mã hóa API Key bằng Windows DPAPI (CryptProtectData / CryptUnprotectData) trước khi lưu vào SQLite (ai_providers); UI chỉ nhận masked_key (sk-••••abcd)..."`
  - `"AI Chat History tables (ai_providers, ai_conversations, ai_messages, active_ai_provider setting, masked-only UI getters, unit tests)."`
- **Description**:
  Extend `crates/storage` with Windows DPAPI encryption for BYOK API keys and SQLite schema/CRUD for AI provider configs, conversations, messages, and active provider selection:
  1. **Windows DPAPI Encryption (`crates/storage/Cargo.toml`, `crates/storage/src/crypto.rs`)**:
     - On `cfg(target_os = "windows")`, add `windows` (`0.61`) with `Win32_Security_Cryptography` and `Win32_Foundation` (`LocalFree`).
     - Implement `encrypt_secret(plaintext: &str) -> Result<Vec<u8>, StorageError>` using `CryptProtectData` (`CRYPTPROTECT_UI_FORBIDDEN`) and `decrypt_secret(ciphertext: &[u8]) -> Result<String, StorageError>` using `CryptUnprotectData`, freeing the Windows-allocated `pbData` buffer safely via `LocalFree`.
     - Provide a clean non-Windows fallback stub (if compiled off-Windows) or explicit platform error while keeping Windows DPAPI tested natively.
  2. **SQLite Schema Extensions (`crates/storage/src/lib.rs`, `models.rs`)**:
     - Add tables via `CREATE TABLE IF NOT EXISTS`:
       - `ai_providers` (`id TEXT PRIMARY KEY`, `base_url TEXT NOT NULL`, `api_key_encrypted BLOB NOT NULL`, `model TEXT NOT NULL`, `updated_at INTEGER NOT NULL`)
       - `ai_conversations` (`id TEXT PRIMARY KEY`, `title TEXT NOT NULL`, `provider TEXT NOT NULL`, `model TEXT NOT NULL`, `created_at INTEGER NOT NULL`, `updated_at INTEGER NOT NULL`)
       - `ai_messages` (`id INTEGER PRIMARY KEY AUTOINCREMENT`, `conversation_id TEXT NOT NULL REFERENCES ai_conversations(id) ON DELETE CASCADE`, `role TEXT NOT NULL`, `content TEXT NOT NULL`, `created_at INTEGER NOT NULL`)
     - Add `active_ai_provider: String` (default `"gemini"`, validated against `"gemini" | "claude" | "agnes" | "openai"`) to `BrowserSettings` in `models.rs` and persist in `settings`.
     - Ensure `PRAGMA foreign_keys = ON` is enabled on SQLite connections so deleting a conversation cascades to `ai_messages`.
  3. **Masked-Only UI Getters vs. Backend-Only Decryption (`crates/storage/src/lib.rs`, `models.rs`)**:
     - Define `AiProviderPublicConfig { id, base_url, masked_key, has_key, model, updated_at }` (contains **no** plaintext or raw ciphertext key) for all UI-facing queries (`list_ai_providers_public()`, `get_ai_provider_public(id)`).
     - Define `get_ai_provider_secret(id)` / `upsert_ai_provider(...)` strictly for backend Rust callers (`browser-app` -> `ai-core`), encrypting via `crypto::encrypt_secret` before SQLite `INSERT/UPDATE` and decrypting via `crypto::decrypt_secret` only when executing an AI request or Auto Model Discovery.
     - Implement conversation/message CRUD: `create_ai_conversation`, `list_ai_conversations`, `get_ai_messages`, `append_ai_message`, `update_ai_conversation_title`, `delete_ai_conversation`.
  4. **Unit Tests**:
     - Test DPAPI `encrypt_secret` -> `decrypt_secret` round-trip, empty secret handling, and corrupted ciphertext rejection.
     - Test that raw plaintext API key does **not** appear in SQLite `ai_providers.api_key_encrypted` bytes or in `AiProviderPublicConfig` (`masked_key` only).
     - Test `ai_conversations` + `ai_messages` CRUD, cascade delete, and `active_ai_provider` persistence + invalid value fallback.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/storage/Cargo.toml` (add Windows DPAPI `windows` dependency under `[target.'cfg(target_os = "windows")'.dependencies]`)
  - `crates/storage/src/crypto.rs` (new DPAPI `CryptProtectData` / `CryptUnprotectData` module + unit tests)
  - `crates/storage/src/models.rs` (`AiProviderPublicConfig`, `AiConversation`, `AiMessage`, `active_ai_provider` in `BrowserSettings`)
  - `crates/storage/src/lib.rs` (schema creation, `PRAGMA foreign_keys = ON`, provider/conversation/message CRUD + unit tests)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test -p storage` pass with 0 warnings/errors.
  - Unit tests explicitly verify:
    - DPAPI encrypt/decrypt round-trips a sample API key and rejects tampered bytes.
    - Stored `BLOB` in SQLite is opaque ciphertext (not equal to plaintext key) and UI struct `AiProviderPublicConfig` contains only `masked_key` (`sk-••••abcd`).
    - Conversation creation, message append, ordered message retrieval, cascade deletion, and `active_ai_provider` persistence all pass.

---

### [x] Task 22: AI Chat & AI Search Wiring + `#panel-ai` UI (Omnibox Triggers, Streaming, Page Context, Safe Markdown & Incognito Isolation)
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"AI Search: Gõ ? <câu hỏi> hoặc @ai <câu hỏi> trên Omnibox, hoặc bấm nút Ask AI ngay trong Omnibox."`
  - `"AI Chat Panel (#panel-ai, Ctrl+Shift+A): Multi-turn streaming chat, nhiều cuộc trò chuyện, tóm tắt / hỏi theo nội dung trang đang mở (giới hạn 12,000 ký tự), Safe Markdown renderer (chỉ dùng DOM API + .textContent, 0 innerHTML), nút Copy code/phản hồi, cách ly Incognito hoàn toàn trong RAM."`
  - `"ContentIpcMessage không bao giờ chạm tới AI IPC/API Key."`
- **Description**:
  Wire `ai-core` and `storage` into `browser-app` and build the `#panel-ai` drawer and Omnibox AI Search UX in Top Chrome:
  1. **Privileged AI IPC & Shortcut Routing (`crates/browser-app/src/ipc.rs`, `main.rs`)**:
     - Add `ShortcutActionId::ToggleAiPanel` bound to `Ctrl+Shift+A`.
     - Add privileged `IpcCommand` variants (handled **only** on `chrome_webview`, explicitly rejected if ever sent to `ContentIpcMessage`):
       - `AiSendMessage { conversation_id: Option<String>, prompt: String, include_page_context: bool }`
       - `AiStopStream`
       - `AiListConversations`, `AiSelectConversation { id }`, `AiNewConversation`, `AiDeleteConversation { id }`
     - Add `IpcEvent` variants emitted to `chrome_webview`:
       - `AiConversationsUpdated`, `AiMessagesLoaded`, `AiStreamChunk { conversation_id, delta }`, `AiStreamDone { conversation_id }`, `AiStreamError { conversation_id, error }`, `AiPanelOpened { prefill: Option<String> }`
  2. **Backend AI Runtime, Page Context & Incognito Isolation (`crates/browser-app/src/ai_manager.rs`, `main.rs`)**:
     - Create `ai_manager.rs` holding a `tokio::runtime::Runtime` (for `ai-core` async streaming), active stream cancellation handle, and in-memory Incognito conversation/message store (`HashMap<WindowId, Vec<...>>`).
     - When `include_page_context == true`, extract visible `document.body.innerText` + `document.title` + URL from the active Content WebView via `evaluate_script` (through an internal one-shot response channel, keeping `ContentIpcMessage` isolated from AI secrets), sanitize/truncate to a strict **12,000-character** limit, and prepend as bounded context to the user prompt.
     - For normal windows, persist conversations and messages in SQLite (`ai_conversations`, `ai_messages`); for Incognito windows, keep all conversations/messages strictly in RAM (never writing to SQLite).
     - Stream tokens back via `EventLoopProxy` -> `IpcEvent::AiStreamChunk` so Top Chrome updates live.
  3. **Omnibox AI Search Triggers (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add `#btn-omnibox-ai` (**Ask AI**) button inside `#omnibox-form`.
     - In Omnibox submit handling:
       - If input starts with `? ` or `@ai ` (case-insensitive), strip the prefix, open `#panel-ai`, and immediately start an AI Search turn with the query.
       - Clicking `#btn-omnibox-ai` uses current Omnibox text (if non-empty and not just the current URL) as the AI query or opens `#panel-ai` ready for Page Context summary/Q&A.
  4. **`#panel-ai` Drawer UI & Safe Markdown Renderer (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add toolbar toggle button for AI Chat (`Ctrl+Shift+A`) and `#panel-ai` drawer panel with:
       - Conversation selector / list + **New Chat** + **Delete Chat** buttons.
       - Active provider/model badge (clicking opens AI Settings section) and **Include Page Context** toggle (`Tóm tắt / Hỏi về trang này`).
       - Scrollable message thread + **Stop** button during streaming + **Copy response** button on assistant messages.
       - Input textarea (`Enter` to send, `Shift+Enter` for newline) + **Send** button.
     - Implement a **Safe Markdown DOM Renderer** (`renderSafeMarkdown(container, text)`) using **zero `innerHTML`** (exclusively `document.createElement` + `.textContent`):
       - Support headings (`#`–`###`), paragraphs, bullet/ordered lists, bold/italic/inline code, safe links (only `http://` / `https://` rendered as clickable actions), and fenced code blocks (` ``` `) with a per-block **Copy** button.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/Cargo.toml` (add `ai-core` dependency)
  - `crates/browser-app/src/ai_manager.rs` (new module: Tokio runtime, streaming orchestration, 12,000-char page context cap, Incognito in-memory conversation isolation)
  - `crates/browser-app/src/ipc.rs` (`Ctrl+Shift+A` shortcut, AI chat IPC commands/events, `ContentIpcMessage` rejection test coverage)
  - `crates/browser-app/src/main.rs` (wire `ai_manager`, `Ctrl+Shift+A`, page context extraction, `IpcEvent` dispatch)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (`#btn-omnibox-ai`, `? `/ `@ai ` Omnibox routing, `#panel-ai` multi-turn chat UI, Safe Markdown DOM renderer with 0 `innerHTML`)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass with 0 errors.
  - Unit tests verify:
    - Page context truncation strictly enforces `<= 12_000` characters (including multi-byte UTF-8 safety).
    - `ContentIpcMessage` rejects all AI IPC command payloads.
    - Incognito AI conversations stay in memory and write zero rows to SQLite `ai_conversations` / `ai_messages`.
  - Static check verifies zero `innerHTML` usage in `#panel-ai` / Safe Markdown renderer (`app.js`).
  - Live app verification:
    - `Ctrl+Shift+A` toggles `#panel-ai`.
    - Typing `? what is rust` or `@ai summarize` or clicking `#btn-omnibox-ai` opens `#panel-ai` and submits the query.
    - Streaming tokens render incrementally via Safe Markdown (headings, lists, code blocks with Copy button, XSS payload `<img src=x onerror=alert(1)>` rendered harmlessly as literal text).
    - Toggle **Include Page Context** on a long page and verify summary works; verify Incognito window AI chats do not appear in normal window history or SQLite.

---

### [x] Task 23: BYOK AI Settings UI (Auto Model Discovery + Custom Base URL) & Security Audit Regression Tests
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Tự động dò Model (Auto Model Discovery): Ngay khi nhập/dán API Key hoặc đổi Base URL (debounce 600ms + nút Dò Model), gọi GET {base_url}/models, lọc/sắp xếp model chat và tự điền dropdown (cho phép nhập tay model nếu proxy không mở /models)."`
  - `"Hỗ trợ 4 nhà cung cấp + Base URL tự do: Gemini, Claude, Agnes, OpenAI"`
  - `"UI chỉ nhận masked_key (sk-••••abcd); validate_base_url chỉ cho phép https:// hoặc loopback (http://localhost, http://127.0.0.1, http://[::1]); ContentIpcMessage không bao giờ chạm tới AI IPC/API Key."`
  - `"Giao diện cấu hình BYOK AI Settings (Auto Model Discovery + Custom Base URL) + Rà soát bảo mật."`
- **Description**:
  Build the BYOK AI provider configuration section inside `#panel-settings` (and link it cleanly from `#panel-ai`), connect Auto Model Discovery + DPAPI persistence via IPC, and run a comprehensive security regression pass across all v4 surfaces:
  1. **Settings IPC Commands & Events (`crates/browser-app/src/ipc.rs`, `main.rs`, `ai_manager.rs`)**:
     - Add privileged `IpcCommand` variants:
       - `AiGetProvidersState` -> returns `active_ai_provider` + `Vec<AiProviderPublicConfig>` (containing **only** `masked_key`, `has_key`, `base_url`, `model`, never plaintext API key).
       - `AiSaveProviderConfig { provider, base_url, api_key: Option<String>, model, set_active: bool }` -> validates `base_url` via `ai_core::validate_base_url`, preserves existing DPAPI key when `api_key` is `None`/empty-unchanged (or clears when explicitly requested via `AiClearProviderKey`), encrypts new key via DPAPI, and persists to SQLite.
       - `AiClearProviderKey { provider }` -> removes stored encrypted key for that provider.
       - `AiDiscoverModels { provider, base_url, api_key: Option<String> }` -> uses provided candidate key (from unsaved input) or existing DPAPI-decrypted key from `storage` to call `ai_core::discover_models`, returning `IpcEvent::AiModelsDiscovered { provider, models, error }`.
  2. **BYOK AI Settings UI (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add an **AI Assistant (BYOK)** section inside `#panel-settings` containing:
       - **Provider** selector (`Gemini`, `Claude`, `Agnes`, `OpenAI`) updating `active_ai_provider`.
       - Editable **Base URL** text input prefilled with the selected provider's default URL + **Reset Default** button (`Khôi phục mặc định`) + inline validation error banner if `validate_base_url` fails.
       - **API Key** `<input type="password">` showing placeholder/badge with `masked_key` (e.g. `Saved: sk-••••abcd`) when already stored + **Clear Key** button.
       - **600ms debounced Auto Model Discovery**: typing/pasting in the API Key field or editing Base URL triggers `AiDiscoverModels` after `600ms` (when a key is entered or already saved), plus a manual **Dò Model / Refresh** button with loading spinner/status indicator.
       - **Model** `<select>` dropdown populated with discovered chat models + **Custom Model** fallback text input (automatically available/toggleable when `/models` returns empty or fails on custom proxies).
       - **Save AI Config** button (or auto-save on valid change) persisting settings and updating the active provider/model badge in `#panel-ai`.
  3. **Security Audit & Regression Suite (`crates/ai-core`, `crates/storage`, `crates/browser-app`)**:
     - Verify `ContentIpcMessage` rejects every new AI command (`AiSendMessage`, `AiSaveProviderConfig`, `AiDiscoverModels`, `AiGetProvidersState`, `AiClearProviderKey`).
     - Verify no IPC response/event (`IpcEvent`, `BrowserStatePayload`, `AiProviderPublicConfig`) ever serializes a plaintext API key back to `chrome_webview` or Content WebViews.
     - Verify `validate_base_url` blocks SSRF-prone schemes (`file://`, `ftp://`, `javascript:`), non-loopback plain `http://`, and embedded credentials (`https://user:pass@...`), while permitting `https://` and loopback (`http://localhost`, `http://127.0.0.1`, `http://[::1]`).
     - Verify `Esc` passthrough during HTML5 video fullscreen does not interfere with normal `Esc` handling (closing drawers/find bar) when not in video fullscreen.
     - Verify Incognito AI chat isolation and Safe Markdown zero-`innerHTML` rendering.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/ipc.rs` (AI Settings & Model Discovery `IpcCommand`/`IpcEvent` variants + `ContentIpcMessage` security regression tests)
  - `crates/browser-app/src/ai_manager.rs` & `crates/browser-app/src/main.rs` (provider config save/load, masked-only state emission, `AiDiscoverModels` async handler)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (`#panel-settings` BYOK AI Settings section: provider select, editable Base URL + Reset Default, password API Key + Clear, 600ms debounced Auto Model Discovery + Refresh button, Model dropdown + custom model fallback)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace --offline` and `cargo test --workspace --offline` pass 100% with 0 failures.
  - Security regression unit tests pass for:
    - `ContentIpcMessage` rejecting all AI IPC commands.
    - DPAPI key encryption round-trip and `AiProviderPublicConfig` masking (never serializing plaintext key).
    - `validate_base_url` blocking non-loopback `http://`, `file://`, and URL credentials while allowing `https://` and loopback.
    - Page context `12,000`-char cap and Incognito in-memory isolation.
  - Live app verification:
    - Open `#panel-settings`, switch between `Gemini`, `Claude`, `Agnes`, and `OpenAI`, verify default Base URLs update and **Reset Default** restores them.
    - Enter an invalid Base URL (e.g., `http://example.com/v1`) -> verify rejection with inline error; enter `http://127.0.0.1:11434/v1` or `https://...` -> accepted.
    - Paste/type an API Key -> verify `600ms` debounce triggers Auto Model Discovery (`Dò Model` button also works), and custom model fallback input works when `/models` is unavailable.
    - Save config, restart BrowserRust, reopen `#panel-settings` -> verify provider, Base URL, model, and `masked_key` persist via DPAPI + SQLite without ever displaying the raw key in the UI.

---

## Quality & Verification Gates
- [ ] Every task (Tasks 19–23) passes `cargo check --workspace --offline` and relevant `cargo test` suites.
- [ ] Every task is verified with real execution evidence (test output, logs, or screenshots) by `agency-evidence-collector` before moving to the next task.
- [ ] No background daemon processes left running after QA checks.
- [ ] BYOK API keys are encrypted at rest with Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`), never returned in plaintext over IPC, and never accessible from `ContentIpcMessage`.
- [ ] Safe Markdown renderer in `#panel-ai` uses zero `innerHTML` (DOM API + `.textContent` only) and Incognito AI chats never touch SQLite.
- [ ] Phase 4 verification (`agency-performance-benchmarker` & `agency-reality-checker`) measures v4 binary size, startup time, RAM usage, and end-to-end feature correctness before final sign-off.
