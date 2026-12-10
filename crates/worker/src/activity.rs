use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc,
    thread::{Scope, ScopedJoinHandle},
    time::{Duration, SystemTime},
};

use serde_json::{Value, json};
use tempfile::NamedTempFile;

use crate::NodeClient;

const MAX_JPEG: usize = 384 * 1024;
const MAX_BODY: usize = MAX_JPEG.div_ceil(3) * 4 + 4096;
const INTERVAL: Duration = Duration::from_millis(200);
const CHANNELS: [&str; 2] = ["browser", "desktop"];

pub(super) struct Relay<'a> {
    complete: mpsc::Sender<()>,
    worker: ScopedJoinHandle<'a, ()>,
}

impl Relay<'_> {
    pub(super) fn finish(self) {
        let Self { complete, worker } = self;
        drop(complete);
        let _ = worker.join();
    }
}

pub(super) fn start<'a, 'env>(
    scope: &'a Scope<'a, 'env>,
    remote: &'env NodeClient,
    identity: &'env Value,
    folder: PathBuf,
) -> Relay<'a> {
    let (complete, completion) = mpsc::channel::<()>();
    let worker = scope.spawn(move || {
        let mut sent = [None; CHANNELS.len()];
        loop {
            let ending = completion.recv_timeout(INTERVAL) != Err(mpsc::RecvTimeoutError::Timeout);
            for (name, published) in CHANNELS.iter().zip(&mut sent) {
                let Some((modified, mut frame)) = read_frame(&folder.join(name), *published) else {
                    continue;
                };
                frame["id"] = identity["id"].clone();
                frame["lease"] = identity["lease"].clone();
                let reply = remote
                    .request_builder("POST", "activity")
                    .timeout(Duration::from_millis(800))
                    .send_json(frame);
                if reply.is_ok() || matches!(reply, Err(ureq::Error::Status(400..=499, _))) {
                    *published = Some(modified);
                }
            }
            if ending {
                break;
            }
        }
    });
    Relay { complete, worker }
}

fn read_frame(path: &Path, published: Option<SystemTime>) -> Option<(SystemTime, Value)> {
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let modified = metadata.modified().ok()?;
    if Some(modified) == published || metadata.len() > MAX_BODY as u64 {
        return None;
    }
    let frame = serde_json::from_reader(file.take(MAX_BODY as u64)).ok()?;
    Some((modified, frame))
}

pub(super) fn record(folder: &Path, channel: &str, action: &str, frame: &Value) {
    let Some(jpeg) = frame["image"]["data"]
        .as_str()
        .filter(|image| image.len() <= MAX_JPEG.div_ceil(3) * 4)
    else {
        return;
    };
    let kind = if frame["mode"] == "isolated" {
        "isolated_desktop"
    } else {
        channel
    };
    let fallback = if channel == "browser" {
        "后台浏览器"
    } else {
        "Windows 窗口"
    };
    let title = ["window", "title", "name"]
        .iter()
        .find_map(|field| frame[field].as_str().filter(|text| !text.trim().is_empty()))
        .unwrap_or(fallback)
        .chars()
        .filter(|character| !character.is_control())
        .take(160)
        .collect::<String>();
    let window = frame["window_id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        .unwrap_or("main");
    let frame = json!({
        "kind":kind, "window":window, "title":title, "action":action,
        "jpeg":jpeg, "pointer":frame["pointer"],
    });
    if let Ok(mut pending) = NamedTempFile::new_in(folder)
        && serde_json::to_writer(pending.as_file_mut(), &frame).is_ok()
    {
        let _ = pending.persist(folder.join(channel));
    }
}
