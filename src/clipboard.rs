use crate::desktop::window_hwnd;
use crate::storage::Storage;
use base64::{engine::general_purpose::STANDARD, Engine};
use clipboard_win::{formats::CF_DIB, raw, Clipboard};
use gpui::{App, ClipboardEntry as SystemEntry, Image, ImageFormat, Window};
use std::collections::HashSet;
use std::io::Cursor;
use std::num::NonZeroU32;
use std::sync::Arc;
use windows_sys::Win32::Foundation::HWND;

const MAX_THUMB_WIDTH: u32 = 500;
const MAX_THUMB_HEIGHT: u32 = 248;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ClipboardEntry {
    pub content: String,
    pub timestamp: chrono::DateTime<chrono::Local>,
    pub id: usize,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ClipboardImage>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ClipboardImage {
    mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thumb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
}

fn format_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Gif => "gif",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Svg => "svg",
        ImageFormat::Webp => "webp",
        ImageFormat::Tiff => "tiff",
        _ => "bin",
    }
}

fn content_key(mime: &str, bytes: &[u8]) -> String {
    // 128-bit FNV-1a hash + length for deterministic content-addressed filenames.
    const OFFSET_BASIS: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut hash = OFFSET_BASIS;
    for &byte in mime.as_bytes().iter().chain(&[0xff]).chain(bytes) {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}_{}", bytes.len())
}

fn create_thumbnail(format: ImageFormat, bytes: &[u8]) -> Option<Vec<u8>> {
    if format == ImageFormat::Svg {
        return None;
    }
    let decoded = image::load_from_memory(bytes).ok()?;
    if decoded.width() <= MAX_THUMB_WIDTH && decoded.height() <= MAX_THUMB_HEIGHT {
        return None;
    }
    let resized = decoded.thumbnail(MAX_THUMB_WIDTH, MAX_THUMB_HEIGHT);
    drop(decoded);
    let mut out = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

fn store_image_files(
    format: ImageFormat,
    mime: &str,
    bytes: &[u8],
    storage: &Storage,
) -> Option<(String, Option<String>)> {
    let key = content_key(mime, bytes);
    let file = format!("{key}.{}", format_extension(format));
    storage.save_image(&file, bytes).ok()?;
    let thumb = create_thumbnail(format, bytes).and_then(|thumb_bytes| {
        let thumb_name = format!("{key}_thumb.png");
        storage.save_image(&thumb_name, &thumb_bytes).ok()?;
        Some(thumb_name)
    });
    Some((file, thumb))
}

impl ClipboardImage {
    pub fn from_image(image: &Image, storage: Option<&Storage>) -> Self {
        let mime = image.format.mime_type().to_owned();
        if let Some((file, thumb)) =
            storage.and_then(|storage| store_image_files(image.format, &mime, &image.bytes, storage))
        {
            Self {
                mime,
                file: Some(file),
                thumb,
                data: None,
            }
        } else {
            Self {
                mime,
                file: None,
                thumb: None,
                data: Some(STANDARD.encode(&image.bytes)),
            }
        }
    }

    pub fn migrate(&mut self, storage: &Storage) -> bool {
        if self.file.is_some() {
            return false;
        }
        let Some(b64) = self.data.as_deref() else {
            return false;
        };
        let Some(format) = ImageFormat::from_mime_type(&self.mime) else {
            return false;
        };
        let Ok(bytes) = STANDARD.decode(b64) else {
            return false;
        };
        let Some((file, thumb)) = store_image_files(format, &self.mime, &bytes, storage) else {
            return false;
        };
        self.file = Some(file);
        self.thumb = thumb;
        self.data = None;
        true
    }

    pub fn referenced_files(&self) -> impl Iterator<Item = &str> {
        self.file.as_deref().into_iter().chain(self.thumb.as_deref())
    }

    pub fn cache_key(&self) -> Option<&str> {
        self.thumb.as_deref().or(self.file.as_deref())
    }

    pub fn load_thumbnail(&self, storage: Option<&Storage>) -> Option<Arc<Image>> {
        if let (Some(thumb), Some(storage)) = (&self.thumb, storage) {
            if let Ok(bytes) = storage.load_image(thumb) {
                return Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
            }
        }
        self.load_full(storage)
    }

    pub fn load_full(&self, storage: Option<&Storage>) -> Option<Arc<Image>> {
        let format = ImageFormat::from_mime_type(&self.mime)?;
        if let (Some(file), Some(storage)) = (&self.file, storage) {
            if let Ok(bytes) = storage.load_image(file) {
                return Some(Arc::new(Image::from_bytes(format, bytes)));
            }
        }
        let bytes = STANDARD.decode(self.data.as_deref()?).ok()?;
        Some(Arc::new(Image::from_bytes(format, bytes)))
    }

    pub fn matches(&self, other: &Image) -> bool {
        if self.mime != other.format.mime_type() {
            return false;
        }
        if let Some(file) = &self.file {
            let expected = format!(
                "{}.{}",
                content_key(&self.mime, &other.bytes),
                format_extension(other.format)
            );
            return file == &expected;
        }
        self.data
            .as_deref()
            .is_some_and(|data| data == STANDARD.encode(&other.bytes))
    }

    pub fn to_portable(&self, storage: Option<&Storage>) -> Self {
        if self.data.is_some() {
            return self.clone();
        }
        let data = self
            .file
            .as_deref()
            .and_then(|file| storage?.load_image(file).ok())
            .map(|bytes| STANDARD.encode(bytes));
        Self {
            mime: self.mime.clone(),
            file: None,
            thumb: None,
            data,
        }
    }
}

pub struct ClipboardMonitor {
    pub history: Vec<ClipboardEntry>,
    sequence: Option<NonZeroU32>,
    next_id: usize,
}

impl ClipboardMonitor {
    pub fn new(mut history: Vec<ClipboardEntry>) -> Self {
        // Older files can contain duplicate IDs after deletions.
        for (id, entry) in history.iter_mut().enumerate() {
            entry.id = id;
        }
        Self {
            next_id: history.len(),
            sequence: None,
            history,
        }
    }

    pub fn migrate_images(&mut self, storage: &Storage) -> bool {
        let mut migrated = false;
        for entry in &mut self.history {
            if let Some(image) = &mut entry.image {
                migrated |= image.migrate(storage);
            }
        }
        migrated
    }

    pub fn export_portable(&self, storage: Option<&Storage>) -> Vec<ClipboardEntry> {
        self.history
            .iter()
            .map(|entry| ClipboardEntry {
                content: entry.content.clone(),
                timestamp: entry.timestamp,
                id: entry.id,
                pinned: entry.pinned,
                image: entry
                    .image
                    .as_ref()
                    .map(|image| image.to_portable(storage)),
            })
            .collect()
    }

    pub fn capture(&mut self, storage: Option<&Storage>, cx: &App) -> bool {
        let sequence = clipboard_win::seq_num();
        if sequence.is_none() || sequence == self.sequence {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        self.sequence = sequence;
        let content = item.text().unwrap_or_default();
        let image = item.into_entries().find_map(|entry| match entry {
            SystemEntry::Image(image) => Some(image),
            _ => None,
        });
        if content.is_empty() && image.is_none() {
            return false;
        }
        if self.history.last().is_some_and(|last| {
            last.content.replace("\r\n", "\n") == content
                && match (&last.image, &image) {
                    (None, None) => true,
                    (Some(last_img), Some(curr_img)) => last_img.matches(curr_img),
                    _ => false,
                }
        }) {
            return false;
        }
        self.history.push(ClipboardEntry {
            content,
            timestamp: chrono::Local::now(),
            id: self.next_id,
            pinned: false,
            image: image.as_ref().map(|image| ClipboardImage::from_image(image, storage)),
        });
        self.next_id += 1;
        true
    }

    pub fn copy_entry(
        &mut self,
        id: usize,
        storage: Option<&Storage>,
        window: &Window,
    ) -> Result<(), String> {
        let entry = self
            .history
            .iter()
            .find(|entry| entry.id == id)
            .ok_or("记录已删除")?;
        let hwnd =
            window_hwnd(window).map_err(|error| format!("无法获取 Windows 窗口句柄：{error}"))?;
        if let Some(image) = &entry.image {
            let image = image.load_full(storage).ok_or("图片数据无法读取")?;
            write_image(&image, hwnd)?;
        } else {
            let _clipboard = Clipboard::new_for(hwnd).map_err(|error| error.to_string())?;
            raw::empty().map_err(|error| error.to_string())?;
            raw::set_string_with(&entry.content, clipboard_win::options::NoClear)
                .map_err(|error| error.to_string())?;
        }
        self.sequence = clipboard_win::seq_num();
        Ok(())
    }

    pub fn import(
        &mut self,
        mut incoming: Vec<ClipboardEntry>,
        storage: Option<&Storage>,
    ) -> usize {
        if let Some(storage) = storage {
            for entry in &mut incoming {
                if let Some(image) = &mut entry.image {
                    image.migrate(storage);
                }
            }
        }
        // IDs are local to each history file. Deduplicate by time and content.
        let accepted: Vec<_> = {
            let mut known: HashSet<_> = self.history.iter().map(ClipboardEntry::key).collect();
            incoming
                .iter()
                .map(|entry| known.insert(entry.key()))
                .collect()
        };
        let previous_count = self.history.len();
        for (mut entry, accepted) in incoming.into_iter().zip(accepted) {
            if accepted {
                entry.id = self.next_id;
                self.next_id += 1;
                self.history.push(entry);
            }
        }
        self.history.sort_by_key(|entry| entry.timestamp);
        self.history.len() - previous_count
    }
}

fn write_image(image: &Image, hwnd: HWND) -> Result<(), String> {
    let clipboard_format = |name| {
        raw::register_format(name)
            .map(NonZeroU32::get)
            .ok_or_else(|| format!("无法注册剪贴板格式 {name}"))
    };
    let native_format = match image.format {
        ImageFormat::Svg => Some(clipboard_format("image/svg+xml")?),
        ImageFormat::Gif => Some(clipboard_format("GIF")?),
        ImageFormat::Jpeg => Some(clipboard_format("JFIF")?),
        _ => None,
    };

    let mut png = Vec::new();
    let mut bmp = Vec::new();
    let png_format = if image.format == ImageFormat::Svg {
        None
    } else {
        let raster = image::load_from_memory(image.bytes()).map_err(|error| error.to_string())?;
        if image.format != ImageFormat::Png {
            raster
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|error| error.to_string())?;
        }
        let rgb = raster.into_rgb8();
        image::codecs::bmp::BmpEncoder::new(&mut bmp)
            .encode(
                &rgb,
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|error| error.to_string())?;
        Some(clipboard_format("PNG")?)
    };

    let _clipboard = Clipboard::new_for(hwnd).map_err(|error| error.to_string())?;
    raw::empty().map_err(|error| error.to_string())?;
    if let Some(format) = native_format {
        raw::set_without_clear(format, image.bytes()).map_err(|error| error.to_string())?;
    }
    if let Some(format) = png_format {
        let png = if image.format == ImageFormat::Png {
            image.bytes()
        } else {
            &png
        };
        raw::set_without_clear(format, png).map_err(|error| error.to_string())?;
        // CF_DIB uses the BMP data without the 14-byte file header.
        let dib = bmp.get(14..).ok_or("BMP 编码失败")?;
        raw::set_without_clear(CF_DIB, dib).map_err(|error| error.to_string())?;
    }
    Ok(())
}

impl ClipboardEntry {
    fn key(&self) -> (chrono::DateTime<chrono::Local>, &str, Option<(&str, &str)>) {
        (
            self.timestamp,
            &self.content,
            self.image.as_ref().map(|image| {
                (
                    image.mime.as_str(),
                    image
                        .file
                        .as_deref()
                        .or(image.data.as_deref())
                        .unwrap_or(""),
                )
            }),
        )
    }
}
