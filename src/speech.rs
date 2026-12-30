use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, SampleFormat, SizedSample, StreamConfig,
};
use flate2::read::GzDecoder;
use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tinyasr::{Files, Models, Transcription, Word};

pub const RATE: u32 = 16000;
pub const LIMIT_SECONDS: u32 = 60;

pub fn model() -> Result<Models, String> {
    fn unzip(data: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        GzDecoder::new(data)
            .take(128 * 1024 * 1024)
            .read_to_end(&mut out)
            .map_err(|e| e.to_string())?;
        Ok(out)
    }
    let asr = unzip(include_bytes!("../models/en-ru-uk.tzf.gz"))?;
    let vad = unzip(include_bytes!("../models/silero_vad.onnx.gz"))?;
    let mut m = Models::load(Files {
        asr: &asr,
        vad: &vad,
    })
    .map_err(str::to_owned)?;
    m.set_threads(2);
    Ok(m)
}

pub fn resample(input: &[f32], rate: u32) -> Vec<f32> {
    if rate == 0 || input.is_empty() {
        return Vec::new();
    }
    if rate == RATE {
        return input.to_vec();
    }
    let step = rate as f64 / RATE as f64;
    let count = (input.len() as f64 / step).floor() as usize;
    let cutoff = (1.0 / step).min(1.0) * 0.92;
    let radius = (8.0 / cutoff).ceil() as i64;
    if radius > 200 {
        return Vec::new();
    }
    let bands: Vec<Vec<f64>> = (0..128)
        .map(|phase| {
            let frac = phase as f64 / 128.0;
            (-radius..=radius)
                .map(|k| {
                    let x = k as f64 - frac;
                    if x.abs() > radius as f64 {
                        return 0.0;
                    }
                    let t = std::f64::consts::PI * x * cutoff;
                    let sinc = if t.abs() < 1e-12 { 1.0 } else { t.sin() / t };
                    sinc * (0.5 + 0.5 * (std::f64::consts::PI * x / radius as f64).cos())
                })
                .collect()
        })
        .collect();
    (0..count)
        .map(|i| {
            let pos = i as f64 * step;
            let center = pos as i64;
            let phase = ((pos - center as f64) * 128.0) as usize;
            let mut sound = 0.0;
            let mut total = 0.0;
            for (j, &w) in bands[phase.min(127)].iter().enumerate() {
                let ix = center + j as i64 - radius;
                if ix >= 0 && ix < input.len() as i64 {
                    sound += w * input[ix as usize] as f64;
                    total += w;
                }
            }
            if total.abs() > 1e-12 {
                (sound / total).clamp(-1.0, 1.0) as f32
            } else {
                0.0
            }
        })
        .collect()
}

pub fn words_text(words: impl IntoIterator<Item = Word>) -> String {
    let mut text = String::new();
    for word in words {
        if !text.is_empty() && !word.join {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text.trim().to_owned()
}

pub fn recognize(m: &Models, audio: &[f32], rate: u32, language: &str) -> String {
    let pcm = resample(audio, rate);
    if pcm.len() < (RATE / 6) as usize {
        return String::new();
    }
    let mut padded = pcm;
    padded.resize(padded.len() + (RATE / 5) as usize, 0.0);
    let lang = if language == "auto" { "ru" } else { language };
    let mut trans = Transcription::new(m, lang, 4).expect("Failed to create transcription");
    trans.push(&padded);
    trans.finish();
    words_text(trans.flatten())
}

struct Data {
    pcm: Vec<f32>,
    cap: usize,
}

/// Stream source: microphone or loopback
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Microphone,
    Loopback,
}

/// Recording mode
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    MicOnly,
    LoopbackOnly,
    Mixed,
}

pub struct Recording {
    mic_stream: Option<cpal::Stream>,
    loop_stream: Option<cpal::Stream>,
    data: Arc<Mutex<Data>>,
    rate: u32,
    pub error: Arc<AtomicBool>,
    mode: Mode,
    mic_gain: f32,
    loop_gain: f32,
}

impl Recording {
    pub fn new(mode: Mode, mic_gain: f32, loop_gain: f32) -> Result<Self, String> {
        let host = cpal::default_host();

        // Microphone device
        let mic_device = if mode != Mode::LoopbackOnly {
            Some(
                host.default_input_device()
                    .ok_or("Микрофон не найден")?,
            )
        } else {
            None
        };

        // Loopback device - try to find one
        let loop_device = if mode != Mode::MicOnly {
            find_loopback_device(&host)
        } else {
            None
        };

        // Validate we have at least one device
        if mic_device.is_none() && loop_device.is_none() {
            return Err("Нет доступных устройств записи".into());
        }

        // Determine config and rate from available device
        let (config, rate) = if let Some(ref dev) = mic_device {
            let supported = dev.default_input_config().map_err(|e| e.to_string())?;
            let cfg: StreamConfig = supported.config();
            let rate = supported.sample_rate();
            (cfg, rate)
        } else if let Some(ref dev) = loop_device {
            let supported = dev.default_input_config().map_err(|e| e.to_string())?;
            let cfg: StreamConfig = supported.config();
            let rate = supported.sample_rate();
            (cfg, rate)
        } else {
            return Err("Не удалось определить формат аудио".into());
        };

        if rate == 0 || rate > 384000 || config.channels == 0 {
            return Err("Формат аудио не поддерживается".into());
        }

        let data = Arc::new(Mutex::new(Data {
            pcm: Vec::with_capacity(rate as usize * 4),
            cap: rate as usize * LIMIT_SECONDS as usize,
        }));
        let error = Arc::new(AtomicBool::new(false));

        // Build microphone stream
        let mic_stream = if let Some(dev) = mic_device {
            let supported = dev.default_input_config().map_err(|e| e.to_string())?;
            let config: StreamConfig = supported.config();
            let stream = match supported.sample_format() {
                SampleFormat::F32 => stream_mic::<f32>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::F64 => stream_mic::<f64>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::I16 => stream_mic::<i16>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::U16 => stream_mic::<u16>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::I32 => stream_mic::<i32>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::U32 => stream_mic::<u32>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::I8 => stream_mic::<i8>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::U8 => stream_mic::<u8>(&dev, config, &data, &error, mic_gain)?,
                _ => return Err("Формат микрофона не поддерживается".into()),
            };
            stream.play().map_err(|e| e.to_string())?;
            Some(stream)
        } else {
            None
        };

        // Build loopback stream
        let loop_stream = if let Some(dev) = loop_device {
            let supported = dev.default_input_config().map_err(|e| e.to_string())?;
            let config: StreamConfig = supported.config();
            let stream = match supported.sample_format() {
                SampleFormat::F32 => stream_loop::<f32>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::F64 => stream_loop::<f64>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::I16 => stream_loop::<i16>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::U16 => stream_loop::<u16>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::I32 => stream_loop::<i32>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::U32 => stream_loop::<u32>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::I8 => stream_loop::<i8>(&dev, config, &data, &error, loop_gain)?,
                SampleFormat::U8 => stream_loop::<u8>(&dev, config, &data, &error, loop_gain)?,
                _ => return Err("Формат системного аудио не поддерживается".into()),
            };
            stream.play().map_err(|e| e.to_string())?;
            Some(stream)
        } else {
            None
        };

        Ok(Self {
            mic_stream,
            loop_stream,
            data,
            rate,
            error,
            mode,
            mic_gain,
            loop_gain,
        })
    }

    pub fn finish(self) -> (Vec<f32>, u32) {
        drop(self.mic_stream);
        drop(self.loop_stream);
        (
            self.data
                .lock()
                .map(|mut b| std::mem::take(&mut b.pcm))
                .unwrap_or_default(),
            self.rate,
        )
    }

    pub fn failed(&self) -> bool {
        self.error.load(Ordering::Relaxed)
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }
}

/// Try to find a loopback device on Windows
fn find_loopback_device(host: &cpal::Host) -> Option<cpal::Device> {
    // In cpal 0.18, loopback devices may not be exposed via device enumeration
    // Fall back to default input device if it happens to be a loopback
    host.default_input_device()
}

fn stream_mic<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    data: &Arc<Mutex<Data>>,
    error: &Arc<AtomicBool>,
    gain: f32,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let data = Arc::clone(data);
    let error = Arc::clone(error);
    device.build_input_stream(
        config,
        move |samples: &[T], _| {
            if let Ok(mut b) = data.lock() {
                for frame in samples.chunks_exact(channels) {
                    if b.pcm.len() >= b.cap {
                        break;
                    }
                    let v = frame
                        .iter()
                        .map(|sample| sample.to_sample::<f32>())
                        .sum::<f32>()
                        / channels as f32;
                    let v = (v * gain).clamp(-1.0, 1.0);
                    b.pcm.push(if v.is_finite() { v } else { 0.0 });
                }
            }
        },
        move |_| {
            error.store(true, Ordering::Relaxed);
        },
        None,
    ).map_err(|e| e.to_string())
}

fn stream_loop<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    data: &Arc<Mutex<Data>>,
    error: &Arc<AtomicBool>,
    gain: f32,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let data = Arc::clone(data);
    let error = Arc::clone(error);
    device.build_input_stream(
        config,
        move |samples: &[T], _| {
            if let Ok(mut b) = data.lock() {
                for frame in samples.chunks_exact(channels) {
                    if b.pcm.len() >= b.cap {
                        break;
                    }
                    let v = frame
                        .iter()
                        .map(|sample| sample.to_sample::<f32>())
                        .sum::<f32>()
                        / channels as f32;
                    let v = (v * gain).clamp(-1.0, 1.0);
                    b.pcm.push(if v.is_finite() { v } else { 0.0 });
                }
            }
        },
        move |_| {
            error.store(true, Ordering::Relaxed);
        },
        None,
    ).map_err(|e| e.to_string())
}

pub fn wav(path: &std::path::Path) -> Result<(Vec<f32>, u32), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let s = r.spec();
    if s.channels == 0 || s.sample_rate == 0 || s.bits_per_sample == 0 {
        return Err("Bad WAV format".into());
    }
    let max = s.sample_rate as usize * s.channels as usize * LIMIT_SECONDS as usize;
    let all = if s.sample_format == hound::SampleFormat::Float {
        r.samples::<f32>()
            .take(max)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    } else {
        let scale = (1i64 << (s.bits_per_sample - 1)) as f32;
        r.samples::<i32>()
            .take(max)
            .map(|v| v.map(|n| n as f32 / scale))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    Ok((
        all.chunks_exact(s.channels as usize)
            .map(|f| f.iter().sum::<f32>() / f.len() as f32)
            .collect(),
        s.sample_rate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_dc_and_count() {
        let x = resample(&vec![0.25; 4800], 48000);
        assert_eq!(x.len(), 1600);
        assert!(x.iter().all(|p| (*p - 0.25).abs() < 1e-4));
    }
    #[test]
    fn punctuation_join() {
        let word = |text: &str, join| Word {
            text: text.into(),
            start: 0.0,
            end: 0.0,
            join,
        };
        assert_eq!(
            words_text([
                word("Привет", false),
                word(",", true),
                word("мир!", false)
            ]),
            "Привет, мир!"
        );
    }
}