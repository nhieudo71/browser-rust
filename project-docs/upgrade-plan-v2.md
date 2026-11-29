# Kế hoạch Nâng cấp BrowserRust v2 (Chrome Parity: Shortcuts, Features & Extensions)

- **Cơ sở hiện tại:** BrowserRust v1 MVP (`tao` + `wry` WebView2 + `adblock-core` + `rusqlite`, binary `5.67 MB`, commit `2c4015c`).
- **Quy trình thực hiện:** `/agency-agents-orchestrator` (4 Phase, kiểm soát Dev ↔ QA từng task).
- **Trạng thái:** **CHỜ DUYỆT KẾ HOẠCH** (chưa chỉnh sửa code).

---

## 1. Đánh giá Khả thi Kỹ thuật & Phương án Extension

### A. Phím tắt chuẩn Chrome — Khả thi 100% trên `tao` + `wry`
- **Thách thức kỹ thuật:** Khi Content WebView đang focus, WebView2 sẽ nhận sự kiện bàn phím trước Top Chrome UI.
- **Giải pháp:** Bắt phím tắt đồng bộ ở 2 tầng:
  1. `ui/chrome/app.js` (khi Top Chrome đang focus).
  2. Inject `initialization_script` nhẹ vào mọi Content WebView để bắt tổ hợp phím Chrome (`Ctrl+...`, `Alt+...`, `F5`, `F11`, `F12`) và gửi `IpcCommand::ShortcutAction` về Rust Core.
- **Danh sách phím tắt Chrome sẽ hỗ trợ:**
  - **Tabs:** `Ctrl+T` (Tab mới), `Ctrl+W` / `Ctrl+F4` (Đóng tab), `Ctrl+Shift+T` (Mở lại tab vừa đóng), `Ctrl+Tab` / `Ctrl+Shift+Tab` (Chuyển tab kế/trước), `Ctrl+1..8` (Chọn tab 1–8), `Ctrl+9` (Tab cuối).
  - **Điều hướng & Trang:** `Ctrl+L` / `Alt+D` (Focus Omnibox), `Alt+Left` / `Alt+Right` (Back/Forward), `Ctrl+R` / `F5` (Reload), `Ctrl+Shift+R` (Hard Reload bỏ cache), `Esc` (Dừng tải / đóng popup), `F11` (Fullscreen).
  - **Công cụ & Tiện ích:** `Ctrl+D` (Lưu Bookmark), `Ctrl+H` (Mở History), `Ctrl+J` (Mở Downloads), `Ctrl+F` (Tìm trong trang), `Ctrl++` / `Ctrl+-` / `Ctrl+0` (Zoom In/Out/Reset), `F12` / `Ctrl+Shift+I` (Mở DevTools), `Ctrl+Shift+N` (Cửa sổ Ẩn danh).

### B. Tính năng tương tự Chrome — Khả thi 100% trên `tao` + `wry`
1. **Reopen Closed Tab (`Ctrl+Shift+T`)**: Lưu stack các tab đã đóng (`url`, `title`) trong `TabManager`.
2. **Zoom Controls (`Ctrl++/- /0`)**: Điều chỉnh `ICoreWebView2Controller::SetZoomFactor` theo từng tab + hiển thị huy hiệu `%` trên Omnibox khi khác `100%`.
3. **Find in Page (`Ctrl+F`)**: Thanh tìm kiếm nổi (Next / Prev / Match count / Esc để đóng).
4. **Download Manager (`Ctrl+J`)**: Hook sự kiện WebView2 `DownloadStarting` (`ICoreWebView2DownloadOperation`), theo dõi tiến độ tải xuống, lưu lịch sử vào SQLite bảng `downloads`, hiển thị Drawer Downloads (mở file / mở thư mục).
5. **DevTools (`F12` / `Ctrl+Shift+I`)**: Gọi `webview.open_devtools()` tích hợp sẵn của WebView2.
6. **Mute Tab & Pin Tab**: Chuột phải hoặc nút trên tab để tắt tiếng (`ICoreWebView2::SetIsMuted`) và ghim tab (thu gọn chiều rộng, không đóng nhầm).
7. **Incognito / Private Window (`Ctrl+Shift+N`)**: Cửa sổ mới dùng WebView2 InPrivate mode (`IsInPrivateModeEnabled(true)`), tách biệt cookie/cache và không ghi History vào SQLite.
8. **Full EasyList/EasyPrivacy Updater**: Tùy chọn tải/cập nhật bộ lọc EasyList đầy đủ trong Settings thay vì chỉ 73 rule mặc định.

### C. Cài đặt Extension của Chrome — Điểm cần chốt phương án
> [!IMPORTANT]
> **Giới hạn thực tế của WebView2 (`wry`):** Engine WebView2 không hỗ trợ cài đặt trực tiếp file `.crx` từ Chrome Web Store hay toàn bộ API `chrome.*` (như `chrome.webRequest`, Manifest V3 Service Worker đầy đủ).

Có **2 phương án** để bạn chọn trước khi triển khai:

| Tiêu chí | Phương án E1 (Khuyên dùng): Giữ `wry` nhẹ + **Unpacked MV3 Subset & Userscript Engine** | Phương án E2: Chuyển lõi sang **CEF (`cef-rs`)** |
| :--- | :--- | :--- |
| **Kích thước & RAM** | Giữ nguyên độ nhẹ **~6–8 MB** binary, RAM thấp | Bộ cài tăng lên **>150–200 MB**, RAM cao tương đương Chromium |
| **Khả năng cài Extension** | Cài được **Userscripts (`.user.js`)** và **Chrome Extension giải nén (Unpacked Manifest V3)** sử dụng `content_scripts` (JS/CSS), `matches`, `storage.local`, popup UI | Hỗ trợ nhiều Chrome Extension API hơn (nhưng vẫn cần tự code rất nhiều phần vỏ extension host bằng C++/Rust) |
| **Thời gian triển khai** | Nhanh, kế thừa 100% code v1 vừa xây | Phải đập đi viết lại toàn bộ `browser-app` và `adblock_interceptor` |

---

## 2. Phân công Agency Agents (v2)

| Agency Agent | Nhiệm vụ cụ thể trong bản nâng cấp v2 |
| :--- | :--- |
| `agency-agents-orchestrator` | Điều phối 4 Phase nâng cấp, giữ nguyên Quality Gate Dev ↔ QA từng task (tối đa 3 lần retry). |
| `agency-senior-project-manager` | Chuyển spec v2 thành `project-tasks/browser-v2-tasklist.md` sau khi bạn duyệt kế hoạch và chọn E1/E2. |
| `agency-ux-architect` | Thiết kế `project-docs/browser-v2-architecture.md`: hệ thống phím tắt global/content, UI Find bar, Downloads drawer, Extension Manager drawer, Tab context menu (Pin/Mute), và schema bảng `downloads` + `extensions` trong SQLite. |
| `agency-backend-architect` | 1. **Shortcuts & Tab UX**: Closed-tab stack (`Ctrl+Shift+T`), `Ctrl+1..9`, `Ctrl+Tab`, `F11` Fullscreen, `F12` DevTools.<br>2. **WebView2 Native APIs**: Zoom (`SetZoomFactor`), Mute (`SetIsMuted`), Download Manager (`DownloadStarting`), InPrivate Window (`Ctrl+Shift+N`).<br>3. **Extension Engine (`crates/extensions`)**: Parse `manifest.json` (MV3 content scripts) & `.user.js`, lưu danh sách extension vào SQLite, inject script/CSS theo URL pattern, cấp `browser.storage.local` IPC.<br>4. **Filter Updater**: Tải/nạp EasyList đầy đủ cho `adblock-core`. |
| `agency-frontend-developer` | 1. Bắt & chuẩn hóa phím tắt Chrome trong `ui/chrome/app.js`.<br>2. Xây dựng **Find-in-Page bar**, **Downloads drawer** (tiến độ %, nút mở file/thư mục), **Extensions drawer** (cài từ thư mục / file `.user.js`, bật/tắt, gỡ bỏ), **Tab Pin/Mute UI** và **Zoom indicator**. |
| `agency-evidence-collector` | Kiểm thử từng task: unit tests (`cargo test --workspace`), test chạy app thật, kiểm tra các phím tắt, tải file thử, cài thử extension mẫu và thu thập bằng chứng PASS/FAIL. |
| `agency-performance-benchmarker` | Đo lại binary size, cold start, RAM sau khi thêm v2 để đảm bảo vẫn giữ tiêu chí nhanh nhẹ. |
| `agency-reality-checker` | Nghiệm thu tổng thể v2 (kiểm thử end-to-end toàn bộ tính năng Chrome parity). |

---

## 3. Lộ trình Task dự kiến (Phase 3)

1. **Task 8 (`agency-backend-architect` + `agency-frontend-developer`)**: Hệ thống Phím tắt chuẩn Chrome (2 tầng Chrome + Content WebView) & `DevTools` (`F12`), `Fullscreen` (`F11`), `Reopen Closed Tab` (`Ctrl+Shift+T`).
2. **Task 9 (`agency-backend-architect` + `agency-frontend-developer`)**: Zoom (`Ctrl++/- /0`), Find in Page (`Ctrl+F`), Pin Tab & Mute Tab.
3. **Task 10 (`agency-backend-architect` + `agency-frontend-developer`)**: Download Manager (`Ctrl+J` + WebView2 `DownloadStarting` + SQLite `downloads`).
4. **Task 11 (`agency-backend-architect`)**: Cửa sổ Ẩn danh / InPrivate (`Ctrl+Shift+N`) & Bộ cập nhật EasyList/EasyPrivacy đầy đủ.
5. **Task 12 (`agency-backend-architect` + `agency-frontend-developer`)**: Hệ thống Extension (`crates/extensions` — cài đặt Unpacked MV3 content-script extensions & `.user.js`, bật/tắt/gỡ, `storage.local` IPC) + Extension Manager UI.
