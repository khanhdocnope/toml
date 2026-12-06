use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, GenericImageView, ImageFormat, ImageReader, Rgb, RgbImage};
use mangadl_core::errors::{AppError, ErrorCode};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use tempfile::Builder;

#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedImage {
    pub ext: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub sha256: String,
    pub reading_mode: String,
}

pub fn detect_image_ext(data: &[u8]) -> Option<&'static str> {
    if data.len() < 6 {
        return None;
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Some("jpg");
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if matches!(&data[..6], b"GIF87a" | b"GIF89a") {
        return Some("gif");
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("webp");
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        let end = data.len().min(32);
        if data[8..end]
            .windows(4)
            .any(|w| w == b"avif" || w == b"avis")
        {
            return Some("avif");
        }
    }
    None
}

fn format_to_ext(fmt: ImageFormat) -> Option<&'static str> {
    match fmt {
        ImageFormat::Jpeg => Some("jpg"),
        ImageFormat::Png => Some("png"),
        ImageFormat::WebP => Some("webp"),
        ImageFormat::Avif => Some("avif"),
        ImageFormat::Gif => Some("gif"),
        ImageFormat::Bmp => Some("bmp"),
        _ => None,
    }
}

pub fn validate_image_bytes(
    data: &[u8],
    reading_mode: &str,
    min_width: u32,
    min_bytes: usize,
    min_area: u64,
) -> Result<ValidatedImage, AppError> {
    if data.is_empty() {
        return Err(AppError::new(ErrorCode::InvalidImage).with_detail("Empty image payload"));
    }

    let mut ext = detect_image_ext(data);
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| {
            AppError::new(ErrorCode::InvalidImage).with_detail(format!("Unreadable image: {e}"))
        })?;
    let guessed = reader.format();
    let img = reader.decode().map_err(|e| {
        AppError::new(ErrorCode::InvalidImage)
            .with_detail(format!("Corrupt or unreadable image: {e}"))
    })?;

    if ext.is_none() {
        ext = guessed.and_then(format_to_ext);
    }
    let Some(final_ext) = ext else {
        return Err(AppError::new(ErrorCode::InvalidImage).with_detail("Unsupported image format"));
    };

    let (width, height) = img.dimensions();
    let byte_len = data.len();
    let area = (width as u64) * (height as u64);

    if (width < min_width || byte_len < min_bytes) && area < min_area {
        return Err(AppError::new(ErrorCode::InvalidImage).with_detail(format!(
            "Filtered junk image ({width}x{height}, {byte_len} bytes, area={area})"
        )));
    }

    let sha256 = hex::encode(Sha256::digest(data));
    Ok(ValidatedImage {
        ext: final_ext.to_string(),
        width,
        height,
        bytes: byte_len,
        sha256,
        reading_mode: reading_mode.to_string(),
    })
}

pub fn check_disk_space(path: &Path, min_free_bytes: u64) -> Result<u64, AppError> {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if let Some(parent) = probe.parent() {
            if parent == probe {
                break;
            }
            probe = parent.to_path_buf();
        } else {
            break;
        }
    }
    let free = fs4::available_space(&probe).map_err(|e| {
        AppError::new(ErrorCode::DiskFull).with_detail(format!("Disk probe failed: {e}"))
    })?;
    if free < min_free_bytes {
        let free_mb = free / (1024 * 1024);
        let req_mb = min_free_bytes / (1024 * 1024);
        return Err(AppError::new(ErrorCode::DiskFull)
            .with_detail(format!("Free {free_mb} MB < required {req_mb} MB")));
    }
    Ok(free)
}

#[cfg(target_os = "windows")]
fn win_long_path(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy();
    if s.len() >= 240 && !s.starts_with(r"\\?\") && !s.starts_with(r"\\") {
        PathBuf::from(format!(r"\\?\{s}"))
    } else {
        abs
    }
}

#[cfg(not(target_os = "windows"))]
fn win_long_path(p: &Path) -> PathBuf {
    p.to_path_buf()
}

pub fn write_bytes_atomic(dest_path: &Path, data: &[u8]) -> std::io::Result<PathBuf> {
    let target = win_long_path(dest_path);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let stem = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");

    let mut tmp = Builder::new()
        .prefix(&format!(".{stem}."))
        .suffix(".part")
        .tempfile_in(parent)?;

    use std::io::Write;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;

    let temp_path = tmp.into_temp_path();
    let mut last_err = None;
    for attempt in 0..5 {
        match temp_path.persist(&target) {
            Ok(()) => return Ok(dest_path.to_path_buf()),
            Err(e) => {
                if e.error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 {
                    let _ = std::fs::remove_file(&target);
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    // persist consumed TempPath on error! Wait: PersistError returns TempPath in e.path!
                    return persist_retry(e.path, &target, attempt + 1).map(|_| dest_path.to_path_buf());
                }
                last_err = Some(e.error);
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("Atomic persist failed")))
}

fn persist_retry(
    mut temp_path: tempfile::TempPath,
    dest_path: &Path,
    start_attempt: usize,
) -> std::io::Result<PathBuf> {
    for attempt in start_attempt..5 {
        let _ = std::fs::remove_file(dest_path);
        match temp_path.persist(dest_path) {
            Ok(()) => return Ok(dest_path.to_path_buf()),
            Err(e) => {
                temp_path = e.path;
                if attempt == 4 {
                    return Err(e.error);
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }
    unreachable!()
}

pub fn flatten_alpha_to_rgb(img: &DynamicImage, bg: [u8; 3]) -> RgbImage {
    match img.color() {
        ColorType::Rgba8 | ColorType::Rgba16 | ColorType::Rgba32F | ColorType::La8 | ColorType::La16 => {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            let mut out = RgbImage::new(w, h);
            for (x, y, px) in rgba.enumerate_pixels() {
                let a = px[3] as u16;
                let inv = 255_u16 - a;
                let r = ((px[0] as u16 * a + bg[0] as u16 * inv + 127) / 255) as u8;
                let g = ((px[1] as u16 * a + bg[1] as u16 * inv + 127) / 255) as u8;
                let b = ((px[2] as u16 * a + bg[2] as u16 * inv + 127) / 255) as u8;
                out.put_pixel(x, y, Rgb([r, g, b]));
            }
            out
        }
        _ => img.to_rgb8(),
    }
}

pub fn generate_thumbnail(
    src_path: &Path,
    thumb_path: &Path,
    target_width: u32,
) -> Result<PathBuf, AppError> {
    if !src_path.is_file() {
        return Err(AppError::new(ErrorCode::InvalidImage)
            .with_detail(format!("Source image not found: {}", src_path.display())));
    }
    let raw = std::fs::read(src_path).map_err(|e| {
        AppError::new(ErrorCode::InvalidImage).with_detail(format!("Read error: {e}"))
    })?;
    let img = ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .map_err(|e| AppError::new(ErrorCode::InvalidImage).with_detail(e.to_string()))?
        .decode()
        .map_err(|e| AppError::new(ErrorCode::InvalidImage).with_detail(e.to_string()))?;

    let mut rgb = flatten_alpha_to_rgb(&img, [15, 17, 21]); // #0f1115 dark background
    let (w, h) = rgb.dimensions();
    if w > 0 && w > target_width && target_width > 0 {
        let new_h = ((h as f64) * (target_width as f64 / w as f64))
            .round()
            .max(1.0) as u32;
        rgb = image::imageops::resize(&rgb, target_width, new_h, FilterType::Lanczos3);
    }

    let mut buf = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut buf, 82);
    enc.encode_image(&DynamicImage::ImageRgb8(rgb))
        .map_err(|e| AppError::new(ErrorCode::InvalidImage).with_detail(e.to_string()))?;

    write_bytes_atomic(thumb_path, &buf).map_err(|e| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("Write thumb failed: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_pixel(w, h, Rgb([20, 140, 210]));
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn validates_magic_bytes_narrow_webtoon_and_thumbnail() {
        assert_eq!(detect_image_ext(b"\xff\xd8\xff\xe0abc"), Some("jpg"));
        assert_eq!(
            detect_image_ext(b"\x89PNG\r\n\x1a\nabc"),
            Some("png")
        );
        assert_eq!(detect_image_ext(b"RIFF1234WEBP"), Some("webp"));
        assert_eq!(detect_image_ext(b"\x00\x00\x00\x1cftypavif\x00\x00"), Some("avif"));

        // Narrow tall webtoon slice (<300px wide, >=90,000 px^2 area) must pass
        let tall = make_png(220, 600);
        let res = validate_image_bytes(&tall, "vertical", 300, 30720, 90000).unwrap();
        assert_eq!(res.ext, "png");
        assert_eq!(res.width, 220);

        // Small icon fails
        let small = make_png(64, 64);
        assert!(validate_image_bytes(&small, "paged", 300, 30720, 90000).is_err());

        // Atomic write & thumbnail
        let tmp = std::env::temp_dir().join("mangadl_validate_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src.png");
        let mut rgba = RgbaImage::new(500, 500);
        for p in rgba.pixels_mut() {
            *p = image::Rgba([255, 0, 0, 128]);
        }
        let mut png_rgba = Vec::new();
        DynamicImage::ImageRgba8(rgba)
            .write_to(&mut Cursor::new(&mut png_rgba), ImageFormat::Png)
            .unwrap();
        write_bytes_atomic(&src, &png_rgba).unwrap();

        let thumb = tmp.join("thumb.jpg");
        generate_thumbnail(&src, &thumb, 240).unwrap();
        let thumb_bytes = std::fs::read(&thumb).unwrap();
        assert_eq!(detect_image_ext(&thumb_bytes), Some("jpg"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn write_bytes_atomic_handles_long_paths_over_260_chars() {
        let dir = tempfile::TempDir::new().unwrap();
        let long_a = "a".repeat(120);
        let long_b = "b".repeat(120);
        let dest = dir.path().join(long_a).join(long_b).join("0001.jpg");
        assert!(dest.to_string_lossy().len() > 260);
        write_bytes_atomic(&dest, b"hello-long-path").unwrap();
        let read_back = std::fs::read(win_long_path(&dest)).unwrap();
        assert_eq!(read_back, b"hello-long-path");
    }
}
