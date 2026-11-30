# BrowserRust v3 Development Tasks (Media Sniffer, Multi-Thread & Torrent Downloader, Unlock Copy & Translation)

## Specification Summary
**Project Name**: BrowserRust v3 (Media Sniffer, Multi-Thread & Torrent Downloader, Unlock Copy & Translation)
**Baseline**: BrowserRust v2 (`tao` + `wry` WebView2 + `adblock-core` + `storage` + `extensions`, icon & `about:blank` polish, 5 security-audit patches, 54/54 tests passing)
**Architecture References**:
- **Ghost-Downloader-3**: Parallel HTTP `Range` chunk splitting & multi-threaded download engine.
- **Cốc Cốc Download (Savior)**: `.m3u8`/`.mpd`/MSE media sniffing, quality selector (`1080p`/`720p`/`480p`/`Audio Only`), floating video download button, and video+audio stream remuxing.

**Original Requirements** (from `project-docs/upgrade-plan-v3.md`):
- **Media Sniffer**:
  - `"Hook ICoreWebView2_2::add_WebResourceResponseReceived trên mỗi Content WebView kết hợp hook fetch/XMLHttpRequest nhẹ cho các trang dùng MediaSource (blob:) để bắt URL thực của .m3u8 (HLS), .mpd (DASH), video/*, audio/*, image/* kèm Referer & User-Agent của tab."`
  - `"Phân tích Chất lượng (Quality Selector): Khi phát hiện Master Playlist .m3u8 (#EXT-X-STREAM-INF), tự động parse danh sách độ phân giải (1080p, 720p, 480p, Audio Only) và băng thông để người dùng chọn chất lượng muốn tải trong Media Drawer."`
  - `"Site-aware Extractors gọn nhẹ: Trích xuất thêm og:video, <video>, <source>, srcset độ phân giải cao nhất và JSON media trên các trang phổ biến (Facebook, TikTok, Instagram, Twitter/X, YouTube/embed, anime/streaming)."`
  - `"Nút Tải Nổi trên Video (Floating Video Download Button) & DOM Scanner: Khi di chuột vào khung <video> trên trang (tùy chọn bật/tắt trong Settings), hiển thị nút tải nhanh gọn ở góc video... Hỗ trợ nút 'Download All Images' (lọc theo kích thước tối thiểu để bỏ qua icon/pixel tracking < 4KB)."`
- **Multi-Thread Downloader (`crates/downloader-core`)**:
  - `"Probe Request: Gửi HEAD (hoặc Range: bytes=0-0) kèm Referer & User-Agent để lấy Content-Length và kiểm tra server có hỗ trợ Accept-Ranges: bytes hay không."`
  - `"Segmented Multi-Thread Download: Nếu hỗ trợ Range và file ≥ ngưỡng (ví dụ ≥ 1 MB): chia thành N chunk (mặc định 8 luồng song song, có thể chỉnh trong Settings), mỗi worker tải một dải bytes=start-end (qua curl.exe -r start-end) vào file tạm pre-allocated rồi ghi đúng offset / ghép hoàn chỉnh."`
  - `"HLS (.m3u8) Segment Downloader & Ghép Video+Audio: Parse playlist .m3u8 theo độ phân giải người dùng chọn (mặc định cao nhất), tải song song các segment .ts/.m4s bằng pool worker và ghép thành file hoàn chỉnh. Nếu trang tách riêng luồng Video + Audio (hoặc tải HLS .ts) và máy có sẵn ffmpeg, tự động remux/ghép sang .mp4 sạch sẽ."`
  - `"Chỉ nhận URL http:// hoặc https://. Làm sạch tên file (sanitize_filename: loại bỏ .., \, /, ký tự điều khiển, tên thiết bị Windows) trước khi ghi vào thư mục Downloads. Mở file hoàn tất bằng ShellExecuteW (không qua cmd.exe)."`
- **Unlock Copy**:
  - `"Nút bật/tắt 'Unlock Copy' ngay trên Navigation Toolbar (icon ổ khóa/clipboard, hỗ trợ bật cho tab hiện tại hoặc mặc định trong Settings)."`
  - `"CSS Override: Inject <style id=\"browserrust-unlock-copy\"> ép * { user-select: text !important; -webkit-user-select: text !important; }... Event Capture Shield: Inject script chạy ở phase capture (addEventListener(..., true)) để gọi stopImmediatePropagation() trước listener của trang đối với các sự kiện hay bị chặn: copy, cut, contextmenu, selectstart, dragstart, đồng thời xóa oncopy, oncontextmenu, onselectstart inline trên document/body."`
  - `"Tự động giữ trạng thái khi reload/chuyển trang trong tab: Nếu tab đang bật Unlock Copy, tự động inject lại ở PageLoadFinished."`
- **Translation**:
  - `"Hook ICoreWebView2_11::add_ContextMenuRequested (native WebView2, không bị trang web giả mạo) để thêm các mục menu chuột phải: 1. 'Dịch đoạn đã chọn' (Translate Selection)... 2. 'Dịch toàn trang' (Translate Page) — hiển thị trên mọi trang; nếu trang đã dịch thì hiện thêm 'Khôi phục trang gốc' (Restore Original)."`
  - `"Gọi API dịch bất đồng bộ từ Rust backend (qua curl.exe --proto =https --proto-redir =https để không phụ thuộc crate ngoài) với cơ chế tách batch text node và giới hạn ký tự."`
  - `"Thêm translate_target_lang (mặc định 'vi' — Tiếng Việt, hỗ trợ vi, en, ja, ko, zh-CN, fr, de, es, th, ...) vào SQLite settings và dropdown chọn ngôn ngữ trong #panel-settings."`
- **Torrent Downloader (`crates/torrent-core`)**:
  - `"Đầu vào hỗ trợ: 1. Link magnet:?xt=urn:btih:... (bắt khi click trên trang web hoặc dán vào Omnibox / Downloads Drawer). 2. File .torrent (tự động nhận diện khi tải file .torrent hoặc chọn file .torrent từ máy)."`
  - `"Hỗ trợ giao thức BitTorrent + DHT + Magnet metadata + tải đa peer song song, báo cáo tiến độ (%, tốc độ tải MB/s, số peers/seeds, dung lượng) theo thời gian thực lên Downloads Drawer. Hỗ trợ Pause / Resume / Cancel và tự động lưu vào thư mục Downloads (Incognito không ghi lịch sử torrent xuống SQLite)."`
  - `"Chặn magnet: không cho chạy ra shell ngoài OS, chỉ điều hướng nội bộ vào torrent-core. Làm sạch tên file/thư mục đầu ra của torrent (sanitize_path) chống ghi đè ra ngoài thư mục Downloads."`

**Technical Stack**:
- Windowing & WebView: `tao` (`0.34`), `wry` (`0.53`), Windows WebView2 COM APIs (`ICoreWebView2_2::add_WebResourceResponseReceived`, `ICoreWebView2_11::add_ContextMenuRequested`, `ICoreWebView2_4::add_DownloadStarting`)
- Ad-Blocking & Storage & Extensions: `crates/adblock-core`, `crates/storage` (`rusqlite 0.32`), `crates/extensions`
- New Crates: `crates/downloader-core` (pure Rust + `curl.exe` + optional `ffmpeg` remux, `--offline` clean), `crates/torrent-core` (`librqbit` if fetchable cleanly on MSVC, or clean BitTorrent/wrapper implementation with strict `sanitize_path`)
- Browser Shell UI: `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js`

**Scope Boundaries (No Scope Creep)**:
- No DRM bypass (Widevine/PlayReady streams such as Netflix are explicitly unsupported and must not be bypassed).
- No `cmd.exe` shell execution for downloaded files, torrent links, or external tools; always spawn executables directly with argument arrays (`Command::new("curl.exe")`, `Command::new("ffmpeg")`, `ShellExecuteW` for opening completed files).
- Keep Incognito isolation intact: incognito downloads and torrents stay in memory only and never write to SQLite.

---

## Development Tasks

### [x] Task 13: Multi-Threaded Range & HLS Downloader Crate (`crates/downloader-core`)
- **Assigned Agent**: `agency-backend-architect`
- **Spec Requirements**:
  - `"Probe Request: Gửi HEAD (hoặc Range: bytes=0-0) kèm Referer & User-Agent để lấy Content-Length và kiểm tra server có hỗ trợ Accept-Ranges: bytes hay không."`
  - `"Segmented Multi-Thread Download: Nếu hỗ trợ Range và file ≥ ngưỡng (ví dụ ≥ 1 MB): chia thành N chunk (mặc định 8 luồng song song, có thể chỉnh trong Settings), mỗi worker tải một dải bytes=start-end (qua curl.exe -r start-end) vào file tạm pre-allocated rồi ghi đúng offset / ghép hoàn chỉnh. Nếu server không hỗ trợ Range hoặc file nhỏ: tải 1 luồng trực tiếp."`
  - `"HLS (.m3u8) Segment Downloader & Ghép Video+Audio: Parse playlist .m3u8 theo độ phân giải người dùng chọn (mặc định cao nhất), tải song song các segment .ts/.m4s bằng pool worker và ghép thành file hoàn chỉnh. Nếu trang tách riêng luồng Video + Audio (hoặc tải HLS .ts) và máy có sẵn ffmpeg, tự động remux/ghép sang .mp4 sạch sẽ (không tái mã hóa, giữ 100% chất lượng gốc)."`
  - `"Chỉ nhận URL http:// hoặc https://. Làm sạch tên file (sanitize_filename: loại bỏ .., \, /, ký tự điều khiển, tên thiết bị Windows) trước khi ghi vào thư mục Downloads."`
- **Description**:
  Create a new workspace crate `crates/downloader-core` implementing a Ghost-Downloader-3-style multi-threaded HTTP `Range` downloader and `.m3u8` HLS downloader with zero external network crate dependencies (keeping `--offline` builds clean):
  1. **Security & Validation (`crates/downloader-core/src/sanitize.rs`)**:
     - `validate_http_url(url: &str) -> Result<Url, DownloadError>`: strictly allow only `http` and `https` schemes (reject `file://`, `javascript:`, `data:`, `ftp:`, control chars).
     - `sanitize_filename(name: &str) -> String`: strip path separators (`/`, `\`), traversal sequences (`..`), control characters, illegal Windows filename characters (`<>:"|?*`), trailing dots/spaces, and Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), falling back to a safe default name and clamping length.
  2. **Probe & Multi-Threaded Range Downloader (`crates/downloader-core/src/http_range.rs`)**:
     - `probe_url(url, referer, user_agent)`: invoke `curl.exe` (`-sS -I` / `-r 0-0`, `--proto =http,https`, `--proto-redir =http,https`, explicit `Referer` & `User-Agent`) to parse `Content-Length`, `Accept-Ranges: bytes`, `Content-Type`, and `Content-Disposition` filename.
     - `compute_chunks(total_bytes: u64, thread_count: usize) -> Vec<ByteRange>`: split files `>= 1 MiB` when `accept_ranges == true` into `N` chunks (default `8`, clamped `1..=16`), or single-stream fallback otherwise.
     - Parallel worker pool spawning `curl.exe -r start-end` per chunk, writing into per-chunk temp files or offset-positioned pre-allocated file, merging deterministically into the final sanitized output path, and emitting real-time progress callbacks (`received_bytes`, `total_bytes`, `speed_bytes_per_sec`, `active_threads`, `state`).
     - Support cooperative `Pause` / `Cancel` via shared atomic flags (`Arc<AtomicBool>`).
  3. **HLS `.m3u8` Parser & Parallel Segment Downloader (`crates/downloader-core/src/hls.rs`)**:
     - Parse Master Playlists (`#EXT-X-STREAM-INF` with `RESOLUTION`, `BANDWIDTH`, `CODECS`, plus `#EXT-X-MEDIA:TYPE=AUDIO`) into structured `HlsVariant` options (`1080p`, `720p`, `480p`, `Audio Only`, etc.) resolved against the playlist base URL.
     - Parse Media Playlists (`#EXTINF`, `#EXT-X-MAP`, relative/absolute `.ts`/`.m4s` segment URLs) and detect unsupported `#EXT-X-KEY` DRM/SAMPLE-AES encryption gracefully with a clear error.
     - Download segments concurrently using the configured thread pool, concatenate in segment order, and if `ffmpeg` is available on `PATH`, optionally remux (`ffmpeg -y -i <input> -c copy -movflags +faststart <output.mp4>`) without re-encoding; otherwise keep the concatenated `.ts` cleanly.
  4. **Public Manager API & Unit Tests (`crates/downloader-core/src/lib.rs`)**:
     - Expose `DownloadManagerCore` / `DownloadRequest` / `DownloadProgress` types for `browser-app` integration.
     - Comprehensive unit tests covering URL validation, `sanitize_filename` edge cases (traversal, Windows reserved names, Unicode), chunk range math, `.m3u8` Master & Media playlist parsing, and a local loopback HTTP test (if feasible) or deterministic parser/merge tests.
- **Concrete Deliverables & Files to Create/Modify**:
  - `Cargo.toml` (add `"crates/downloader-core"` to workspace `members`)
  - `crates/downloader-core/Cargo.toml`
  - `crates/downloader-core/src/lib.rs`
  - `crates/downloader-core/src/sanitize.rs`
  - `crates/downloader-core/src/http_range.rs`
  - `crates/downloader-core/src/hls.rs`
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test -p downloader-core` pass with 0 warnings/errors.
  - Unit tests explicitly verify:
    - `validate_http_url` accepts `http://` & `https://` and rejects `file://`, `javascript:`, `magnet:`, and malformed URLs.
    - `sanitize_filename` neutralizes `../../evil.exe`, `CON.txt`, `NUL`, `a/b\c:d*e?f"g<h>i|j`, and empty strings.
    - `compute_chunks` produces contiguous, non-overlapping byte ranges covering `0..total_bytes` for 1, 8, and 16 threads.
    - `.m3u8` Master Playlist parser extracts `1080p`/`720p`/`Audio Only` variants with resolved URLs; Media Playlist parser extracts ordered segment URLs.
  - `cargo test --workspace` passes all existing v1/v2 tests plus new Task 13 tests.

---

### [x] Task 14: Media Sniffer, Floating Video Download Button, Media Drawer & Enhanced Downloads Drawer
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Hook ICoreWebView2_2::add_WebResourceResponseReceived trên mỗi Content WebView kết hợp hook fetch/XMLHttpRequest nhẹ cho các trang dùng MediaSource (blob:) để bắt URL thực của .m3u8 (HLS), .mpd (DASH), video/*, audio/*, image/* kèm Referer & User-Agent của tab."`
  - `"Phân tích Chất lượng (Quality Selector): Khi phát hiện Master Playlist .m3u8 (#EXT-X-STREAM-INF), tự động parse danh sách độ phân giải (1080p, 720p, 480p, Audio Only) và băng thông để người dùng chọn chất lượng muốn tải trong Media Drawer."`
  - `"Site-aware Extractors gọn nhẹ: Trích xuất thêm og:video, <video>, <source>, srcset độ phân giải cao nhất và JSON media trên các trang phổ biến (Facebook, TikTok, Instagram, Twitter/X, YouTube/embed, anime/streaming)."`
  - `"Nút Tải Nổi trên Video (Floating Video Download Button) & DOM Scanner: Khi di chuột vào khung <video> trên trang (tùy chọn bật/tắt trong Settings), hiển thị nút tải nhanh gọn ở góc video (bấm để tải ngay chất lượng cao nhất hoặc mở chọn độ phân giải). Hỗ trợ nút 'Download All Images' (lọc theo kích thước tối thiểu để bỏ qua icon/pixel tracking < 4KB)."`
  - `"Đẩy tiến trình real-time (tổng %, tốc độ MB/s, số luồng đang chạy) lên Downloads Drawer (ui/chrome) và hỗ trợ Pause/Cancel. Tái sử dụng bảng downloads trong crates/storage (chế độ Incognito vẫn giữ trong RAM, không ghi SQLite)."`
- **Description**:
  Wire `crates/downloader-core` into `browser-app`, build the per-tab Media Sniffer (Network + MSE + DOM + Floating Video Button), add the Media Drawer UI, and upgrade the Downloads Drawer:
  1. **Network-Layer Sniffer (`crates/browser-app/src/media_sniffer.rs`, `main.rs`)**:
     - Hook `ICoreWebView2_2::add_WebResourceResponseReceived` on every Content WebView to inspect response URI, `Content-Type`, and `Content-Length`.
     - Capture `.m3u8`, `.mpd`, `video/*`, `audio/*`, and `image/*` URLs per tab along with the tab's `Referer` and `User-Agent`; deduplicate per tab and clear/reset on top-level navigation.
     - When a `.m3u8` URL is sniffed, asynchronously parse Master Playlist variants via `downloader_core::hls` so quality options (`1080p`, `720p`, `480p`, `Audio Only`) are attached to the detected video item.
  2. **Content-Script MSE Hook, DOM Scanner & Floating Video Button (`crates/browser-app/src/media_sniffer.rs`, `main.rs`)**:
     - Inject a lightweight `initialization_script` that hooks `window.fetch` and `XMLHttpRequest.prototype.open` to report `.m3u8`/`.mpd`/video media URLs for MSE (`blob:`) players back via `window.ipc.postMessage`.
     - Scan DOM for `<video>`, `<source>`, `meta[property="og:video"]`, highest-resolution `img[srcset]`/`<img src>`, and lightweight site-aware JSON/script extractors (Facebook, TikTok, Instagram, Twitter/X, YouTube/embed, anime/streaming).
     - Render a compact **Floating Video Download Button** anchored to the top-right corner of hovered `<video>` elements (respecting the `floating_video_btn_enabled` setting), clicking which triggers download of the best quality or opens the Media Drawer quality selector.
  3. **Multi-Thread Download Integration (`crates/browser-app/src/download_manager.rs`, `ipc.rs`, `main.rs`)**:
     - Route media downloads (single video, selected HLS quality variant, single image, or batch "Download All Images") through `downloader-core` using the configured thread count (default `8`).
     - Emit live progress updates (`received_bytes`, `total_bytes`, `speed_mbps`, `active_threads`, `status`) to Top Chrome and persist completed/in-progress entries in SQLite `downloads` (in-memory only for Incognito windows).
     - Support Pause/Resume/Cancel and open completed files via `ShellExecuteW` (never `cmd.exe`).
  4. **Media Drawer & Upgraded Downloads Drawer UI (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add a **Media Sniffer** toolbar button with live badge count of sniffed media for the active tab.
     - Build **Media Drawer** with two tabs:
       - **Videos**: list detected videos/streams with quality selector dropdown (`1080p`, `720p`, `480p`, `Audio Only`, or Direct) and **Download** button.
       - **Images**: list detected images with minimum size filter (default `>= 4 KB` to skip tracking pixels/icons), per-image Download button, and **"Download All Images"** button.
     - Upgrade **Downloads Drawer** to display real-time transfer speed (`MB/s`), active thread count badge (e.g., `8 threads`), progress bar, and Pause/Cancel/Open File/Open Folder actions.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/Cargo.toml` (add `downloader-core` dependency)
  - `crates/browser-app/src/media_sniffer.rs` (new module: per-tab media registry, `WebResourceResponseReceived` hook, MSE/DOM/floating-button injection script)
  - `crates/browser-app/src/download_manager.rs` (integrate `downloader-core` multi-threaded & HLS downloads, speed/thread metrics, Pause/Cancel, `ShellExecuteW` open)
  - `crates/browser-app/src/ipc.rs` & `crates/browser-app/src/main.rs` (new IPC commands/events for Media Sniffer, Media Drawer, and multi-thread Downloads)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Media toolbar button + badge, Media Drawer with Videos/Images tabs + quality selector + Download All Images, Downloads Drawer speed & thread count UI)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass (including unit tests for per-tab media deduplication and image size filtering).
  - Live app verification:
    - Open a page containing `<video>` and `<img>` elements (and/or a test HLS `.m3u8` stream); verify the Media toolbar badge increments and hovering `<video>` shows the Floating Video Download Button.
    - Open the Media Drawer: verify Videos tab lists the detected video (with quality selector when `.m3u8` Master Playlist is present) and Images tab filters out images `< 4 KB` and supports **Download All Images**.
    - Trigger a download and verify the Downloads Drawer displays real-time `%`, speed (`MB/s`), active thread count, and completes into the Downloads folder; verify Incognito downloads do not write to SQLite.

---

### [x] Task 15: Unlock Copy (CSS + Capture-Phase Event Bypass, Toolbar Toggle & Per-Tab Persistence)
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Nút bật/tắt 'Unlock Copy' ngay trên Navigation Toolbar (icon ổ khóa/clipboard, hỗ trợ bật cho tab hiện tại hoặc mặc định trong Settings)."`
  - `"CSS Override: Inject <style id=\"browserrust-unlock-copy\"> ép * { user-select: text !important; -webkit-user-select: text !important; } (và khôi phục cursor: auto cho vùng văn bản bị khóa)."`
  - `"Event Capture Shield: Inject script chạy ở phase capture (addEventListener(..., true)) để gọi stopImmediatePropagation() trước listener của trang đối với các sự kiện hay bị chặn: copy, cut, contextmenu, selectstart, dragstart, đồng thời xóa oncopy, oncontextmenu, onselectstart inline trên document/body."`
  - `"Tự động giữ trạng thái khi reload/chuyển trang trong tab: Nếu tab đang bật Unlock Copy, tự động inject lại ở PageLoadFinished."`
- **Description**:
  Implement per-tab Unlock Copy with a Toolbar toggle button and automatic re-injection across reloads and navigations:
  1. **Per-Tab State (`crates/browser-app/src/tab_manager.rs`)**:
     - Add `unlock_copy: bool` field to `TabInfo` (initialized from the global `default_unlock_copy` setting when creating a new tab).
     - Add `toggle_unlock_copy(tab_id)` / `set_unlock_copy(tab_id, enabled)` helpers and include `unlock_copy` in the tab state serialized to Top Chrome.
  2. **CSS + JS Capture-Phase Injection & Clean Teardown (`crates/browser-app/src/main.rs`, `ipc.rs`)**:
     - Add `IpcCommand::ToggleUnlockCopy` (and optional per-tab state event).
     - **Enable Script**:
       - Inject `<style id="browserrust-unlock-copy">*, *::before, *::after { user-select: text !important; -webkit-user-select: text !important; } body, p, span, div, article, section { cursor: auto; }</style>`.
       - Register capture-phase listeners (`window.addEventListener(evt, handler, true)` and `document.addEventListener(evt, handler, true)`) for `copy`, `cut`, `contextmenu`, `selectstart`, and `dragstart` that call `e.stopImmediatePropagation()` so page-level blockers cannot cancel them.
       - Clear inline `oncopy`, `oncut`, `oncontextmenu`, `onselectstart`, `ondragstart` handlers on `document`, `document.documentElement`, and `document.body`.
     - **Disable Script**:
       - Remove `#browserrust-unlock-copy` style tag and detach the stored capture-phase listeners cleanly without breaking the page.
     - **Persistence Across Reloads/Navigations**:
       - In the Content WebView `PageLoadFinished` handler, check `tab.unlock_copy`; if `true`, automatically re-inject the Unlock Copy CSS + capture-phase script.
  3. **Toolbar Toggle Button (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add an **Unlock Copy** button on the Navigation Toolbar (lock/clipboard icon) showing active/inactive visual state synced to the currently active tab's `unlock_copy` boolean.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/browser-app/src/tab_manager.rs` (`unlock_copy: bool` per tab + unit tests)
  - `crates/browser-app/src/ipc.rs` (`ToggleUnlockCopy` IPC command + tab state field)
  - `crates/browser-app/src/main.rs` (Unlock Copy enable/disable JS/CSS injection + `PageLoadFinished` auto-reinject)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Navigation Toolbar Unlock Copy toggle button + active state styling)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass (including `TabManager` unit tests for `unlock_copy` default & toggle state).
  - Live app verification on a test page that blocks text selection (`user-select: none`), `copy`, `contextmenu`, and `selectstart`:
    - With Unlock Copy OFF, selection/copy/contextmenu are blocked by the page.
    - Clicking the Toolbar **Unlock Copy** button turns it ON (active state visible), allowing text selection, `Ctrl+C` copy, and right-click context menu.
    - Reloading the page (`F5` / `Ctrl+R`) keeps Unlock Copy active and automatically re-applies the bypass after `PageLoadFinished`.
    - Switching to another tab reflects each tab's independent `unlock_copy` state.

---

### [x] Task 16: Native Context-Menu Translation (Selection Popup & Full-Page Batch Translator) + Language Setting
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Hook ICoreWebView2_11::add_ContextMenuRequested (native WebView2, không bị trang web giả mạo) để thêm các mục menu chuột phải: 1. 'Dịch đoạn đã chọn' (Translate Selection) — hiển thị khi người dùng đang bôi đen văn bản (args.ContextMenuTarget().HasSelection()). 2. 'Dịch toàn trang' (Translate Page) — hiển thị trên mọi trang; nếu trang đã dịch thì hiện thêm 'Khôi phục trang gốc' (Restore Original)."`
  - `"Cơ chế Dịch (crates/browser-app/src/translator.rs): Gọi API dịch bất đồng bộ từ Rust backend (qua curl.exe --proto =https --proto-redir =https để không phụ thuộc crate ngoài) với cơ chế tách batch text node và giới hạn ký tự."`
  - `"Dịch đoạn bôi đen: Trả kết quả về và hiển thị hộp nổi gọn gàng ngay cạnh vùng chọn (có nút Copy bản dịch & Đóng)."`
  - `"Dịch toàn trang: Thu thập các text node hiển thị trên DOM (bỏ qua <script>, <style>, <code>), lưu bản gốc vào WeakMap để khôi phục 1-click, dịch theo batch và thay thế text trực tiếp trên trang."`
  - `"Thêm translate_target_lang (mặc định 'vi' — Tiếng Việt, hỗ trợ vi, en, ja, ko, zh-CN, fr, de, es, th, ...) vào SQLite settings và dropdown chọn ngôn ngữ trong #panel-settings."`
- **Description**:
  Implement native WebView2 right-click translation for both selected text and full pages, backed by a Rust HTTPS translator module and persistent target-language setting:
  1. **Storage Setting (`crates/storage/src/models.rs`, `crates/storage/src/lib.rs`)**:
     - Add `translate_target_lang: String` (default `"vi"`) to `BrowserSettings` and persist/load it in SQLite `settings`.
     - Validate against an allowlist of supported language codes (`vi`, `en`, `ja`, `ko`, `zh-CN`, `fr`, `de`, `es`, `th`, `ru`, `pt`, `id`).
  2. **Rust Translation Backend (`crates/browser-app/src/translator.rs`)**:
     - Implement async/background-thread translation using `Command::new("curl.exe")` with `--proto =https --proto-redir =https` (no external Rust HTTP crate, no shell interpolation).
     - Support single-text translation (`translate_text(text, target_lang)`) and chunked batch translation (`translate_batch(texts, target_lang)`) respecting per-request character limits, preserving delimiter alignment, and handling network errors gracefully.
     - Add unit tests for batch splitting, character-limit enforcement, language-code validation, and response JSON parsing.
  3. **WebView2 Native Context Menu Hook (`crates/browser-app/src/main.rs`)**:
     - Hook `ICoreWebView2_11::add_ContextMenuRequested` on every Content WebView.
     - When `args.ContextMenuTarget()?.HasSelection()` is true, insert **"Dịch đoạn đã chọn"** (`Translate Selection`) via `ICoreWebView2Environment9::CreateContextMenuItem` (or WebView2 menu item creation API).
     - Always insert **"Dịch toàn trang"** (`Translate Page`); if the tab is currently marked as translated (`is_translated == true`), also insert **"Khôi phục trang gốc"** (`Restore Original`).
  4. **DOM Overlay & Full-Page Batch Translator (`crates/browser-app/src/translator.rs`, `main.rs`, `ipc.rs`)**:
     - **Translate Selection**: read `window.getSelection().toString()` + bounding rect, send to Rust `translator.rs`, and render a clean floating popup next to the selection (using `textContent` — never `innerHTML` — to prevent XSS) with **Copy** and **Close** buttons.
     - **Translate Page**: walk visible DOM text nodes skipping `<script>`, `<style>`, `<code>`, `<pre>`, `<noscript>`, `<textarea>`; store original text in a `WeakMap<Text, string>`; send batches to Rust `translator.rs` and replace `node.nodeValue` in-place; mark tab `is_translated = true`.
     - **Restore Original**: restore every recorded text node from the `WeakMap` in 1 click and reset `is_translated = false`.
  5. **Settings UI (`ui/chrome/index.html`, `app.js`)**:
     - Add target language dropdown (`#setting-translate-lang`) inside `#panel-settings` synced with `translate_target_lang` in SQLite.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/storage/src/models.rs` & `crates/storage/src/lib.rs` (`translate_target_lang` setting + unit tests)
  - `crates/browser-app/src/translator.rs` (new module: `curl.exe --proto =https --proto-redir =https` translator, batching, JSON parser, DOM injection scripts + unit tests)
  - `crates/browser-app/src/tab_manager.rs` (`is_translated: bool` per tab, reset on navigation)
  - `crates/browser-app/src/ipc.rs` & `crates/browser-app/src/main.rs` (`ICoreWebView2_11::add_ContextMenuRequested` hook + translation IPC handlers)
  - `ui/chrome/index.html`, `ui/chrome/app.js` (`#panel-settings` target language dropdown)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo test -p storage` and `cargo test --workspace` pass (including unit tests for `translator.rs` batching, response parsing, and `translate_target_lang` persistence).
  - Live app verification:
    - Select English text on a webpage, right-click -> verify native context menu shows **"Dịch đoạn đã chọn"** -> click it -> verify floating popup appears near the selection with Vietnamese translation, Copy button, and Close button.
    - Right-click anywhere -> click **"Dịch toàn trang"** -> verify page text nodes translate in-place while `<script>`/`<style>`/`<code>` remain untouched.
    - Right-click again -> verify **"Khôi phục trang gốc"** appears -> click it -> verify original text is restored cleanly.
    - Change target language in Settings (e.g., `vi` -> `en`), restart BrowserRust, and verify the selection persists from SQLite.

---

### [x] Task 17: Torrent Downloader (`crates/torrent-core`) & Internal `magnet:` Routing
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Đầu vào hỗ trợ: 1. Link magnet:?xt=urn:btih:... (bắt khi click trên trang web hoặc dán vào Omnibox / Downloads Drawer). 2. File .torrent (tự động nhận diện khi tải file .torrent hoặc chọn file .torrent từ máy)."`
  - `"Engine (crates/torrent-core dùng librqbit thuần Rust): Hỗ trợ giao thức BitTorrent + DHT + Magnet metadata + tải đa peer song song, báo cáo tiến độ (%, tốc độ tải MB/s, số peers/seeds, dung lượng) theo thời gian thực lên Downloads Drawer. Hỗ trợ Pause / Resume / Cancel và tự động lưu vào thư mục Downloads (Incognito không ghi lịch sử torrent xuống SQLite)."`
  - `"Kiểm soát Bảo mật: Chặn magnet: không cho chạy ra shell ngoài OS, chỉ điều hướng nội bộ vào torrent-core. Làm sạch tên file/thư mục đầu ra của torrent (sanitize_path) chống ghi đè ra ngoài thư mục Downloads."`
- **Description**:
  Add a dedicated `crates/torrent-core` crate for `magnet:?xt=...` links and `.torrent` files, integrate it into the Downloads Drawer, and enforce strict internal routing for `magnet:` URIs:
  1. **New Workspace Crate `crates/torrent-core`**:
     - Attempt to integrate `librqbit` (fetching once if needed on MSVC); if `librqbit` has MSVC/dependency incompatibilities, implement or wrap a clean BitTorrent/torrent manager abstraction with full magnet URI (`magnet:?xt=urn:btih:...` / `btmh`) and `.torrent` bencode parsing, metadata/peer progress reporting, and Pause/Resume/Cancel controls — document the chosen backend clearly.
     - **Path Traversal Protection (`sanitize_path`)**: sanitize every relative file/directory component extracted from torrent metadata (reject `..`, drive letters `C:`, UNC paths `\\`, leading slashes, Windows reserved names, control chars) and verify the canonicalized/joined destination stays strictly inside the target Downloads directory.
     - Expose real-time status snapshots (`id`, `name`, `total_bytes`, `downloaded_bytes`, `progress_pct`, `speed_bytes_per_sec`, `peers`, `seeds`, `state`: `initializing | downloading | paused | completed | cancelled | error`) and `pause(id)`, `resume(id)`, `cancel(id)`.
  2. **Internal `magnet:` & `.torrent` Routing (`crates/browser-app/src/main.rs`, `download_manager.rs`, `ipc.rs`)**:
     - In `navigation_handler` (and Omnibox navigation), intercept `magnet:` URIs, **block** OS shell execution (`return false`), and route them internally to `torrent-core`.
     - Detect `.torrent` downloads (or user-selected local `.torrent` files via file picker / Downloads Drawer input) and hand them to `torrent-core`.
     - Persist non-incognito torrent download history in SQLite `downloads` (Incognito torrents stay in RAM only).
  3. **Downloads Drawer Torrent UI (`ui/chrome/index.html`, `styles.css`, `app.js`)**:
     - Add a compact bar in the Downloads Drawer to paste a `magnet:` link or pick a `.torrent` file.
     - Render active/completed torrent items with progress bar (`%`), speed (`MB/s`), `peers / seeds` badge, total size, and **Pause / Resume / Cancel / Open Folder** controls.
- **Concrete Deliverables & Files to Create/Modify**:
  - `Cargo.toml` (add `"crates/torrent-core"` to workspace `members`)
  - `crates/torrent-core/Cargo.toml`, `crates/torrent-core/src/lib.rs`, `crates/torrent-core/src/sanitize.rs` (plus unit tests for `sanitize_path`, magnet URI parsing, `.torrent` parsing, state transitions)
  - `crates/browser-app/Cargo.toml` (add `torrent-core` dependency)
  - `crates/browser-app/src/download_manager.rs`, `crates/browser-app/src/ipc.rs`, `crates/browser-app/src/main.rs` (intercept `magnet:` in `navigation_handler` without OS shell execution, wire `.torrent` & `magnet:` to `torrent-core`, stream progress events)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Downloads Drawer `magnet:` input, `.torrent` picker, torrent progress/peers/speed/Pause/Resume/Cancel UI)
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test -p torrent-core` pass with 0 errors.
  - Unit tests explicitly verify:
    - `sanitize_path` blocks `../../Windows/System32/evil.dll`, `C:\evil.exe`, `\\server\share\x`, `CON`, and null/control chars, confining all output strictly inside the Downloads directory.
    - Magnet URI parser validates `magnet:?xt=urn:btih:...` and rejects malformed/non-magnet strings.
    - Pause/Resume/Cancel state transitions work cleanly without panics.
  - Live app verification:
    - Clicking or pasting a `magnet:` link into Omnibox or Downloads Drawer routes internally to `torrent-core` and does **not** launch any external Windows torrent client or OS shell prompt.
    - Downloads Drawer displays the torrent item with progress, speed (`MB/s`), peer count, and working Pause/Resume/Cancel buttons.

---

### [x] Task 18: Settings v3 Consolidation & Security Review of New IPC/Path Surfaces
- **Assigned Agent**: `agency-backend-architect` + `agency-frontend-developer`
- **Spec Requirements**:
  - `"Hoàn thiện Settings v3 (số luồng tải mặc định, lọc ảnh nhỏ, Unlock Copy mặc định) & rà soát bảo mật các bề mặt mới."`
  - `"Khi di chuột vào khung <video> trên trang (tùy chọn bật/tắt trong Settings)..."`
  - `"Thêm translate_target_lang (mặc định 'vi' — Tiếng Việt, hỗ trợ vi, en, ja, ko, zh-CN, fr, de, es, th, ...) vào SQLite settings và dropdown chọn ngôn ngữ trong #panel-settings."`
- **Description**:
  Consolidate all v3 user preferences into SQLite `storage` + `#panel-settings` UI and perform a thorough security hardening pass across all new v3 IPC, command-spawning, and filesystem surfaces:
  1. **Settings v3 Persistence (`crates/storage/src/models.rs`, `crates/storage/src/lib.rs`)**:
     - Ensure `BrowserSettings` includes and persists all v3 settings with safe defaults and bounds clamping:
       - `download_threads: u8` (default `8`, clamped `1..=16`)
       - `media_min_image_kb: u32` (default `4`, e.g. `0..=10240`)
       - `default_unlock_copy: bool` (default `false`)
       - `floating_video_btn_enabled: bool` (default `true`)
       - `translate_target_lang: String` (default `"vi"`, allowlisted codes)
     - Add unit tests verifying round-trip SQLite persistence and out-of-range clamping (e.g., `download_threads = 0` or `99` clamped to `1..=16`).
  2. **Settings v3 UI (`ui/chrome/index.html`, `styles.css`, `app.js`, `crates/browser-app/src/ipc.rs`, `main.rs`)**:
     - Expose all 5 v3 settings in `#panel-settings`:
       - Default download thread count (`1–16` slider/number input)
       - Minimum image size filter (`KB`)
       - Default Unlock Copy toggle
       - Floating Video Download Button toggle
       - Translate target language dropdown
     - Ensure changes save immediately to SQLite and propagate live to active components (`downloader-core`, `media_sniffer`, `tab_manager`, `translator`).
  3. **Security Audit & Hardening Pass across all v3 Surfaces (`crates/downloader-core`, `crates/torrent-core`, `crates/browser-app`)**:
     - Verify every new `IpcCommand` validates its payload (URL schemes strictly `http`/`https` or `magnet:` where expected; no `file://` or `javascript:` injection; numeric bounds checked).
     - Verify **zero** `cmd.exe` / PowerShell invocations for downloads, translation, ffmpeg remuxing, or opening files (`ShellExecuteW` only for opening completed files; direct `Command::new(...)` with arg arrays for `curl.exe`/`ffmpeg`).
     - Verify `curl.exe` calls enforce `--proto` / `--proto-redir` restrictions (`=https` for translator, `=http,https` for downloader) and prevent argument injection (e.g., `--` before URL or validated `http://`/`https://` prefix so URLs cannot start with `-`).
     - Verify `sanitize_filename` (`downloader-core`) and `sanitize_path` (`torrent-core`) prevent path traversal outside the Downloads directory.
     - Verify translation popup and Media Drawer / Downloads Drawer UI escape all untrusted page strings (`textContent` / proper HTML escaping) to prevent XSS in Top Chrome or injected overlays.
     - Verify Incognito windows never persist downloads, torrents, or history to SQLite.
- **Concrete Deliverables & Files to Create/Modify**:
  - `crates/storage/src/models.rs` & `crates/storage/src/lib.rs` (all 5 v3 settings + bounds clamping + unit tests)
  - `crates/browser-app/src/ipc.rs` & `crates/browser-app/src/main.rs` (Settings v3 IPC wiring + security validation fixes)
  - `ui/chrome/index.html`, `ui/chrome/styles.css`, `ui/chrome/app.js` (Settings v3 controls + XSS-safe rendering verification)
  - Security review checklist notes / targeted fixes in `downloader-core`, `torrent-core`, `media_sniffer.rs`, `translator.rs`, `download_manager.rs`
- **QA Verification Criteria (`agency-evidence-collector`)**:
  - `cargo check --workspace` and `cargo test --workspace` pass 100% with 0 failures.
  - Unit tests confirm all 5 v3 settings persist across SQLite reopen and clamp invalid values (`download_threads` outside `1..=16`, invalid `translate_target_lang`).
  - Security regression tests pass for: URL scheme rejection, `curl.exe` `--` / prefix argument-injection safety, `sanitize_filename` & `sanitize_path` traversal rejection, and `magnet:` OS-shell blocking.
  - Live app verification: modify all 5 v3 settings in `#panel-settings`, restart BrowserRust, and verify every setting persists and takes effect immediately.

---

## Quality & Verification Gates
- [ ] Every task (Tasks 13–18) passes `cargo check --workspace` and relevant `cargo test` suites.
- [ ] Every task is verified with real execution evidence (test output, logs, or screenshots) by `agency-evidence-collector` before moving to the next task.
- [ ] No background daemon processes left running after QA checks.
- [ ] Zero `cmd.exe` shell execution for downloads, torrents, or translation; all path and IPC boundaries audited.
- [ ] Phase 4 verification (`agency-performance-benchmarker` & `agency-reality-checker`) measures v3 binary size, startup time, RAM usage, and end-to-end feature correctness before final sign-off.
