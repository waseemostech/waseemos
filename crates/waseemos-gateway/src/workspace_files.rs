//! Actual bounded workspace file inspection and terminal image pixels.
use base64::Engine;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub directory: bool,
    pub bytes: u64,
}
pub struct FileView {
    pub path: PathBuf,
    pub entries: Vec<FileEntry>,
    pub selected: usize,
    pub text: String,
    pub image: Option<image::RgbImage>,
}
impl FileView {
    pub fn empty(path: PathBuf) -> Self {
        Self {
            path,
            entries: Vec::new(),
            selected: 0,
            text: String::new(),
            image: None,
        }
    }
}
#[derive(Clone)]
pub struct ImageAttachment {
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub name: String,
    pub base64: String,
    pub mime: String,
    pub thumbnail: image::RgbImage,
}
pub fn browse(root: &Path, path: &Path) -> Result<FileView, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(&root) {
        return Err("Stay inside the configured workspace".into());
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&path)
        .map_err(|e| e.to_string())?
        .take(1001)
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        entries.push(FileEntry {
            name: entry.file_name().to_string_lossy().into(),
            path: entry.path(),
            directory: meta.is_dir(),
            bytes: meta.len(),
        });
    }
    if entries.len() > 1000 {
        return Err("Directory exceeds the 1000-entry display limit".into());
    }
    entries.sort_by(|a, b| {
        b.directory
            .cmp(&a.directory)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(FileView {
        path,
        entries,
        selected: 0,
        text: String::new(),
        image: None,
    })
}
pub fn inspect(root: &Path, path: &Path) -> Result<FileView, String> {
    let resolved = path.canonicalize().map_err(|e| e.to_string())?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !resolved.starts_with(&root) {
        return Err("File is outside the configured workspace".into());
    }
    if resolved.is_dir() {
        return browse(&root, &resolved);
    }
    let meta = std::fs::metadata(&resolved).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Preview requires a regular file".into());
    }
    if meta.len() > 16 * 1024 * 1024 {
        return Err("Preview limit is 16 MiB".into());
    }
    let mut view = browse(&root, resolved.parent().ok_or("File has no parent")?)?;
    view.selected = view
        .entries
        .iter()
        .position(|e| e.path == resolved)
        .unwrap_or(0);
    let bytes = std::fs::read(&resolved).map_err(|e| e.to_string())?;
    if image::guess_format(&bytes).is_ok() {
        let image = decode(&bytes)?;
        view.image = Some(image.thumbnail(320, 200).to_rgb8());
        view.text = format!(
            "{} · {} × {} · {} bytes",
            resolved.file_name().unwrap_or_default().to_string_lossy(),
            image.width(),
            image.height(),
            meta.len()
        );
    } else {
        if bytes.len() > 256 * 1024 {
            return Err("Text preview limit is 256 KiB".into());
        }
        view.text = String::from_utf8(bytes)
            .map_err(|_| "Binary file: use a supported image or UTF-8 text")?;
    }
    Ok(view)
}
fn decode(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|e| e.to_string())
}
pub fn attachment(root: &Path, path: &Path) -> Result<ImageAttachment, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("Attachment must be inside the configured workspace".into());
    }
    let metadata = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Image attachment requires a regular file".into());
    }
    if metadata.len() > 16 * 1024 * 1024 {
        return Err("Image input exceeds 16 MiB".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let original = decode(&bytes)?;
    let (width, height) = (original.width(), original.height());
    let image = original.thumbnail(width.min(1024), height.min(1024));
    let mut output = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 80)
        .encode_image(&image.to_rgb8())
        .map_err(|e| e.to_string())?;
    if output.len() > 600 * 1024 {
        return Err("Compressed image exceeds the gateway message budget".into());
    }
    Ok(ImageAttachment {
        width,
        height,
        bytes: bytes.len() as u64,
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        base64: base64::engine::general_purpose::STANDARD.encode(output),
        mime: "image/jpeg".into(),
        thumbnail: image
            .thumbnail(image.width().min(160), image.height().min(100))
            .to_rgb8(),
    })
}
