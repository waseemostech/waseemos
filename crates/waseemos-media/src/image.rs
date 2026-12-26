//! Image processing utilities.
//!
//! Provides thumbnail generation, format conversion, EXIF stripping,
//! and base64 encoding for AI API transmission.

use base64::Engine;
use image::{DynamicImage, GenericImageView, ImageFormat as ImgFmt, ImageReader};
use std::io::Cursor;
use std::path::Path;
use thiserror::Error;

/// Image processing errors.
#[derive(Error, Debug)]
pub enum ImageError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Image decoding error: {0}")]
    Decoding(#[from] image::ImageError),

    #[error("Invalid format: {0}")]
    InvalidFormat(String),

    #[error("Resize error: {0}")]
    Resize(String),

    #[error("Invalid thumbnail options: {0}")]
    InvalidOptions(String),
}

/// Supported image formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Gif,
    Webp,
    Bmp,
    Tiff,
}

impl ImageFormat {
    /// Convert to image crate format.
    fn to_img_fmt(self) -> ImgFmt {
        match self {
            Self::Jpeg => ImgFmt::Jpeg,
            Self::Png => ImgFmt::Png,
            Self::Gif => ImgFmt::Gif,
            Self::Webp => ImgFmt::WebP,
            Self::Bmp => ImgFmt::Bmp,
            Self::Tiff => ImgFmt::Tiff,
        }
    }

    /// Get file extension.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
        }
    }

    /// Get MIME type.
    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Bmp => "image/bmp",
            Self::Tiff => "image/tiff",
        }
    }

    /// Parse an image format name (case-insensitive) as used by tool inputs.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "png" => Some(Self::Png),
            "gif" => Some(Self::Gif),
            "webp" => Some(Self::Webp),
            "bmp" => Some(Self::Bmp),
            "tiff" | "tif" => Some(Self::Tiff),
            _ => None,
        }
    }
}

/// Options for thumbnail generation.
#[derive(Debug, Clone)]
pub struct ThumbnailOptions {
    /// Maximum width.
    pub max_width: u32,
    /// Maximum height.
    pub max_height: u32,
    /// Output format.
    pub format: ImageFormat,
    /// JPEG quality (0-100).
    pub quality: u8,
    /// Maintain aspect ratio.
    pub maintain_aspect: bool,
}

impl Default for ThumbnailOptions {
    fn default() -> Self {
        Self {
            max_width: 1024,
            max_height: 1024,
            format: ImageFormat::Jpeg,
            quality: 85,
            maintain_aspect: true,
        }
    }
}

/// Image processing utilities.
pub struct ImageProcessor;

impl ImageProcessor {
    /// Create a new image processor.
    pub fn new() -> Self {
        Self
    }

    /// Load an image from a file path.
    pub async fn load<P: AsRef<Path>>(path: P) -> Result<DynamicImage, ImageError> {
        let path = path.as_ref().to_path_buf();
        let img = tokio::task::spawn_blocking(move || ImageReader::open(path)?.decode())
            .await
            .map_err(|e| ImageError::Resize(format!("Task join error: {}", e)))??;

        Ok(img)
    }

    /// Load an image from bytes.
    pub fn from_bytes(data: &[u8]) -> Result<DynamicImage, ImageError> {
        let img = image::load_from_memory(data)?;
        Ok(img)
    }

    /// Generate a thumbnail from an image.
    pub async fn thumbnail(
        &self,
        img: &DynamicImage,
        options: ThumbnailOptions,
    ) -> Result<Vec<u8>, ImageError> {
        if options.max_width == 0 || options.max_height == 0 {
            return Err(ImageError::InvalidOptions(
                "Dimensions must be greater than zero".into(),
            ));
        }
        if options.quality > 100 {
            return Err(ImageError::InvalidOptions(
                "JPEG quality must be between 0 and 100".into(),
            ));
        }
        let img = img.clone();

        let result = tokio::task::spawn_blocking(move || {
            let resized = if options.maintain_aspect {
                img.resize(
                    options.max_width,
                    options.max_height,
                    image::imageops::FilterType::Lanczos3,
                )
            } else {
                img.resize_exact(
                    options.max_width,
                    options.max_height,
                    image::imageops::FilterType::Lanczos3,
                )
            };

            let mut buf = Cursor::new(Vec::new());

            match options.format {
                ImageFormat::Jpeg => {
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, options.quality)
                        .encode_image(&resized.to_rgb8())?;
                }
                _ => {
                    resized.write_to(&mut buf, options.format.to_img_fmt())?;
                }
            }

            Ok::<_, ImageError>(buf.into_inner())
        })
        .await
        .map_err(|e| ImageError::Resize(format!("Task join error: {}", e)))??;

        Ok(result)
    }

    /// Convert image to base64 string.
    pub async fn to_base64(
        &self,
        img: &DynamicImage,
        format: ImageFormat,
    ) -> Result<String, ImageError> {
        let bytes = self.to_bytes(img, format).await?;
        Ok(base64::engine::general_purpose::STANDARD.encode(&bytes))
    }

    /// Convert image to bytes.
    pub async fn to_bytes(
        &self,
        img: &DynamicImage,
        format: ImageFormat,
    ) -> Result<Vec<u8>, ImageError> {
        let img = img.clone();

        let result = tokio::task::spawn_blocking(move || {
            let mut buf = Cursor::new(Vec::new());
            img.write_to(&mut buf, format.to_img_fmt())?;
            Ok::<_, ImageError>(buf.into_inner())
        })
        .await
        .map_err(|e| ImageError::Resize(format!("Task join error: {}", e)))??;

        Ok(result)
    }

    /// Strip EXIF metadata from an image (for privacy).
    pub async fn strip_exif<P: AsRef<Path>>(&self, input: P, output: P) -> Result<(), ImageError> {
        let input = input.as_ref().to_path_buf();
        let output = output.as_ref().to_path_buf();

        tokio::task::spawn_blocking(move || {
            let img = ImageReader::open(&input)?.decode()?;
            img.save(&output)?;
            Ok::<_, ImageError>(())
        })
        .await
        .map_err(|e| ImageError::Resize(format!("Task join error: {}", e)))??;

        Ok(())
    }

    /// Get image dimensions.
    pub fn dimensions(img: &DynamicImage) -> (u32, u32) {
        img.dimensions()
    }

    /// Check if a file is an image by extension.
    pub fn is_image_file<P: AsRef<Path>>(path: P) -> bool {
        let ext = path
            .as_ref()
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());

        matches!(
            ext.as_deref(),
            Some("jpg")
                | Some("jpeg")
                | Some("png")
                | Some("gif")
                | Some("webp")
                | Some("bmp")
                | Some("tiff")
                | Some("tif")
        )
    }

    /// Estimate file size for a thumbnail.
    pub fn estimate_thumbnail_size(
        original_width: u32,
        original_height: u32,
        options: &ThumbnailOptions,
    ) -> u64 {
        // Rough estimate based on dimensions
        let scale = (options.max_width as f32 / original_width as f32)
            .min(options.max_height as f32 / original_height as f32)
            .min(1.0);

        let new_width = (original_width as f32 * scale) as u32;
        let new_height = (original_height as f32 * scale) as u32;

        // JPEG: ~3 bytes per pixel for high quality
        (new_width * new_height * 3) as u64
    }
}

impl Default for ImageProcessor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_image_format_extensions() {
        assert_eq!(ImageFormat::Jpeg.extension(), "jpg");
        assert_eq!(ImageFormat::Png.extension(), "png");
        assert_eq!(ImageFormat::Webp.mime_type(), "image/webp");
    }

    #[test]
    fn test_is_image_file() {
        assert!(ImageProcessor::is_image_file("photo.jpg"));
        assert!(ImageProcessor::is_image_file("image.PNG"));
        assert!(ImageProcessor::is_image_file("graphic.webp"));
        assert!(!ImageProcessor::is_image_file("document.pdf"));
    }

    #[test]
    fn test_estimate_thumbnail_size() {
        let options = ThumbnailOptions::default();
        let size = ImageProcessor::estimate_thumbnail_size(4000, 3000, &options);
        assert!(size > 0);
        assert!(size < (4000u64 * 3000 * 3)); // Should be smaller than original
    }

    #[test]
    fn test_thumbnail_options_default() {
        let opts = ThumbnailOptions::default();
        assert_eq!(opts.max_width, 1024);
        assert_eq!(opts.max_height, 1024);
        assert_eq!(opts.quality, 85);
        assert!(opts.maintain_aspect);
    }
}

#[cfg(test)]
mod codec_tests {
    use super::*;
    #[tokio::test]
    async fn encoded_thumbnails_honor_dimensions_aspect_and_quality() {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(128, 64, |x, y| {
            image::Rgb([
                ((x * 31 + y * 17) % 256) as u8,
                ((x * 7 + y * 19) % 256) as u8,
                ((x * y + 83) % 256) as u8,
            ])
        }));
        let processor = ImageProcessor::new();
        let png = processor
            .thumbnail(
                &image,
                ThumbnailOptions {
                    max_width: 64,
                    max_height: 64,
                    format: ImageFormat::Png,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            ImageProcessor::from_bytes(&png).unwrap().dimensions(),
            (64, 32)
        );
        let exact = processor
            .thumbnail(
                &image,
                ThumbnailOptions {
                    max_width: 64,
                    max_height: 64,
                    format: ImageFormat::Png,
                    maintain_aspect: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            ImageProcessor::from_bytes(&exact).unwrap().dimensions(),
            (64, 64)
        );
        let low = processor
            .thumbnail(
                &image,
                ThumbnailOptions {
                    quality: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let high = processor
            .thumbnail(
                &image,
                ThumbnailOptions {
                    quality: 95,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_ne!(low, high);
        assert!(high.len() > low.len());
        assert!(processor
            .thumbnail(
                &image,
                ThumbnailOptions {
                    max_width: 0,
                    ..Default::default()
                }
            )
            .await
            .is_err());
        assert!(processor
            .thumbnail(
                &image,
                ThumbnailOptions {
                    quality: 101,
                    ..Default::default()
                }
            )
            .await
            .is_err());
    }
}
