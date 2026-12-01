use crate::validate::{detect_image_ext, flatten_alpha_to_rgb, write_bytes_atomic};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, ImageReader};
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use mangadl_core::errors::{AppError, ErrorCode};
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use tempfile::Builder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "avif", "gif", "bmp"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComicInfo {
    pub series: String,
    pub title: String,
    pub number: String,
    pub web: String,
    pub manga: String,
}

pub fn build_comic_info_xml(page_count: usize, info: &ComicInfo) -> Result<Vec<u8>, AppError> {
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 2);
    let err_map = |e: std::io::Error| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("XML error: {e}"))
    };

    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(err_map)?;

    let mut root = BytesStart::new("ComicInfo");
    root.push_attribute(("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance"));
    root.push_attribute(("xmlns:xsd", "http://www.w3.org/2001/XMLSchema"));
    writer.write_event(Event::Start(root)).map_err(err_map)?;

    let manga_val = if info.manga.trim().is_empty() {
        "Yes"
    } else {
        info.manga.as_str()
    };
    let count_str = page_count.to_string();
    let fields = [
        ("Series", info.series.as_str()),
        ("Title", info.title.as_str()),
        ("Number", info.number.as_str()),
        ("PageCount", count_str.as_str()),
        ("Web", info.web.as_str()),
        ("Manga", manga_val),
    ];

    for (tag, val) in fields {
        writer
            .write_event(Event::Start(BytesStart::new(tag)))
            .map_err(err_map)?;
        if !val.is_empty() {
            writer
                .write_event(Event::Text(BytesText::new(val)))
                .map_err(err_map)?;
        }
        writer
            .write_event(Event::End(BytesEnd::new(tag)))
            .map_err(err_map)?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("ComicInfo")))
        .map_err(err_map)?;
    Ok(writer.into_inner().into_inner())
}

fn sorted_existing_files(image_files: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = image_files.iter().filter(|p| p.is_file()).cloned().collect();
    files.sort();
    files
}

fn write_zip_atomic<F>(output_path: &Path, writer_fn: F) -> Result<PathBuf, AppError>
where
    F: FnOnce(&mut ZipWriter<std::fs::File>) -> Result<(), AppError>,
{
    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("Create dir failed: {e}"))
    })?;
    let stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("export");

    let tmp = Builder::new()
        .prefix(&format!(".{stem}."))
        .suffix(".part")
        .tempfile_in(parent)
        .map_err(|e| {
            AppError::new(ErrorCode::ExportFailed).with_detail(format!("Temp file failed: {e}"))
        })?;

    let (file, temp_path) = tmp.into_parts();
    let mut zw = ZipWriter::new(file);
    if let Err(e) = writer_fn(&mut zw) {
        drop(zw);
        let _ = temp_path.close();
        return Err(e);
    }
    let file = zw.finish().map_err(|e| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("Zip finish failed: {e}"))
    })?;
    let _ = file.sync_all();

    let _ = std::fs::remove_file(output_path);
    temp_path.persist(output_path).map_err(|e| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("Zip persist failed: {}", e.error))
    })?;
    Ok(output_path.to_path_buf())
}

pub fn export_to_zip(image_files: &[PathBuf], output_path: &Path) -> Result<PathBuf, AppError> {
    let valid = sorted_existing_files(image_files);
    write_zip_atomic(output_path, |zw| {
        for img in &valid {
            let name = img
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("page.jpg");
            let bytes = std::fs::read(img).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Read image failed: {e}"))
            })?;
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Stored)
                .large_file(bytes.len() >= u32::MAX as usize);
            zw.start_file(name, opts).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Zip entry failed: {e}"))
            })?;
            zw.write_all(&bytes).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Zip write failed: {e}"))
            })?;
        }
        Ok(())
    })
}

pub fn export_to_cbz(
    image_files: &[PathBuf],
    output_path: &Path,
    comic_info: Option<&ComicInfo>,
) -> Result<PathBuf, AppError> {
    let valid = sorted_existing_files(image_files);
    let default_info = ComicInfo {
        manga: "Yes".to_string(),
        ..Default::default()
    };
    let info = comic_info.unwrap_or(&default_info);
    let xml_bytes = build_comic_info_xml(valid.len(), info)?;

    write_zip_atomic(output_path, |zw| {
        for img in &valid {
            let name = img
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("page.jpg");
            let bytes = std::fs::read(img).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Read image failed: {e}"))
            })?;
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Stored)
                .large_file(bytes.len() >= u32::MAX as usize);
            zw.start_file(name, opts).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("CBZ entry failed: {e}"))
            })?;
            zw.write_all(&bytes).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("CBZ write failed: {e}"))
            })?;
        }
        let xml_opts =
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zw.start_file("ComicInfo.xml", xml_opts).map_err(|e| {
            AppError::new(ErrorCode::ExportFailed).with_detail(format!("ComicInfo entry failed: {e}"))
        })?;
        zw.write_all(&xml_bytes).map_err(|e| {
            AppError::new(ErrorCode::ExportFailed).with_detail(format!("ComicInfo write failed: {e}"))
        })?;
        Ok(())
    })
}

struct JpegInfo {
    width: u32,
    height: u32,
    components: u8,
    adobe_transform: Option<u8>,
}

fn parse_jpeg_info(data: &[u8]) -> Option<JpegInfo> {
    if data.len() < 4 || !data.starts_with(b"\xff\xd8") {
        return None;
    }
    let mut i = 2usize;
    let mut adobe_transform: Option<u8> = None;
    while i + 3 < data.len() {
        if data[i] != 0xff {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xff {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 || marker == 0x00 {
            continue;
        }
        if i + 1 >= data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        let payload = &data[i + 2..i + seg_len];
        if marker == 0xee && payload.len() >= 12 && &payload[..5] == b"Adobe" {
            adobe_transform = Some(payload[11]);
        }
        if matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3) && payload.len() >= 6 {
            let h = u16::from_be_bytes([payload[1], payload[2]]) as u32;
            let w = u16::from_be_bytes([payload[3], payload[4]]) as u32;
            let components = payload[5];
            return Some(JpegInfo {
                width: w,
                height: h,
                components,
                adobe_transform,
            });
        }
        i += seg_len;
    }
    None
}

fn encode_page_jpeg(raw_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32, u8, Option<u8>), AppError> {
    if detect_image_ext(raw_bytes) == Some("jpg")
        && let Some(info) = parse_jpeg_info(raw_bytes)
        && info.width > 0
        && info.height > 0
        && matches!(info.components, 1 | 3 | 4)
    {
        return Ok((
            raw_bytes.to_vec(),
            info.width,
            info.height,
            info.components,
            info.adobe_transform,
        ));
    }

    let img = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| AppError::new(ErrorCode::ExportFailed).with_detail(e.to_string()))?
        .decode()
        .map_err(|e| AppError::new(ErrorCode::ExportFailed).with_detail(e.to_string()))?;

    let (w, h) = img.dimensions();
    // Flatten any alpha onto pure white (255, 255, 255) for PDF pages
    let rgb = flatten_alpha_to_rgb(&img, [255, 255, 255]);
    let mut jpeg_buf = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut jpeg_buf, 95);
    enc.encode_image(&DynamicImage::ImageRgb8(rgb))
        .map_err(|e| AppError::new(ErrorCode::ExportFailed).with_detail(e.to_string()))?;

    Ok((jpeg_buf, w, h, 3, None))
}

pub fn export_to_pdf(image_files: &[PathBuf], output_path: &Path) -> Result<PathBuf, AppError> {
    let valid = sorted_existing_files(image_files);
    if valid.is_empty() {
        return Err(
            AppError::new(ErrorCode::ExportFailed).with_detail("No valid images to export to PDF")
        );
    }

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<Object> = Vec::with_capacity(valid.len());

    for img_path in &valid {
        let raw_bytes = std::fs::read(img_path).map_err(|e| {
            AppError::new(ErrorCode::ExportFailed).with_detail(format!("Read image failed: {e}"))
        })?;
        let (jpeg_bytes, w, h, components, adobe_transform) = encode_page_jpeg(&raw_bytes)?;

        let color_space = match components {
            1 => "DeviceGray",
            4 => "DeviceCMYK",
            _ => "DeviceRGB",
        };

        let mut img_dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => w as i64,
            "Height" => h as i64,
            "ColorSpace" => color_space,
            "BitsPerComponent" => 8_i64,
            "Filter" => "DCTDecode",
        };
        if components == 4 && matches!(adobe_transform, Some(0) | Some(2)) {
            img_dict.set(
                "Decode",
                vec![
                    1.into(),
                    0.into(),
                    1.into(),
                    0.into(),
                    1.into(),
                    0.into(),
                    1.into(),
                    0.into(),
                ],
            );
        }
        let img_stream = Stream::new(img_dict, jpeg_bytes);
        let img_id = doc.add_object(img_stream);

        let content = Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new(
                    "cm",
                    vec![
                        (w as f32).into(),
                        0.into(),
                        0.into(),
                        (h as f32).into(),
                        0.into(),
                        0.into(),
                    ],
                ),
                Operation::new("Do", vec![Object::Name(b"Im0".to_vec())]),
                Operation::new("Q", vec![]),
            ],
        };
        let content_bytes = content.encode().map_err(|e| {
            AppError::new(ErrorCode::ExportFailed).with_detail(format!("PDF encode error: {e}"))
        })?;
        let content_id = doc.add_object(Stream::new(Dictionary::new(), content_bytes));

        let resources = dictionary! {
            "XObject" => dictionary! {
                "Im0" => img_id,
            }
        };
        let page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), (w as i64).into(), (h as i64).into()],
            "Resources" => resources,
            "Contents" => content_id,
        };
        let page_id = doc.add_object(page);
        page_ids.push(page_id.into());
    }

    let pages_dict = dictionary! {
        "Type" => "Pages",
        "Kids" => page_ids.clone(),
        "Count" => page_ids.len() as i64,
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages_dict));

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.compress();

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes).map_err(|e| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("PDF write error: {e}"))
    })?;

    write_bytes_atomic(output_path, &pdf_bytes).map_err(|e| {
        AppError::new(ErrorCode::ExportFailed).with_detail(format!("PDF persist error: {e}"))
    })
}

pub fn collect_chapter_images(chapter_folder: &Path) -> Vec<PathBuf> {
    if !chapter_folder.is_dir() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(chapter_folder)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
                    .unwrap_or(false)
        })
        .collect();
    out.sort();
    out
}

pub fn export_chapter(
    chapter_folder: &Path,
    output_dir: &Path,
    chapter_slug: &str,
    formats: &[String],
    comic_info: Option<&ComicInfo>,
    keep_original_images: bool,
) -> Result<HashMap<String, PathBuf>, AppError> {
    let mut clean_formats: Vec<String> = formats
        .iter()
        .map(|f| f.trim().to_ascii_lowercase())
        .filter(|f| !f.is_empty())
        .collect();
    if clean_formats.is_empty() {
        clean_formats.push("folder".to_string());
    }

    let images = collect_chapter_images(chapter_folder);
    let mut results = HashMap::new();
    let exports_dir = output_dir.join("_exports");
    let mut format_set = HashSet::new();

    for fmt in &clean_formats {
        format_set.insert(fmt.clone());
        match fmt.as_str() {
            "folder" => {
                results.insert("folder".to_string(), chapter_folder.to_path_buf());
            }
            "zip" => {
                if images.is_empty() {
                    return Err(AppError::new(ErrorCode::ExportFailed)
                        .with_detail(format!("No images found in {}", chapter_folder.display())));
                }
                let out = exports_dir.join(format!("{chapter_slug}.zip"));
                export_to_zip(&images, &out)?;
                results.insert("zip".to_string(), out);
            }
            "cbz" => {
                if images.is_empty() {
                    return Err(AppError::new(ErrorCode::ExportFailed)
                        .with_detail(format!("No images found in {}", chapter_folder.display())));
                }
                let out = exports_dir.join(format!("{chapter_slug}.cbz"));
                export_to_cbz(&images, &out, comic_info)?;
                results.insert("cbz".to_string(), out);
            }
            "pdf" => {
                if images.is_empty() {
                    return Err(AppError::new(ErrorCode::ExportFailed)
                        .with_detail(format!("No images found in {}", chapter_folder.display())));
                }
                let out = exports_dir.join(format!("{chapter_slug}.pdf"));
                export_to_pdf(&images, &out)?;
                results.insert("pdf".to_string(), out);
            }
            other => {
                return Err(AppError::new(ErrorCode::ExportFailed)
                    .with_detail(format!("Unsupported export format: {other}")));
            }
        }
    }

    if !keep_original_images && !format_set.contains("folder") && chapter_folder.exists() {
        let _ = std::fs::remove_dir_all(chapter_folder);
    }

    Ok(results)
}

pub fn export_merged_zip(chapter_files: &[PathBuf], output_path: &Path) -> Result<PathBuf, AppError> {
    let valid: Vec<PathBuf> = chapter_files.iter().filter(|p| p.is_file()).cloned().collect();
    if valid.is_empty() {
        return Err(AppError::new(ErrorCode::ExportFailed)
            .with_detail("No chapter files available for merged export"));
    }

    write_zip_atomic(output_path, |zw| {
        let mut used_names: HashMap<String, usize> = HashMap::new();
        for f in &valid {
            let base_name = f
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("chapter.cbz")
                .to_string();
            let count = used_names.entry(base_name.clone()).or_insert(0);
            *count += 1;
            let arcname = if *count == 1 {
                base_name
            } else {
                let p = Path::new(&base_name);
                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("chapter");
                let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
                if ext.is_empty() {
                    format!("{stem}_{}", *count)
                } else {
                    format!("{stem}_{}.{ext}", *count)
                }
            };
            let bytes = std::fs::read(f).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Read error: {e}"))
            })?;
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Stored)
                .large_file(bytes.len() >= u32::MAX as usize);
            zw.start_file(&arcname, opts).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Zip start error: {e}"))
            })?;
            zw.write_all(&bytes).map_err(|e| {
                AppError::new(ErrorCode::ExportFailed).with_detail(format!("Zip write error: {e}"))
            })?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
    use std::io::Read;
    use zip::ZipArchive;

    #[test]
    fn exports_zip_cbz_pdf_and_merged_cleanly() {
        let tmp = std::env::temp_dir().join("mangadl_exporter_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let ch_dir = tmp.join("ch-001");
        std::fs::create_dir_all(&ch_dir).unwrap();

        let p1 = ch_dir.join("0001.jpg");
        let p2 = ch_dir.join("0002.png");
        let p3 = ch_dir.join("0003.webp");

        let mut buf1 = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(400, 600, Rgb([10, 20, 30])))
            .write_to(&mut Cursor::new(&mut buf1), ImageFormat::Jpeg)
            .unwrap();
        std::fs::write(&p1, buf1).unwrap();

        let mut buf2 = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(400, 600, Rgba([50, 100, 200, 128])))
            .write_to(&mut Cursor::new(&mut buf2), ImageFormat::Png)
            .unwrap();
        std::fs::write(&p2, buf2).unwrap();

        let mut buf3 = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(400, 600, Rgb([80, 150, 90])))
            .write_to(&mut Cursor::new(&mut buf3), ImageFormat::WebP)
            .unwrap();
        std::fs::write(&p3, buf3).unwrap();

        let out_dir = tmp.join("series");
        let info = ComicInfo {
            series: "Hiệp Sĩ & Rồng".into(),
            title: "Chương 1".into(),
            number: "1".into(),
            web: "https://example.test/1".into(),
            manga: "Yes".into(),
        };

        let exported = export_chapter(
            &ch_dir,
            &out_dir,
            "chapter-001",
            &["cbz".into(), "zip".into(), "pdf".into()],
            Some(&info),
            true,
        )
        .unwrap();
        assert!(exported["cbz"].is_file());
        assert!(exported["zip"].is_file());
        assert!(exported["pdf"].is_file());
        assert!(ch_dir.is_dir());

        // Inspect CBZ ComicInfo.xml & STORED method
        let f = std::fs::File::open(&exported["cbz"]).unwrap();
        let mut za = ZipArchive::new(f).unwrap();
        assert_eq!(za.len(), 4);
        let mut xml = String::new();
        za.by_name("ComicInfo.xml")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert!(xml.contains("Hiệp Sĩ &amp; Rồng"));
        assert!(xml.contains("<PageCount>3</PageCount>"));

        // Verify PDF signature & non-empty
        let pdf_bytes = std::fs::read(&exported["pdf"]).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        let merged = tmp.join("merged.zip");
        export_merged_zip(&[exported["cbz"].clone(), exported["cbz"].clone()], &merged).unwrap();
        let za_m = ZipArchive::new(std::fs::File::open(&merged).unwrap()).unwrap();
        assert_eq!(za_m.len(), 2);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
