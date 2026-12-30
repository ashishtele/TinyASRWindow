use crate::wasapi_loopback::WasapiLoopback;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use flate2::read::GzDecoder;
use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tinyasr::{Files, Models, Transcription, Word};

pub use crate::wasapi_loopback::SAMPLE_RATE as RATE;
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
    words_text(Transcription::new(m, &padded, &languages(language), 4).flatten())
}

pub fn languages(language: &str) -> Vec<&str> {
    if language == "auto" {
        vec!["en", "ru", "uk"]
    } else {
        vec![language]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    MicOnly,
    LoopbackOnly,
    Mixed,
}

pub struct Recording {
    mic_stream: Option<cpal::Stream>,
    loopback: Option<WasapiLoopback>,
    data: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    error: Arc<AtomicBool>,
    mode: Mode,
}

impl Recording {
    pub fn new(mode: Mode, mic_gain: f32, loop_gain: f32) -> Result<Self, String> {
        let host = cpal::default_host();
        let error = Arc::new(AtomicBool::new(false));

        let mic_device = if mode != Mode::LoopbackOnly {
            Some(
                host.default_input_device()
                    .ok_or("No default microphone found")?,
            )
        } else {
            None
        };

        let mut loopback = if mode != Mode::MicOnly {
            Some(WasapiLoopback::new(Arc::clone(&error))?)
        } else {
            None
        };

        let mut rate = RATE;
        let data = Arc::new(Mutex::new(Vec::new()));

        let mic_stream = if let Some(dev) = mic_device {
            let supported = dev.default_input_config().map_err(|e| e.to_string())?;
            let config: StreamConfig = supported.config();
            rate = config.sample_rate.0;
            if rate == 0 || rate > 384000 || config.channels == 0 {
                return Err("Unsupported audio format".into());
            }
            let stream = match supported.sample_format() {
                SampleFormat::F32 => stream_mic::<f32>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::F64 => stream_mic::<f64>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::I16 => stream_mic::<i16>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::U16 => stream_mic::<u16>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::I32 => stream_mic::<i32>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::U32 => stream_mic::<u32>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::I8 => stream_mic::<i8>(&dev, config, &data, &error, mic_gain)?,
                SampleFormat::U8 => stream_mic::<u8>(&dev, config, &data, &error, mic_gain)?,
                _ => return Err("Unsupported microphone format".into()),
            };
            stream.play().map_err(|e| e.to_string())?;
            Some(stream)
        } else {
            None
        };

        if let Some(ref mut lb) = loopback {
            lb.start(loop_gain)?;
        }

        Ok(Self {
            mic_stream,
            loopback,
            data,
            rate,
            error,
            mode,
        })
    }

    pub fn stop(&mut self) {
        if let Some(lb) = &mut self.loopback {
            lb.stop();
        }
        drop(self.mic_stream.take());
    }

    pub fn drain_tracks(&self) -> (Vec<f32>, Vec<f32>) {
        let mic = std::mem::take(&mut *self.data.lock().unwrap());
        let playback = self
            .loopback
            .as_ref()
            .map(WasapiLoopback::take_data)
            .unwrap_or_default();
        (mic, playback)
    }

    pub fn mic_rate(&self) -> u32 {
        self.rate
    }

    pub fn finish(mut self) -> (Vec<f32>, u32) {
        self.stop();
        let (mut mic_data, loop_data) = self.drain_tracks();
        match self.mode {
            Mode::MicOnly => return (mic_data, self.rate),
            Mode::LoopbackOnly => return (loop_data, RATE),
            Mode::Mixed => {}
        }
        if self.rate != RATE {
            mic_data = resample(&mic_data, self.rate);
        }
        if !loop_data.is_empty() {
            mix_buffers(&mut mic_data, &loop_data);
        }
        (mic_data, RATE)
    }

    pub fn failed(&self) -> bool {
        self.error.load(Ordering::Relaxed)
    }
    pub fn loopback_error(&self) -> Option<String> {
        self.loopback.as_ref().and_then(WasapiLoopback::check_error)
    }
}

/// Mix loopback buffer into mic buffer (both at 16kHz mono)
fn mix_buffers(mic: &mut Vec<f32>, loopback: &[f32]) {
    let len = mic.len().max(loopback.len());
    mic.resize(len, 0.0);
    for (m, l) in mic.iter_mut().zip(loopback.iter()) {
        *m = (*m + l).clamp(-1.0, 1.0);
    }
}

fn stream_mic<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    data: &Arc<Mutex<Vec<f32>>>,
    error: &Arc<AtomicBool>,
    gain: f32,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let cap = config.sample_rate.0 as usize * LIMIT_SECONDS as usize;
    let data = Arc::clone(data);
    let error = Arc::clone(error);
    device
        .build_input_stream(
            &config,
            move |samples: &[T], _| {
                if let Ok(mut b) = data.lock() {
                    for frame in samples.chunks_exact(channels) {
                        if b.len() >= cap {
                            break;
                        }
                        let v = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>()
                            / channels as f32;
                        b.push((v * gain).clamp(-1.0, 1.0));
                    }
                }
            },
            move |_| {
                error.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| e.to_string())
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
    fn mix_buffers_handles_different_lengths_and_clamps() {
        let mut mic = vec![0.75, -0.75];
        mix_buffers(&mut mic, &[0.75, 0.75, 0.75]);
        assert_eq!(mic, vec![1.0, 0.0, 0.75]);
    }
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
            words_text([word("Привет", false), word(",", true), word("мир!", false)]),
            "Привет, мир!"
        );
    }
}
