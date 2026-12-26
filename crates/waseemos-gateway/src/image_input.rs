//! Strict validation of real encoded images before provider dispatch.
use base64::Engine;
use serde::Deserialize;
use waseemos_types::{message::ContentBlock, WaseemError};
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageInput {
    pub base64: String,
    pub media_type: String,
}
pub fn validate(images: &[ImageInput]) -> Result<(), WaseemError> {
    if images.len() > 4
        || images.iter().map(|image| image.base64.len()).sum::<usize>() > 1024 * 1024
    {
        return Err(WaseemError::Config(
            "At most four images and 1 MiB of combined encoded image data are allowed".into(),
        ));
    }
    for input in images {
        let format = match input.media_type.as_str() {
            "image/png" => image::ImageFormat::Png,
            "image/jpeg" => image::ImageFormat::Jpeg,
            "image/webp" => image::ImageFormat::WebP,
            "image/gif" => image::ImageFormat::Gif,
            _ => {
                return Err(WaseemError::Config(
                    "Image type must be PNG, JPEG, WebP or GIF".into(),
                ))
            }
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&input.base64)
            .map_err(|e| WaseemError::Config(format!("Invalid image base64: {e}")))?;
        if image::guess_format(&bytes).ok() != Some(format) {
            return Err(WaseemError::Config(
                "Image bytes do not match the declared media type".into(),
            ));
        }
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        reader
            .decode()
            .map_err(|e| WaseemError::Config(format!("Invalid or oversized image: {e}")))?;
    }
    Ok(())
}
pub fn blocks(images: &[ImageInput]) -> impl Iterator<Item = ContentBlock> + '_ {
    images.iter().map(|image| ContentBlock::Image {
        url: None,
        base64: Some(image.base64.clone()),
        media_type: Some(image.media_type.clone()),
    })
}
