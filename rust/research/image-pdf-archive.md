# Research: Image Validation, Thumbnails, ZIP/CBZ, XML & PDF Export (Pure Rust)

- **Target Units:** `image-validate` (`app/services/validate.py`), `exporter-archive` (`app/services/exporter.py`), plus `slugify_vi` / `sanitize_filename` / `make_chapter_slug` in `core-errors-config`
- **Target Triple:** `x86_64-pc-windows-msvc` (ADR-007, ADR-008 — standalone pure-Rust `mangadl.exe`, zero C/Python external runtime dependencies)

## 1. Recommended Crate Matrix
- `image = "0.25"` (`default-features = false, features = ["jpeg", "png", "webp", "gif", "bmp"]`): Image decode, Lanczos3 resize, JPEG Q82/Q95 encode.
- `zenavif` (or `rav1d-safe` + `zenavif-parse`): Pure-Rust AVIF decode without requiring C `libdav1d` / Meson / Ninja / NASM on Windows.
- `sha2` + `hex`: SHA-256 hex digest matching `hashlib.sha256(data).hexdigest()`.
- `fs4`: Cross-platform disk free space (`fs4::available_space`).
- `tempfile`: Same-parent `.part` atomic write + `sync_all()` + retry-safe `persist()`.
- `zip`: `SimpleFileOptions::default().compression_method(CompressionMethod::Stored)` + `large_file(true)` when >= 4GiB.
- `quick-xml`: Indented `ComicInfo.xml` UTF-8 generation (`BytesText::new` escaping).
- `lopdf`: Direct `/DCTDecode` lossless JPEG pass-through + `APP14` CMYK `/Decode` handling + `/FlateDecode` RGB PNG + white `(255, 255, 255)` alpha flattening (avoid `lopdf::xobject::image`, which composites alpha on black).
- `unicode-normalization` + `unicode-properties`: `đ->d`/`Đ->D` -> NFKD -> strip `Mn` -> ASCII lowercase -> `-` collapse -> Windows reserved name check (`_item` -> `-item`).

## 2. Critical Semantic Traps
1. **AVIF decoding without C toolchain:** Never enable `image/avif-native` (`dav1d-sys`); use pure-Rust `zenavif` or fallback gracefully.
2. **Thumbnail vs PDF Alpha Flattening:** Thumbnails flatten alpha onto `#0f1115` `(15, 17, 21)`; PDFs flatten alpha onto pure white `(255, 255, 255)`.
3. **Tall Webtoon Heights:** Keep `Limits::max_image_height = None` while retaining `max_alloc` limit so `1200x35000` webtoon strips decode cleanly.
4. **Windows Atomic Replace:** Put `.part` file in `dest.parent()`, `sync_all()`, and retry `persist` briefly on `PermissionDenied` (`os error 5`).
5. **JpegEncoder:** Only accepts `Rgb8`/`Luma8`/`Cmyk`; always flatten `RGBA`/`LA` to `Rgb8` first.

## 3. Sources
- `image`: https://crates.io/crates/image
- `zenavif`: https://crates.io/crates/zenavif
- `lopdf`: https://crates.io/crates/lopdf
- `zip`: https://crates.io/crates/zip
- `quick-xml`: https://crates.io/crates/quick-xml
- `unicode-normalization`: https://crates.io/crates/unicode-normalization
- `fs4`: https://crates.io/crates/fs4
