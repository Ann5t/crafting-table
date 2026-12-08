use std::{fs::File, io::BufReader, path::Path};

use anyhow::{Context, Result};
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits,
    codecs::jpeg::JpegEncoder, metadata::Orientation,
};
use serde_json::Value;
use tempfile::{Builder, NamedTempFile};

const MIN_ORIGINAL_BYTES: u64 = 1024 * 1024;
const MAX_DECODED_BYTES: u64 = 80 * 1024 * 1024;
const MAX_PIXELS: u64 = 24_000_000;
// Small enough for the model request to fit a few hundred kilobytes for typical photos.
const MAX_EDGE: u32 = 1536;
const QUALITY: u8 = 74;

pub(crate) fn for_model(job: &Value, original: &Path, scratch: &Path) -> Option<NamedTempFile> {
    if job["image"]["mime"] != "image/jpeg"
        || !job["prompt"]
            .as_str()
            .is_some_and(|text| text.trim().is_empty())
    {
        return None;
    }
    smaller_jpeg(original, scratch).ok().flatten()
}

fn smaller_jpeg(original: &Path, scratch: &Path) -> Result<Option<NamedTempFile>> {
    let file = File::open(original)?;
    let original_bytes = file.metadata()?.len();
    if original_bytes < MIN_ORIGINAL_BYTES {
        return Ok(None);
    }

    let mut reader = ImageReader::with_format(BufReader::new(file), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODED_BYTES
    {
        return Ok(None);
    }

    let orientation = match decoder.exif_metadata()? {
        Some(exif) => Orientation::from_exif_chunk(&exif).context("无法确认照片方向")?,
        None if decoder.xmp_metadata()?.is_none() => Orientation::NoTransforms,
        None => return Ok(None),
    };
    let profile = decoder.icc_profile()?;
    let mut smaller = DynamicImage::from_decoder(decoder)?;
    if width.max(height) > MAX_EDGE {
        smaller = smaller.thumbnail(MAX_EDGE, MAX_EDGE);
    }
    smaller.apply_orientation(orientation);
    let mut output = Builder::new().suffix(".jpg").tempfile_in(scratch)?;
    let mut encoder = JpegEncoder::new_with_quality(output.as_file_mut(), QUALITY);
    if let Some(profile) = profile {
        encoder.set_icc_profile(profile)?;
    }
    encoder.encode_image(&smaller)?;
    Ok((output.as_file().metadata()?.len() < original_bytes).then_some(output))
}
