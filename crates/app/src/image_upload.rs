use std::fs::{self, File};
use std::io::{self, BufReader, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits,
    codecs::jpeg::JpegEncoder,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use uuid::Uuid;

use crate::api::{Connection, PreparedFile};

const MAX_PREVIEW_BYTES: usize = 128 * 1024;
const MAX_PENDING: usize = 8;

pub(crate) struct StagedImage {
    pub thumbnail: SharedPixelBuffer<Rgba8Pixel>,
    pub upload: Option<Value>,
}

pub(crate) fn preview(source: &PreparedFile, may_defer_original: bool) -> Option<StagedImage> {
    let mut original = source.original().ok()?;
    let size = original.metadata().ok()?.len();
    let defer_original = may_defer_original && size > 192 * 1024;
    if !defer_original && size > 192 * 1024 {
        return None;
    }
    let mut reader = ImageReader::new(BufReader::new(&mut original))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif)
    ) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let profile = if defer_original {
        decoder.icc_profile().ok()?
    } else {
        None
    };
    let preview_edge = if defer_original { 512 } else { 96 };
    let mut small = DynamicImage::from_decoder(decoder)
        .ok()?
        .thumbnail(preview_edge, preview_edge);
    small.apply_orientation(orientation);
    if !defer_original {
        return Some(StagedImage {
            thumbnail: thumbnail_buffer(small),
            upload: None,
        });
    }
    let thumbnail = thumbnail_buffer(small.thumbnail(96, 96));
    let small = if small.color().has_alpha() {
        let pixels = small.into_rgba8();
        image::RgbImage::from_fn(pixels.width(), pixels.height(), |x, y| {
            let [r, g, b, a] = pixels.get_pixel(x, y).0;
            let a = u16::from(a);
            image::Rgb([r, g, b].map(|c| ((u16::from(c) * a + 255 * (255 - a)) / 255) as u8))
        })
    } else {
        small.into_rgb8()
    };
    let upload = upload_preview(
        &mut original,
        &source.name,
        &small,
        profile.as_deref(),
        size,
    );
    Some(StagedImage { thumbnail, upload })
}

fn thumbnail_buffer(image: DynamicImage) -> SharedPixelBuffer<Rgba8Pixel> {
    let rgba = image.into_rgba8();
    SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height())
}

fn upload_preview(
    original: &mut File,
    name: &str,
    image: &image::RgbImage,
    profile: Option<&[u8]>,
    size: u64,
) -> Option<Value> {
    let mut jpeg = Vec::new();
    for quality in [76, 60] {
        jpeg.clear();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, quality);
        if let Some(profile) = profile {
            encoder.set_icc_profile(profile.to_vec()).ok()?;
        }
        encoder.encode_image(image).ok()?;
        if jpeg.len() <= MAX_PREVIEW_BYTES {
            let mut sha = Sha256::new();
            original.rewind().ok()?;
            io::copy(original, &mut sha).ok()?;
            return Some(json!({
                "name": name,
                "data": STANDARD.encode(jpeg),
                "original": {"sha":format!("{:x}", sha.finalize()),"bytes":size},
            }));
        }
    }
    None
}

/// One sender per connected profile. Pending originals survive a restart on that device.
pub(crate) struct Originals {
    directory: PathBuf,
    wake: mpsc::SyncSender<()>,
}

impl Originals {
    pub(crate) fn start(path: PathBuf, connection: Arc<Connection>) -> io::Result<Self> {
        let directory = path.join(connection.draft_scope());
        fs::create_dir_all(&directory)?;
        let work = directory.clone();
        let (wake, requests) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("crafting-table-originals".into())
            .spawn(move || {
                while let Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) =
                    requests.recv_timeout(Duration::from_secs(5))
                {
                    upload_pending(&work, &connection);
                }
            })?;
        let queue = Self { directory, wake };
        queue.nudge();
        Ok(queue)
    }

    pub(crate) fn stage(&self, id: &str, request: &Value, source: &PreparedFile) -> io::Result<()> {
        let id = Uuid::parse_str(id).map_err(io::Error::other)?.to_string();
        let destination = self.directory.join(id);
        if destination.is_dir() {
            let stored: Value =
                serde_json::from_reader(File::open(destination.join("request.json"))?)?;
            if stored != *request {
                return Err(io::Error::other("pending image request changed"));
            }
            return Ok(());
        }
        if pending(&self.directory)?.count() >= MAX_PENDING {
            return Err(io::Error::other("image upload queue full"));
        }
        let temporary = tempfile::tempdir_in(&self.directory)?;
        let mut original = File::create(temporary.path().join("original"))?;
        io::copy(&mut source.original()?, &mut original)?;
        original.sync_all()?;
        drop(original);
        let mut manifest = File::create(temporary.path().join("request.json"))?;
        serde_json::to_writer(&mut manifest, request)?;
        manifest.flush()?;
        manifest.sync_all()?;
        drop(manifest);
        fs::rename(temporary.path(), destination)?;
        Ok(())
    }

    pub(crate) fn nudge(&self) {
        let _ = self.wake.try_send(());
    }
}

fn pending(directory: &Path) -> io::Result<impl Iterator<Item = fs::DirEntry>> {
    Ok(fs::read_dir(directory)?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| Uuid::try_parse(name).is_ok())
        }))
}

fn upload_pending(directory: &Path, connection: &Connection) {
    let Ok(lock) = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("upload.lock"))
    else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    let Ok(entries) = pending(directory) else {
        return;
    };
    for entry in entries {
        let name = entry.file_name();
        let Some(job) = name.to_str() else { continue };
        let path = entry.path();
        let original = path.join("original");
        let request = path.join("request.json");
        let (Ok(file), Ok(manifest)) = (File::open(&original), File::open(&request)) else {
            continue;
        };
        let Ok(message) = serde_json::from_reader::<_, Value>(manifest) else {
            continue;
        };
        if message["id"] != job {
            continue;
        }
        let sent = connection
            .post(&["api", "jobs"], &message)
            .and_then(|()| connection.put_attachment_original(job, file));
        if sent.is_ok() {
            let _ = fs::remove_file(original);
            let _ = fs::remove_file(request);
            let _ = fs::remove_dir(path);
        } else if sent.is_err_and(|error| error.unauthorized()) {
            break;
        }
    }
}
