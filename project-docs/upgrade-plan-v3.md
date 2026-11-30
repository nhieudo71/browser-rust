# Kế hoạch Nâng cấp BrowserRust v3: Media Sniffer, Multi-Thread & Torrent Downloader, Unlock Copy & Dịch thuật

- **Cơ sở hiện tại:** BrowserRust v2 (đã tích hợp icon, `about:blank`, và 5 bản vá bảo mật từ `security-audit`, 54/54 tests pass).
- **Tham khảo kiến trúc tải đa luồng & bắt media:**
  - [Ghost-Downloader-3](https://github.com/XiaoYouChR/Ghost-Downloader-3): Tách chunk song song theo HTTP `Range` + tải đa luồng.
  - **Cốc Cốc Download (`E:\APP\Extension\Download Coccoc\2.4.71_0`)**: Bắt luồng `.m3u8`/`.mpd`/MSE, chọn chất lượng (1080p/720p/Audio Only), nút tải nổi trên `<video>`, và tách luồng video+audio trên các trang lớn.
- **Quy trình thực hiện:** `/agency-agents-orchestrator` (4 Phase, kiểm soát Dev ↔ QA từng task).
- **Trạng thái:** **CHỜ DUYỆT KẾ HOẠCH** (chưa chỉnh sửa code).

---

## 1. Kiến trúc Tính năng Nâng cấp (v3)

### A. Bắt link Video/Image mọi trang web (Media Sniffer — Kiến trúc Cốc Cốc Savior)
1. **Sniffer Tầng Network (`WebView2 WebResourceResponseReceived`) + Hook `fetch`/XHR:**
   - Hook `ICoreWebView2_2::add_WebResourceResponseReceived` trên mỗi Content WebView kết hợp hook `fetch`/`XMLHttpRequest` nhẹ cho các trang dùng `MediaSource` (`blob:`) để bắt URL thực của `.m3u8` (HLS), `.mpd` (DASH), `video/*`, `audio/*`, `image/*` kèm `Referer` & `User-Agent` của tab.
   - **Phân tích Chất lượng (Quality Selector):** Khi phát hiện Master Playlist `.m3u8` (`#EXT-X-STREAM-INF`), tự động parse danh sách độ phân giải (`1080p`, `720p`, `480p`, `Audio Only`) và băng thông để người dùng chọn chất lượng muốn tải trong **Media Drawer**.
   - **Site-aware Extractors gọn nhẹ:** Trích xuất thêm `og:video`, `<video>`, `<source>`, `srcset` độ phân giải cao nhất và JSON media trên các trang phổ biến (Facebook, TikTok, Instagram, Twitter/X, YouTube/embed, anime/streaming).
2. **Nút Tải Nổi trên Video (`Floating Video Download Button`) & DOM Scanner:**
   - Khi di chuột vào khung `<video>` trên trang (tùy chọn bật/tắt trong Settings), hiển thị nút tải nhanh gọn ở góc video (bấm để tải ngay chất lượng cao nhất hoặc mở chọn độ phân giải).
   - Hỗ trợ nút **"Download All Images"** (lọc theo kích thước tối thiểu để bỏ qua icon/pixel tracking < 4KB).
3. **Giới hạn kỹ thuật minh bạch:**
   - Hỗ trợ video trực tiếp (`.mp4`, `.webm`), ảnh mọi định dạng, và luồng **HLS (`.m3u8`) / DASH không mã hóa DRM**.
   - Các luồng có **DRM** (Widevine/PlayReady như Netflix) không thể và không hỗ trợ tải.

### B. Bộ tải Đa luồng kiểu Ghost-Downloader-3 (`crates/downloader-core`)
- **Thiết kế thuần Rust (không phụ thuộc crate mạng ngoài, giữ `--offline` build sạch):**
  1. **Probe Request:** Gửi `HEAD` (hoặc `Range: bytes=0-0`) kèm `Referer` & `User-Agent` để lấy `Content-Length` và kiểm tra server có hỗ trợ `Accept-Ranges: bytes` hay không.
  2. **Segmented Multi-Thread Download:**
     - Nếu hỗ trợ `Range` và file ≥ ngưỡng (ví dụ ≥ 1 MB): chia thành `N` chunk (mặc định **8 luồng** song song, có thể chỉnh trong Settings), mỗi worker tải một dải `bytes=start-end` (qua `curl.exe -r start-end`) vào file tạm pre-allocated rồi ghi đúng offset / ghép hoàn chỉnh.
     - Nếu server không hỗ trợ `Range` hoặc file nhỏ: tải 1 luồng trực tiếp.
  3. **HLS (`.m3u8`) Segment Downloader & Ghép Video+Audio:**
     - Parse playlist `.m3u8` theo độ phân giải người dùng chọn (mặc định cao nhất), tải song song các segment `.ts`/`.m4s` bằng pool worker và ghép thành file hoàn chỉnh.
     - Nếu trang tách riêng luồng Video + Audio (hoặc tải HLS `.ts`) và máy có sẵn `ffmpeg`, tự động remux/ghép sang `.mp4` sạch sẽ (không tái mã hóa, giữ 100% chất lượng gốc).
  4. **Tiến trình & Điều khiển:**
     - Đẩy tiến trình real-time (tổng %, tốc độ `MB/s`, số luồng đang chạy) lên **Downloads Drawer** (`ui/chrome`) và hỗ trợ Pause/Cancel.
     - Tái sử dụng bảng `downloads` trong `crates/storage` (chế độ Incognito vẫn giữ trong RAM, không ghi SQLite).
- **Kiểm soát Bảo mật (theo chuẩn `security-audit`):**
  - Chỉ nhận URL `http://` hoặc `https://`.
  - Làm sạch tên file (`sanitize_filename`: loại bỏ `..`, `\`, `/`, ký tự điều khiển, tên thiết bị Windows) trước khi ghi vào thư mục Downloads.
  - Mở file hoàn tất bằng `ShellExecuteW` (không qua `cmd.exe`).

### C. Unlock Copy (Mở khóa Copy & Chuột phải)
- **Giao diện:** Nút bật/tắt **"Unlock Copy"** ngay trên Navigation Toolbar (icon ổ khóa/clipboard, hỗ trợ bật cho tab hiện tại hoặc mặc định trong Settings).
- **Cơ chế hoạt động (`crates/browser-app` + `tab_manager.rs`):**
  1. **CSS Override:** Inject `<style id="browserrust-unlock-copy">` ép `* { user-select: text !important; -webkit-user-select: text !important; }` (và khôi phục `cursor: auto` cho vùng văn bản bị khóa).
  2. **Event Capture Shield:** Inject script chạy ở phase `capture` (`addEventListener(..., true)`) để gọi `stopImmediatePropagation()` trước listener của trang đối với các sự kiện hay bị chặn: `copy`, `cut`, `contextmenu`, `selectstart`, `dragstart`, đồng thời xóa `oncopy`, `oncontextmenu`, `onselectstart` inline trên `document`/`body`.
  3. **Tự động giữ trạng thái khi reload/chuyển trang trong tab:** Nếu tab đang bật Unlock Copy, tự động inject lại ở `PageLoadFinished`.

---

### D. Dịch thuật (Dịch đoạn bôi đen & Dịch toàn trang)
- **Context Menu Chuột phải trên Content WebView (WebView2 `ContextMenuRequested`):**
  - Hook `ICoreWebView2_11::add_ContextMenuRequested` (native WebView2, không bị trang web giả mạo) để thêm các mục menu chuột phải:
    1. **"Dịch đoạn đã chọn" (`Translate Selection`)** — hiển thị khi người dùng đang bôi đen văn bản (`args.ContextMenuTarget().HasSelection()`).
    2. **"Dịch toàn trang" (`Translate Page`)** — hiển thị trên mọi trang; nếu trang đã dịch thì hiện thêm **"Khôi phục trang gốc" (`Restore Original`)**.
- **Cơ chế Dịch (`crates/browser-app/src/translator.rs`):**
  - Gọi API dịch bất đồng bộ từ Rust backend (qua `curl.exe --proto =https --proto-redir =https` để không phụ thuộc crate ngoài) với cơ chế tách batch text node và giới hạn ký tự.
  - **Dịch đoạn bôi đen:** Trả kết quả về và hiển thị hộp nổi gọn gàng ngay cạnh vùng chọn (có nút Copy bản dịch & Đóng).
  - **Dịch toàn trang:** Thu thập các text node hiển thị trên DOM (bỏ qua `<script>`, `<style>`, `<code>`), lưu bản gốc vào `WeakMap` để khôi phục 1-click, dịch theo batch và thay thế text trực tiếp trên trang.
- **Cài đặt Ngôn ngữ Dịch (`crates/storage` + `ui/chrome` Settings):**
  - Thêm `translate_target_lang` (mặc định `"vi"` — Tiếng Việt, hỗ trợ `vi`, `en`, `ja`, `ko`, `zh-CN`, `fr`, `de`, `es`, `th`, ...) vào SQLite `settings` và dropdown chọn ngôn ngữ trong `#panel-settings`.

### E. Tải Torrent cho file dung lượng lớn (`crates/torrent-core`)
- **Đầu vào hỗ trợ:**
  1. Link **`magnet:?xt=urn:btih:...`** (bắt khi click trên trang web hoặc dán vào Omnibox / Downloads Drawer).
  2. File **`.torrent`** (tự động nhận diện khi tải file `.torrent` hoặc chọn file `.torrent` từ máy).
- **Engine (`crates/torrent-core` dùng `librqbit` thuần Rust):**
  - Hỗ trợ giao thức BitTorrent + DHT + Magnet metadata + tải đa peer song song, báo cáo tiến độ (`%`, tốc độ tải `MB/s`, số `peers/seeds`, dung lượng) theo thời gian thực lên **Downloads Drawer**.
  - Hỗ trợ **Pause / Resume / Cancel** và tự động lưu vào thư mục Downloads (Incognito không ghi lịch sử torrent xuống SQLite).
  - *Lưu ý kỹ thuật:* Tích hợp crate `librqbit` cần chạy `cargo fetch` có mạng 1 lần để tải crate về cache trước khi build `--offline`.
- **Kiểm soát Bảo mật:**
  - Chặn `magnet:` không cho chạy ra shell ngoài OS, chỉ điều hướng nội bộ vào `torrent-core`.
  - Làm sạch tên file/thư mục đầu ra của torrent (`sanitize_path`) chống ghi đè ra ngoài thư mục Downloads.

---

## 2. Phân công Agency Agents (v3)

| Agency Agent | Nhiệm vụ cụ thể trong bản nâng cấp v3 |
| :--- | :--- |
| `agency-agents-orchestrator` | Điều phối 4 Phase, giữ nguyên Quality Gate Dev ↔ QA cho từng task (Tasks 13–18). |
| `agency-senior-project-manager` | Chuyển kế hoạch v3 thành `project-tasks/browser-v3-tasklist.md` với tiêu chí QA rõ ràng. |
| `agency-ux-architect` | Thiết kế `project-docs/browser-v3-architecture.md`: kiến trúc `crates/downloader-core`, `crates/torrent-core`, IPC cho Media Sniffer, Downloads (HTTP multi-thread + Torrent), Context Menu Dịch thuật & Settings ngôn ngữ dịch. |
| `agency-backend-architect` | 1. Xây dựng `crates/downloader-core` (Probe `Range`, 8-luồng chunk downloader, `.m3u8` HLS parser/segmenter, `sanitize_filename`).<br>2. Hook `WebResourceResponseReceived` để sniff Video/Image theo tab.<br>3. Tích hợp `Unlock Copy` CSS/JS injection.<br>4. Hook `ContextMenuRequested` + `translator.rs` (dịch đoạn chọn & dịch toàn trang) + `translate_target_lang` trong `storage`.<br>5. Xây dựng `crates/torrent-core` (`librqbit`) xử lý `magnet:` & `.torrent`. |
| `agency-frontend-developer` | 1. Thêm nút **Media Sniffer** & **Media Drawer** (tab Videos, tab Images, Download / Download All).<br>2. Nâng cấp **Downloads Drawer** hiển thị tốc độ (`MB/s`), số luồng / số peers Torrent, hỗ trợ dán link `magnet:` / mở `.torrent`.<br>3. Thêm nút **Unlock Copy** trên Toolbar.<br>4. Bổ sung chọn **Ngôn ngữ dịch** & cấu hình tải đa luồng trong **Settings**. |
| `agency-evidence-collector` | Kiểm thử unit tests (`downloader-core`, `torrent-core`, `translator`, `unlock copy`, `media sniffer`) + chạy thực tế app sau mỗi task. |
| `agency-performance-benchmarker` | Đo lại binary size, startup time, RAM sau khi thêm v3. |
| `agency-reality-checker` | Nghiệm thu tổng thể v3 và rà soát an toàn đường dẫn/IPC trước khi chốt. |

---

## 3. Lộ trình Task dự kiến (Tasks 13–18)

1. **Task 13 (`agency-backend-architect`):** Xây dựng crate `crates/downloader-core` — Multi-threaded `Range` downloader (tham khảo Ghost-Downloader-3), `.m3u8` HLS segment downloader, filename sanitizer & unit tests.
2. **Task 14 (`agency-backend-architect` + `agency-frontend-developer`):** Tích hợp Media Sniffer (`WebResourceResponseReceived` + DOM scanner) & Media Drawer UI + nâng cấp Downloads Drawer hiển thị tốc độ & số luồng.
3. **Task 15 (`agency-backend-architect` + `agency-frontend-developer`):** Tính năng **Unlock Copy** (CSS + JS capture-phase bypass, nút bật/tắt trên Toolbar & giữ trạng thái khi reload).
4. **Task 16 (`agency-backend-architect` + `agency-frontend-developer`):** Tính năng **Dịch thuật** (`ContextMenuRequested`: Dịch đoạn bôi đen + Dịch toàn trang + Khôi phục gốc) & cài đặt **Ngôn ngữ dịch** trong Settings (`storage`).
5. **Task 17 (`agency-backend-architect` + `agency-frontend-developer`):** Xây dựng crate `crates/torrent-core` (`librqbit` — tải `magnet:` & `.torrent`), tích hợp vào Downloads Drawer & `navigation_handler`.
6. **Task 18 (`agency-backend-architect`):** Hoàn thiện Settings v3 (số luồng tải mặc định, lọc ảnh nhỏ, Unlock Copy mặc định) & rà soát bảo mật các bề mặt mới.
