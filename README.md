# mangadl — Trình Tải & Đọc Manga / Webtoon Thuần Rust

**mangadl** (v2.0.0) là ứng dụng desktop và web server độc lập viết hoàn toàn bằng **Rust**, hỗ trợ phân tích liên kết truyện tranh tự động, tải song song tốc độ cao, đóng gói đa định dạng và đọc offline mượt mà ngay trong giao diện tích hợp.

---

## Tính năng chính

- **Phân tích liên kết đa nguồn (`mangadl-extractors`)**
  - **Universal Extractor**: Tự động phân loại trang (Series, Chapter đơn, Gallery phân trang, Listing, AgeGate/Cloudflare) và trích xuất ảnh từ hầu hết trang truyện/webtoon.
  - **Nguồn chuyên biệt**: Hỗ trợ API **MangaDex** và **Webtoons** (kèm xử lý Referer chống lỗi `403`).
  - **Leo thang trình duyệt khi bị chặn**: Tự động chuyển sang **WebView2 tích hợp** (Windows) hoặc **Chromium CDP (`mangadl-browser`)** khi gặp trang render bằng JS, cổng tuổi hoặc Anti-Bot.
- **Tải song song an toàn (`mangadl-downloader`)**
  - Quản lý hàng đợi theo thời gian thực qua **Server-Sent Events (SSE)**.
  - Giới hạn kết nối đồng thời, tự động thử lại khi lỗi mạng, kiểm tra trùng ảnh bằng **SHA-256** và **Circuit-Breaker** ngắt sớm khi site chặn IP.
- **Đóng gói đa định dạng (`mangadl-media`)**
  - Xuất **Thư mục ảnh**, **`.cbz`**, **`.zip`**, hoặc **`.pdf`**.
- **Thư viện & Trình đọc Offline (`mangadl-library`, `app/static/reader.html`)**
  - Hỗ trợ chế độ cuộn dọc (**Webtoon**) và lật trang (**Manga**), toàn màn hình, chuyển chapter nhanh và lưu lịch sử đọc bằng **SQLite (`mangadl-db`)**.
- **Cập nhật giao diện OTA không cần build lại `.exe`**
  - Nhánh `ui` đóng gói riêng `app/static/**` qua GitHub Actions ([publish-ui.yml](.github/workflows/publish-ui.yml)) lên tag `ui-latest`; ứng dụng tự đồng bộ giao diện mới ngay khi khởi động.

---

## Kiến trúc Workspace

```text
.
├── app/
│   └── static/                  # Giao diện Web / WebView2 (HTML, CSS, ES Modules, SVG)
├── rust/
│   ├── Cargo.toml               # Rust Workspace (edition 2024)
│   ├── app/                     # Binary chính (Axum server, WebView2 desktop host, UI OTA)
│   └── crates/
│       ├── mangadl-core/        # Đường dẫn, cấu hình, bảo mật & chuẩn lỗi
│       ├── mangadl-db/          # Lưu trữ SQLite (cài đặt, hàng đợi, lịch sử)
│       ├── mangadl-cookies/     # Quản lý & nhập/xuất cookie phiên đăng nhập
│       ├── mangadl-extractors/  # Bộ phân loại trang & trích xuất danh sách chapter/ảnh
│       ├── mangadl-browser/     # Pool trình duyệt Chromium qua CDP
│       ├── mangadl-downloader/  # Tải cuốn chiếu song song, SHA-256 dedup & SSE
│       ├── mangadl-library/     # Lập chỉ mục thư viện truyện đã tải
│       └── mangadl-media/       # Xử lý ảnh & đóng gói Folder / CBZ / ZIP / PDF
├── installer/                   # Cấu hình đóng gói bộ cài Windows
└── .github/workflows/
    ├── build-windows.yml        # Build & phát hành binary Windows
    └── publish-ui.yml           # Đóng gói OTA UI bundle (chạy khi push nhánh ui)
```

---

## Cài đặt & Khởi chạy

### Yêu cầu
- **Rust toolchain** (hỗ trợ Rust edition 2024) nếu build từ mã nguồn.
- Trên Windows: **Microsoft Edge WebView2 Runtime** (thường đã cài sẵn trên Windows 10/11) để chạy chế độ cửa sổ desktop và vượt chặn tương tác.

### Build & Chạy từ mã nguồn

```bash
cd rust
cargo run -p mangadl
```

Build bản phát hành tối ưu kích thước (`opt-level = "z"`, `lto = "thin"`, `strip = true`):

```bash
cd rust
cargo build --release -p mangadl
```

### Chạy bằng Docker

```bash
docker compose up -d
```

---

## Kiểm thử

Chạy toàn bộ unit test và integration test trong Rust workspace:

```bash
cd rust
cargo test --workspace
```

---

## Quy trình phát triển giao diện (OTA)

- **Thay đổi logic backend / Rust**: phát triển trên nhánh `main` (kích hoạt [build-windows.yml](.github/workflows/build-windows.yml)).
- **Thay đổi giao diện (`app/static/**`)**: phát triển và push lên nhánh `ui` để [publish-ui.yml](.github/workflows/publish-ui.yml) tự động đóng gói `ui-latest` mà không cần build lại binary Windows.
