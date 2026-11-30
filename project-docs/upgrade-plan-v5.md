# Kế hoạch Nâng cấp BrowserRust v5: Anti-Detect Profiles, Google Sync & Giao diện Hiện đại

- **Cơ sở hiện tại:** BrowserRust v4 + baseline `coccoc-import` (135/135 workspace tests pass, `cargo test --workspace --offline`).
- **Quy trình thực hiện:** `/agency-agents-orchestrator` (PM → ArchitectUX → [Dev ↔ EvidenceQA từng task] → Reality Checker).
- **Trạng thái:** **HOÀN THÀNH** (189/189 workspace tests pass)

## Quyết định đã được duyệt
1. **Lõi trình duyệt:** Chỉ dùng **WebView2** (`wry 0.53` + `tao 0.34` + `webview2-com 0.38`) cho v5 — nhẹ, ổn định, triển khai nhanh.
2. **Nơi lưu đồng bộ:** **Google Drive `appDataFolder`** với mã hóa đầu-cuối (E2E: PBKDF2-HMAC-SHA256 + ChaCha20-Poly1305 qua `ring`), không cần server riêng.
3. **Google OAuth Client ID:** Cho phép cấu hình trực tiếp trong **Settings → Google Sync** (Desktop app OAuth 2.0 + PKCE + loopback `127.0.0.1` qua trình duyệt mặc định của hệ thống).
4. **Kiểu tab:** **Mặc định Tab Dọc (Vertical Tabs)** kiểu Arc/Zen, có tùy chọn chuyển sang **Tab Ngang (Horizontal Tabs)** trong Settings.
5. **Tích hợp baseline (Phương án A):** Giữ nguyên `crates/coccoc-import` làm nền cho Task 33 (import bookmark & history từ Chrome/Edge/CocCoc/Takeout). Tính năng import/export cookie chỉ thuộc quản lý profile anti-detect (Task 28), không đụng tới nguồn CocCoc.

---

## Kiến trúc tổng thể (5 Giai đoạn, Task 24–36)

### Giai đoạn A — Nền tảng Profile, Fingerprint & Proxy
- **Task 24 (`crates/storage`):** Thêm các bảng `profiles`, `profile_groups`, `proxies`, `profile_fingerprints`, `sync_state`, `sync_tombstones`; migration thêm `profile_id` vào `history`, `bookmarks`, `session_tabs`; tự động di chuyển dữ liệu cũ vào profile `"Default"`.
- **Task 25 (`crates/fingerprint-core`):** Sinh fingerprint nhất quán theo seed cố định (`u64`), bộ mẫu thiết bị Windows/Chrome thật, validator kiểm tra mâu thuẫn (OS ↔ GPU ↔ CPU/RAM ↔ Screen ↔ UA ↔ Client Hints), và bộ sinh script chống lộ prototype (`Function.prototype.toString`).
- **Task 26 (`crates/browser-app`):** Lớp áp dụng fingerprint 2 tầng:
  - Tầng CDP (`CallDevToolsProtocolMethod`): `Emulation.setUserAgentOverride` (kèm `userAgentMetadata`), `setTimezoneOverride`, `setLocaleOverride`, `setGeolocationOverride`, `setHardwareConcurrencyOverride`.
  - Tầng init script (`AddScriptToExecuteOnDocumentCreated`): nhiễu Canvas/WebGL/Audio/ClientRects theo seed, WebGL vendor/renderer, `deviceMemory`, screen, chống rò rỉ WebRTC (`--force-webrtc-ip-handling-policy`).
- **Task 27 (`crates/proxy-core`):** Quản lý HTTP/HTTPS/SOCKS5 (có/không auth), bộ chuyển tiếp proxy local `127.0.0.1:<ephemeral_port>` để WebView2 chạy SOCKS5 có auth, kiểm tra proxy (IP, quốc gia, múi giờ, độ trễ), tự đồng bộ timezone/geo theo IP proxy.
- **Task 28 (`crates/browser-app`):** Profile Launcher đa cửa sổ — mỗi profile có thư mục WebView2 riêng (`%LOCALAPPDATA%\BrowserRust\Profiles\<uuid>`), file lock chống mở trùng, badge màu riêng, và Import/Export Cookie (JSON & Netscape) cho profile anti-detect.

### Giai đoạn B — Profile Manager UI & Sao lưu
- **Task 29 (`ui/chrome` + IPC):** Màn hình quản lý Profile (nhóm, tag, tìm kiếm, tạo hàng loạt, chạy/dừng nhiều profile, gán proxy, ghi chú, trình chỉnh sửa fingerprint, nhân bản profile).
- **Task 30 (`crates/storage` + `browser-app`):** Sao lưu/khôi phục profile dạng gói `.brprofile` mã hóa (metadata + fingerprint + proxy + cookie export).

### Giai đoạn C — Đăng nhập Google & Đồng bộ Lịch sử
- **Task 31 (`crates/sync-core` + `browser-app`):** OAuth 2.0 Desktop (PKCE + loopback server `127.0.0.1` + mở trình duyệt hệ thống); lưu refresh token mã hóa DPAPI; hiển thị chip tài khoản (avatar, email, trạng thái sync) và ô nhập Google Client ID trong Settings.
- **Task 32 (`crates/sync-core`):** Đồng bộ mã hóa E2E lên Google Drive `appDataFolder` cho `history`, `bookmarks`, `settings`, metadata profile (không gồm cookie); cơ chế LWW + tombstone + hàng đợi offline.
- **Task 33 (`crates/coccoc-import` + `browser-app`):** Mở rộng `coccoc-import` hỗ trợ Chrome, Edge, CocCoc local và Google Takeout (`BrowserHistory.json`), nối vào UI Settings để import không trùng lặp vào profile đang chọn.

### Giai đoạn D — Thiết kế lại Giao diện Hiện đại
- **Task 34 (`ui/chrome`):** Áp dụng bộ skill đã cài (`frontend-design`, `web-design-guidelines`, `emil-design-eng`, `design-system`):
  - Design tokens thống nhất (Dark/Light, glass/mica surface, micro-interaction 60fps).
  - **Vertical Tabs mặc định** (thu gọn/mở rộng) + toggle chuyển sang Horizontal Tabs trong Settings.
  - **Command Palette (`Ctrl+K`)**: tìm tab, lịch sử, bookmark, lệnh trình duyệt, chuyển profile.
  - **Split View**: chia đôi 2 tab cạnh nhau trong cùng cửa sổ.
  - **Workspaces & Profile Accent**: viền màu nhận diện theo profile.

### Giai đoạn E — Local API, CDP & Kiểm thử Toàn diện
- **Task 35 (`crates/browser-app`):** Local REST API (`axum` trên `127.0.0.1`, bảo vệ bằng Bearer token DPAPI): liệt kê/tạo/start/stop profile, mở `--remote-debugging-port` và trả về `ws://` CDP URL cho Playwright/Puppeteer.
- **Task 36 (QA & Security Audit):** Bộ kiểm tra fingerprint/leak, rà soát bảo mật (DPAPI, cô lập IPC, không rò token/cookie, offline build), toàn bộ unit & integration tests.
