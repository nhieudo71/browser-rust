# Kế hoạch Triển khai Dự án: BrowserRust

- **Đặc tả gốc:** `project-specs/browser-setup.md`
- **Kiến trúc mục tiêu:** Hướng A — Rust Core (`tao` + `wry` Multi-WebView) + `adblock-rust` + `rusqlite`
- **Môi trường đã xác nhận:** `rustc 1.99.1`, `cargo 1.99.1` (Windows)
- **Quy trình điều phối:** `/agency-agents-orchestrator` (4 Phase, kiểm soát chất lượng Dev ↔ QA theo từng task)

---

## 1. Phân công Agency Agents

| Agency Agent | Vai trò | Trách nhiệm & Đầu ra (Deliverables) |
| :--- | :--- | :--- |
| `agency-agents-orchestrator` | Điều phối trưởng | Điều phối 4 Phase, kiểm soát Quality Gate, quản lý retry (tối đa 3 lần/task) khi QA trả về FAIL. |
| `agency-senior-project-manager` | Quản lý dự án | Chuyển `project-specs/browser-setup.md` thành danh sách task chi tiết tại `project-tasks/browser-tasklist.md` đúng phạm vi MVP. |
| `agency-ux-architect` | Kiến trúc sư hệ thống & UX | Thiết kế cấu trúc Cargo workspace, giao thức IPC (`Rust ↔ Top Chrome UI`), layout 2 lớp WebView tại `project-docs/browser-architecture.md`. |
| `agency-rapid-prototyper` | Dựng khung PoC | Khởi tạo Cargo workspace, dựng cửa sổ `tao` + `wry` chạy thử mở được trang web trên Windows WebView2. |
| `agency-backend-architect` | Kỹ sư lõi Rust | Xây dựng `adblock-core` (`adblock-rust`), `storage` (`rusqlite`), Multi-WebView Tab Manager, WebView2 `WebResourceRequested` interceptor & cosmetic CSS injector. |
| `agency-frontend-developer` | Kỹ sư giao diện Shell | Xây dựng Top Chrome UI (HTML/CSS/JS): Tab bar, Omnibox, nút Back/Forward/Reload, Adblock counter badge, panel Bookmarks/History/Settings. |
| `agency-evidence-collector` | QA kiểm thử từng task | Kiểm thử sau mỗi task: chạy `cargo test`, mở app thật, thu thập bằng chứng (log/screenshot) để kết luận `PASS` hoặc `FAIL`. |
| `agency-performance-benchmarker` | Kỹ sư hiệu năng | Đo cold start time, RAM (idle & 5 tabs), độ trễ lọc `adblock-rust` (µs/request) và tỷ lệ chặn quảng cáo. |
| `agency-reality-checker` | Nghiệm thu cuối | Kiểm tra chéo toàn bộ bằng chứng QA và test end-to-end các kịch bản thực tế trước khi chốt hoàn thành. |

---

## 2. Cấu trúc Thư mục Dự kiến

```text
BrowserRust/
├── Cargo.toml                  # Cargo workspace root
├── project-specs/
│   └── browser-setup.md        # Đặc tả yêu cầu gốc
├── project-tasks/
│   └── browser-tasklist.md     # Danh sách task (Phase 1)
├── project-docs/
│   ├── implementation-plan.md  # File kế hoạch này
│   └── browser-architecture.md # Tài liệu kiến trúc & IPC (Phase 2)
├── crates/
│   ├── adblock-core/           # Engine chặn quảng cáo (adblock-rust + EasyList)
│   ├── storage/                # Lưu trữ SQLite (Bookmarks, History, Settings)
│   └── browser-app/            # Ứng dụng chính (tao + wry Multi-WebView + IPC)
└── ui/
    └── chrome/                 # Giao diện Top Chrome (HTML/CSS/JS)
```

---

## 3. Chi tiết Lộ trình 4 Phase

### Phase 1: Phân tích & Lập Tasklist
- **Người thực hiện:** `agency-senior-project-manager`
- **Công việc:** Đọc `project-specs/browser-setup.md`, phân rã thành các task nguyên tử, rõ tiêu chí nghiệm thu.
- **Đầu ra:** `project-tasks/browser-tasklist.md`

### Phase 2: Thiết kế Kiến trúc Kỹ thuật & UX
- **Người thực hiện:** `agency-ux-architect`
- **Công việc:**
  - Chốt schema JSON cho IPC giữa `ui/chrome` và `browser-app`.
  - Thiết kế layout 2 lớp: Top Chrome WebView (chiều cao cố định ~76px) + Content WebView (co giãn theo kích thước cửa sổ).
  - Thiết kế schema SQLite cho `bookmarks`, `history`, `settings`.
- **Đầu ra:** `project-docs/browser-architecture.md`

### Phase 3: Vòng lặp Dev ↔ QA (Task-by-Task)
Mỗi task phải qua vòng **`Dev Implement` → `agency-evidence-collector (QA)` → `PASS`** mới được chuyển tiếp:

1. **Task 1 — Khởi tạo Workspace & PoC Cửa sổ (`agency-rapid-prototyper`)**
   - Tạo `Cargo.toml` workspace, dựng cửa sổ `tao` + `wry` mở được 1 URL mặc định.
   - *QA:* `cargo run` mở cửa sổ không crash, hiển thị trang web.
2. **Task 2 — Module `adblock-core` (`agency-backend-architect`)**
   - Tích hợp crate `adblock`, nạp bộ lọc EasyList/EasyPrivacy, cung cấp API kiểm tra URL & lấy CSS cosmetic filter.
   - *QA:* `cargo test -p adblock-core` pass các case chặn domain quảng cáo/tracker và cho phép domain sạch.
3. **Task 3 — Module `storage` (`agency-backend-architect`)**
   - Tích hợp `rusqlite` với các bảng `bookmarks`, `history`, `settings` + API CRUD.
   - *QA:* `cargo test -p storage` pass toàn bộ CRUD & persistence tests.
4. **Task 4 — Giao diện Top Chrome UI (`agency-frontend-developer`)**
   - Xây dựng `ui/chrome` gồm: Tab bar (mở/đóng/chuyển tab), Omnibox (URL + tìm kiếm), Back/Forward/Reload, Adblock badge + toggle, Drawer Bookmarks/History.
   - *QA:* Kiểm tra hiển thị UI gọn đẹp, không vỡ layout khi resize.
5. **Task 5 — Multi-WebView Tab Manager & IPC (`agency-backend-architect`)**
   - Kết nối Top Chrome UI với Rust core qua IPC; hỗ trợ tạo/đóng/chuyển nhiều tab Content WebView và resize đồng bộ theo cửa sổ.
   - *QA:* Mở 3+ tab, chuyển qua lại, đóng tab, resize cửa sổ mượt mà.
6. **Task 6 — Tích hợp Chặn Quảng cáo vào WebView2 (`agency-backend-architect`)**
   - Gắn `WebResourceRequested` interceptor gọi `adblock-core` để hủy request quảng cáo trước khi tải; inject CSS cosmetic filter khi tải trang; đẩy số lượng quảng cáo đã chặn lên Adblock badge.
   - *QA:* Mở trang web có quảng cáo thật, xác nhận số đếm tăng và quảng cáo biến mất.
7. **Task 7 — Tích hợp Storage & Hoàn thiện (`agency-backend-architect` + `agency-frontend-developer`)**
   - Nối History tự động lưu khi điều hướng, thêm/xóa Bookmarks, bật/tắt Adblock lưu vào Settings.
   - *QA:* Tắt app mở lại vẫn còn Bookmarks, History và cấu hình Adblock.

### Phase 4: Kiểm thử Tích hợp & Đo Hiệu năng
- **`agency-performance-benchmarker`**: Đo thời gian khởi động, RAM khi idle và khi mở 5 tab, tốc độ xử lý mỗi request của `adblock-core`.
- **`agency-reality-checker`**: Kiểm thử end-to-end toàn bộ luồng sử dụng, xác minh không có lỗi nghiêm trọng trước khi bàn giao.
