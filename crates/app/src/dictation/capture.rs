use super::Control;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_SECONDS: u32 = 30;

pub(super) struct Audio {
    pub rate: u32,
    pub samples: Vec<i16>,
}

pub(super) fn record(control: &Control, started: impl FnOnce()) -> Result<Option<Audio>, String> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("未找到默认麦克风。请检查 Windows 的声音输入设置。")?;
    let supported = device
        .default_input_config()
        .map_err(|_| "无法读取默认麦克风设置。")?;
    let config = supported.config();
    let rate = config.sample_rate;
    if config.channels == 0 || !(8_000..=192_000).contains(&rate) {
        return Err("默认麦克风的录音格式不受支持。".into());
    }
    let max_samples = (rate * MAX_SECONDS) as usize;
    let samples = Arc::new(Mutex::new(Vec::with_capacity(max_samples)));
    let interrupted = Arc::new(AtomicBool::new(false));
    let input = Input {
        samples: samples.clone(),
        interrupted: interrupted.clone(),
        max_samples,
    };
    let stream = match supported.sample_format() {
        SampleFormat::F32 => input.stream::<f32>(&device, config),
        SampleFormat::I16 => input.stream::<i16>(&device, config),
        SampleFormat::I32 => input.stream::<i32>(&device, config),
        SampleFormat::I24 => input.stream::<cpal::I24>(&device, config),
        _ => return Err("默认麦克风的录音格式不受支持。".into()),
    }
    .map_err(|_| "无法打开麦克风。请在 Windows 设置中允许桌面应用使用麦克风。")?;
    if control.cancelled() {
        return Ok(None);
    }
    stream
        .play()
        .map_err(|_| "无法开始录音。请检查默认麦克风。")?;
    started();
    let deadline = Instant::now() + Duration::from_secs(u64::from(MAX_SECONDS));
    while control.recording() && !interrupted.load(Ordering::Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(stream);
    if control.cancelled() {
        return Ok(None);
    }
    if interrupted.load(Ordering::Relaxed) {
        return Err("麦克风连接中断。请检查声音输入后重试。".into());
    }
    let samples = std::mem::take(&mut *samples.lock().map_err(|_| "无法读取本次录音。")?);
    if samples.len() < (rate / 4) as usize
        || !samples.iter().any(|sample| sample.unsigned_abs() > 100)
    {
        return Err("没有录到可识别的声音。请检查麦克风后再试。".into());
    }
    Ok(Some(Audio { rate, samples }))
}

struct Input {
    samples: Arc<Mutex<Vec<i16>>>,
    interrupted: Arc<AtomicBool>,
    max_samples: usize,
}

impl Input {
    fn stream<T>(
        self,
        device: &cpal::Device,
        config: StreamConfig,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels);
        device.build_input_stream(
            config,
            move |data: &[T], _| {
                if let Ok(mut samples) = self.samples.try_lock() {
                    let remaining = self.max_samples - samples.len();
                    samples.extend(data.chunks_exact(channels).take(remaining).map(|frame| {
                        let mono = frame.iter().copied().map(f32::from_sample).sum::<f32>()
                            / channels as f32;
                        i16::from_sample(mono.clamp(-1.0, 1.0))
                    }));
                }
            },
            move |error| {
                if !matches!(
                    error.kind(),
                    cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
                ) {
                    self.interrupted.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
    }
}
