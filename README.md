# 📚 Webtoon & Manga Downloader (Universal & Multi-Platform)

Ứng dụng tải truyện tranh trực tuyến (Webtoon, Manga, Manhwa, Manhua) vạn năng, hiệu năng cao, xây dựng trên nền tảng **Python FastAPI** bất đồng bộ và giao diện Web UI hiện đại (Glassmorphism dark theme), tích hợp sẵn trình đọc truyện offline.

Hỗ trợ chạy **đa nền tảng không giới hạn** (Windows, macOS, Linux, Docker, NAS/Synology, VPS, Raspberry Pi, điện thoại/tablet).

---

## ✨ Tính năng nổi bật

- 🌐 **Hỗ trợ Vạn Năng (Universal Scraper - Không giới hạn nguồn)**:
  - **Mọi trang web truyện trên thế giới**: Tự động nhận diện cấu trúc trang, tìm kiếm danh sách chương và cào toàn bộ ảnh của chương (hỗ trợ lazy-loading `data-src`, `data-original`, `srcset`,...).
  - **Trang chuyên dụng**:
    - **Webtoons.com**: Hỗ trợ chuẩn chính thức, tự động vượt Referer bảo mật chống lỗi 403.
    - **MangaDex.org**: Tích hợp REST API v5, chọn lọc đa ngôn ngữ, lấy ảnh chất lượng cao qua mạng lưới At-Home server.
    - **Các trang Scanlation & WordPress Madara**: Asura Scans, Flame Comics, Reaper Scans, ManhwaClan,...
    - **Các trang truyện tiếng Việt**: NetTruyen, TruyenQQ, CuuTruyen, BlogTruyen,...
  - **Kiến trúc Plugin Module**: Dễ dàng bổ sung extractor chuyên biệt nếu muốn tinh chỉnh sâu.
- 📦 **Xuất đa định dạng**:
  - **Folder ảnh**: Lưu toàn bộ ảnh truyện đánh số thứ tự trong từng thư mục chương.
  - **.CBZ**: Đóng gói chuẩn Comic Book Archive cho các app đọc truyện như Tachiyomi, Mihon, CDisplayEx.
  - **.ZIP**: File nén chuẩn ZIP thông dụng.
  - **.PDF**: Tự động ghép nối ảnh thành tài liệu PDF chất lượng cao.
- ⚡ **Tải bất đồng bộ siêu tốc & An toàn**:
  - Giới hạn số lượng request đồng thời bằng `asyncio.Semaphore`, tránh bị block IP.
  - Tự động thử lại (retry backoff) khi mạng chập chờn.
- 📊 **Tiến trình thời gian thực (SSE)**:
  - Cập nhật % tiến độ từng ảnh và từng chương qua Server-Sent Events trực tiếp lên giao diện.
- 📖 **Trình đọc truyện Offline tích hợp**:
  - **Webtoon Mode**: Cuộn dọc liên tục mượt mà.
  - **Manga Mode**: Lật từng trang ngang với phím mũi tên hoặc click chuột.
  - Phóng to/thu nhỏ, toàn màn hình, chuyển chương nhanh.
- 🗂️ **Quản lý thư viện**:
  - Quản lý các bộ truyện đã tải, dung lượng, định dạng và đọc trực tiếp từ trình duyệt.

---

## 🚀 Hướng dẫn khởi chạy Đa Nền Tảng

### Cách 1: Chạy trực tiếp với Python (Windows / macOS / Linux)

1. **Cài đặt thư viện phụ thuộc**:
   ```bash
   pip install -r requirements.txt
   ```
2. **Khởi chạy ứng dụng**:
   - **Windows**: Chạy file `run.bat` (hoặc `python run.py`)
   - **Linux / macOS**: Chạy `./run.sh` (hoặc `python3 run.py`)
3. Mở trình duyệt truy cập: **`http://localhost:8000`**

---

### Cách 2: Triển khai với Docker & Docker Compose (Mọi hệ điều hành, VPS, NAS, Server)

Chạy 1 lệnh duy nhất:
```bash
docker compose up -d
```
Ứng dụng sẽ tự động build và chạy trên cổng `8000`. Toàn bộ truyện tải về sẽ được mount trực tiếp vào thư mục `./downloads` trên máy tính của bạn.

---

### Cách 3: Truy cập từ xa qua điện thoại hoặc máy tính bảng

Server tự động bind vào `0.0.0.0:8000`, do đó bạn có thể mở trình duyệt trên điện thoại hoặc máy tính bảng trong cùng mạng Wi-Fi/LAN và truy cập:
```text
http://<IP-may-tinh-cua-ban>:8000
```
Giao diện đã được thiết kế responsive 100% phù hợp với cả màn hình điện thoại di động và máy tính bảng.

---

## 📁 Cấu trúc thư mục

```text
web_toon_dowloader/
├── app/
│   ├── config.py              # Cấu hình downloads, concurrency, user-agent
│   ├── main.py                # Server FastAPI & REST API Endpoints
│   ├── extractors/            # Module trích xuất dữ liệu truyện
│   │   ├── base.py            # BaseExtractor & Data Models
│   │   ├── generic.py         # Universal Extractor cho MỌI website truyện
│   │   ├── mangadex.py        # MangaDex API Extractor
│   │   └── webtoons.py        # Webtoons.com Extractor
│   ├── services/              # Tầng xử lý nghiệp vụ
│   │   ├── downloader.py      # Async Downloader với retry & SSE stream
│   │   ├── exporter.py        # Đóng gói Folder, .cbz, .zip, .pdf
│   │   └── library.py         # Quản lý truyện đã tải & phục vụ Reader
│   └── static/                # Giao diện người dùng
│       ├── index.html         # Trang tải truyện chính
│       ├── library.html       # Thư viện truyện offline
│       ├── reader.html        # Trình đọc truyện offline
│       ├── css/               # style.css, reader.css
│       └── js/                # app.js, progress.js, reader.js
├── downloads/                 # Thư mục lưu trữ truyện tải về
├── tests/                     # Bộ kiểm thử tự động
├── Dockerfile                 # Đóng gói container Docker đa nền tảng
├── docker-compose.yml         # Triển khai 1-click Docker
├── run.bat                    # Script khởi chạy nhanh trên Windows
├── run.sh                     # Script khởi chạy nhanh trên Linux/macOS
├── requirements.txt           # Danh sách thư viện Python
├── run.py                     # Entrypoint chạy Uvicorn
└── README.md
```

---

## 🧪 Chạy kiểm thử tự động

```bash
python -m pytest tests
```
Toàn bộ 17 test cases sẽ chạy và xác minh tính toàn vẹn của hệ thống.
