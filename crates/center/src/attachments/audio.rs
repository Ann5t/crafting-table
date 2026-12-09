use std::{
    env,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::media_process;

const SAMPLE_RATE: u32 = 16_000;
const SEGMENT_SECONDS: u32 = 28;
const SAMPLES_PER_SEGMENT: u32 = SAMPLE_RATE * SEGMENT_SECONDS;
const MAX_PCM_BYTES: u64 = 2 * (SAMPLES_PER_SEGMENT + SAMPLE_RATE) as u64;
const ASR_TIMEOUT: Duration = Duration::from_secs(34);
static SLOTS: Semaphore = Semaphore::const_new(2);

fn demuxer(name: &str) -> Option<(&'static str, &'static str)> {
    Some(
        match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "wav" | "wave" => ("wav", "wav"),
            "mp3" => ("mp3", "mp3"),
            "m4a" | "m4b" | "mp4" | "3gp" => ("mov", "m4a"),
            "aac" => ("aac", "aac"),
            "ogg" | "oga" | "opus" => ("ogg", "ogg"),
            "flac" => ("flac", "flac"),
            "amr" => ("amr", "amr"),
            "wma" => ("asf", "wma"),
            "webm" => ("matroska", "webm"),
            _ => return None,
        },
    )
}

pub(super) fn supported(name: &str) -> bool {
    demuxer(name).is_some()
}

pub(super) fn read(name: &str, bytes: &[u8], arguments: &Value) -> Value {
    let start = match arguments.get("start_second") {
        None => 0,
        Some(value) => match value.as_u64().and_then(|start| u32::try_from(start).ok()) {
            Some(start) => start,
            None => return json!({"name":name,"error":"语音起点需要使用非负整数秒。"}),
        },
    };
    match transcribe(name, bytes, start) {
        Ok(segment) => {
            let more = segment.samples > SAMPLES_PER_SEGMENT;
            let end = f64::from(start)
                + f64::from(segment.samples.min(SAMPLES_PER_SEGMENT)) / f64::from(SAMPLE_RATE);
            let next = more.then(|| start.saturating_add(SEGMENT_SECONDS));
            json!({"name":name,"kind":"audio","start_second":start,"end_second":end,
                "text":segment.text,"next_start_second":next,
                "status":if segment.samples == 0 {"没有更多录音内容。"}
                    else if segment.text.is_empty() {"这段录音没有识别出清晰的语音。"}
                    else {"已转写录音"}})
        }
        Err(message) => json!({"name":name,"kind":"audio","error":message}),
    }
}

struct Transcript {
    samples: u32,
    text: String,
}

fn transcribe(name: &str, bytes: &[u8], start: u32) -> Result<Transcript, &'static str> {
    let missing = "中枢还未安装离线语音模型。请先启用中枢的语音转写组件。";
    let (format, extension) = demuxer(name).ok_or("这种语音文件格式暂不支持。")?;
    let model_root = env::var_os("CRAFTING_TABLE_SENSEVOICE_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            cfg!(target_os = "linux")
                .then(|| PathBuf::from("/usr/local/lib/crafting-table/sensevoice"))
        })
        .ok_or(missing)?;
    let binary = model_root
        .join("bin")
        .join(format!("sherpa-onnx-offline{}", env::consts::EXE_SUFFIX));
    if !model_root.is_absolute()
        || !binary.is_file()
        || !model_root.join("model.int8.onnx").is_file()
        || !model_root.join("tokens.txt").is_file()
    {
        return Err(missing);
    }
    let ffmpeg = env::var_os("CRAFTING_TABLE_FFMPEG_BIN").map_or_else(
        || PathBuf::from(format!("ffmpeg{}", env::consts::EXE_SUFFIX)),
        PathBuf::from,
    );
    let _slot = SLOTS
        .try_acquire()
        .map_err(|_| "中枢正在转写其他录音，请稍后重试。")?;
    let deadline = Instant::now() + ASR_TIMEOUT;
    let storage = "无法暂存这段录音，请检查中枢的磁盘空间和权限。";
    let stage = tempfile::Builder::new()
        .prefix("ct-speech-")
        .tempdir()
        .map_err(|_| storage)?;
    let original = stage.path().join(format!("input.{extension}"));
    fs::write(&original, bytes).map_err(|_| storage)?;
    let mut decode = Command::new(ffmpeg);
    decode.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-max_alloc",
        "67108864",
        "-protocol_whitelist",
        "file,pipe",
        "-f",
        format,
    ]);
    if format == "mov" {
        decode.args(["-enable_drefs", "0"]);
    }
    decode
        .args(["-ss", &start.to_string(), "-i"])
        .arg(&original)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-t",
            &(SEGMENT_SECONDS + 1).to_string(),
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-f",
            "s16le",
            "pipe:1",
        ]);
    let mut pcm = media_process::run(&mut decode, None, deadline, MAX_PCM_BYTES).map_err(
        |error| match error.kind() {
            io::ErrorKind::NotFound => "中枢缺少 FFmpeg，无法解码这段录音。",
            io::ErrorKind::TimedOut => "解码录音超时，请稍后重试。",
            _ => "无法解码这段录音。可以尝试 WAV、MP3 或 M4A 原件。",
        },
    )?;
    let samples =
        u32::try_from(pcm.metadata().map_err(|_| storage)?.len() / 2).map_err(|_| storage)?;
    if samples == 0 {
        return Ok(Transcript {
            samples,
            text: String::new(),
        });
    }
    let wave = stage.path().join("segment.wav");
    write_wave(&wave, &mut pcm, samples.min(SAMPLES_PER_SEGMENT) * 2).map_err(|_| storage)?;
    let mut recognize = Command::new(binary);
    recognize
        .current_dir(&model_root)
        .args([
            "--sense-voice-model=model.int8.onnx",
            "--tokens=tokens.txt",
            "--sense-voice-language=auto",
            "--sense-voice-use-itn=1",
            "--num-threads=2",
        ])
        .arg(wave);
    let mut output =
        media_process::run(&mut recognize, None, deadline, 512 * 1024).map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                "语音转写超时，请稍后重试。"
            } else {
                "中枢的离线语音组件运行失败，请检查语音模型和运行库。"
            }
        })?;
    let mut json = String::new();
    output
        .read_to_string(&mut json)
        .map_err(|_| "无法读取语音转写结果。")?;
    let text = json
        .lines()
        .rev()
        .find_map(|line| {
            let result = serde_json::from_str::<Recognition>(line).ok()?;
            Some(
                result
                    .text
                    .trim()
                    .chars()
                    .filter(|ch| *ch != '\0')
                    .collect(),
            )
        })
        .ok_or("离线语音组件未返回转写结果。")?;
    Ok(Transcript { samples, text })
}

#[derive(Deserialize)]
struct Recognition {
    text: String,
}

fn write_wave(path: &Path, audio: &mut File, bytes: u32) -> io::Result<()> {
    let mut output = BufWriter::new(File::create(path)?);
    output.write_all(b"RIFF")?;
    output.write_all(&(36 + bytes).to_le_bytes())?;
    output.write_all(b"WAVEfmt ")?;
    output.write_all(&16u32.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?;
    output.write_all(&SAMPLE_RATE.to_le_bytes())?;
    output.write_all(&(SAMPLE_RATE * 2).to_le_bytes())?;
    output.write_all(&2u16.to_le_bytes())?;
    output.write_all(&16u16.to_le_bytes())?;
    output.write_all(b"data")?;
    output.write_all(&bytes.to_le_bytes())?;
    io::copy(&mut audio.take(u64::from(bytes)), &mut output)?;
    output.flush()
}
