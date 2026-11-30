# Kế hoạch Nâng cấp BrowserRust v4: HTML5 Video Fullscreen & BYOK AI (Search + Chat)

- **Cơ sở hiện tại:** BrowserRust v3 (đã hoàn thành v1–v3, 87/87 tests pass, bản release `15.87 MB`).
- **Quy trình thực hiện:** `/agency-agents-orchestrator` (4 Phase, kiểm soát Dev ↔ QA từng task).
- **Trạng thái:** **ĐANG TRIỂN KHAI**

---

## 1. Kiến trúc Tính năng Nâng cấp (v4)

### A. Chế độ Full màn hình khi xem Video (HTML5 Fullscreen)
- Hook WebView2 native `ICoreWebView2::add_ContainsFullScreenElementChanged` (`webview2-com 0.38.2`) trên mỗi Content WebView.
- Khi bấm Fullscreen trên video (YouTube, Facebook, HTML5 `<video>`):
  - Bật `Fullscreen::Borderless(None)` cho cửa sổ `tao`.
  - Ẩn Top Chrome (`chrome_webview.set_visible(false)`) và mở rộng Content WebView phủ trọn `100%` viewport `(0, 0, W, H)`.
  - Khi bấm `Esc` hoặc thoát fullscreen trên video (`ContainsFullScreenElementChanged` -> `false`), khôi phục Top Chrome (`76px`) và thoát fullscreen nếu trước đó không ở `F11`.
  - Khi đang ở video fullscreen, không chặn phím `Esc` tại native accelerator handler để WebView2 tự thoát mượt mà.

### B. Hệ thống AI BYOK đa nhà cung cấp (`crates/ai-core`)
- Dùng trực tiếp `reqwest 0.13` (`default-tls`, `json`) + `tokio 1` (đã có sẵn trong `Cargo.lock`, build 100% `--offline`), hỗ trợ SSE streaming (`response.chunk().await`).
- Hỗ trợ 4 nhà cung cấp + Base URL tự do:
  1. **Gemini** (`https://generativelanguage.googleapis.com/v1beta`)
  2. **Claude** (`https://api.anthropic.com/v1`)
  3. **Agnes** (`https://api.agnes.ai/v1` — chuẩn OpenAI-compatible, chỉnh tự do Base URL)
  4. **OpenAI** (`https://api.openai.com/v1`)
- **Tự động dò Model (`Auto Model Discovery`):** Ngay khi nhập/dán API Key hoặc đổi Base URL (debounce `600ms` + nút `Dò Model`), gọi `GET {base_url}/models`, lọc/sắp xếp model chat và tự điền dropdown (cho phép nhập tay model nếu proxy không mở `/models`).
- **Bảo mật BYOK:** Mã hóa API Key bằng **Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`)** trước khi lưu vào SQLite (`ai_providers`); UI chỉ nhận `masked_key` (`sk-••••abcd`); `validate_base_url` chỉ cho phép `https://` hoặc loopback (`http://localhost`, `http://127.0.0.1`, `http://[::1]`); `ContentIpcMessage` không bao giờ chạm tới AI IPC/API Key.

### C. Tìm kiếm bằng AI (`AI Search`) & Chat với AI (`AI Chat`)
- **AI Search:** Gõ `? <câu hỏi>` hoặc `@ai <câu hỏi>` trên Omnibox, hoặc bấm nút **Ask AI** ngay trong Omnibox.
- **AI Chat Panel (`#panel-ai`, `Ctrl+Shift+A`):** Multi-turn streaming chat, nhiều cuộc trò chuyện, tóm tắt / hỏi theo nội dung trang đang mở (giới hạn 12,000 ký tự), Safe Markdown renderer (chỉ dùng DOM API + `.textContent`, 0 `innerHTML`), nút Copy code/phản hồi, cách ly Incognito hoàn toàn trong RAM.

---

## 2. Lộ trình Task (Tasks 19–23)
1. **Task 19 (`agency-backend-architect`):** HTML5 Video Fullscreen (`ContainsFullScreenElementChanged`, ẩn Top Chrome, 100% viewport, `Esc` passthrough).
2. **Task 20 (`agency-backend-architect`):** Crate `crates/ai-core` (Gemini, Claude, Agnes, OpenAI + Base URL tự do + Auto Model Discovery + SSE Streaming).
3. **Task 21 (`agency-backend-architect`):** `crates/storage` mở rộng — Windows DPAPI encryption cho BYOK keys + bảng `ai_providers`, `ai_conversations`, `ai_messages`.
4. **Task 22 (`agency-backend-architect` + `agency-frontend-developer`):** Luồng AI Chat + AI Search (`?`/`@ai`, Ask AI button, `#panel-ai`, Safe Markdown renderer, Page Context, Incognito RAM isolation).
5. **Task 23 (`agency-backend-architect` + `agency-frontend-developer`):** Giao diện cấu hình BYOK AI Settings (Auto Model Discovery + Custom Base URL) + Rà soát bảo mật.
