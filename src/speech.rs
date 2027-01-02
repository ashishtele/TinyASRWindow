use crate::wasapi_loopback::WasapiLoopback;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use std::{
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tinyasr::{Files, Models, Transcription, Word};

pub use crate::wasapi_loopback::SAMPLE_RATE as RATE;
pub const LIMIT_SECONDS: u32 = 60;
const PHASES: usize = 128;

pub fn model() -> Result<Models, String> {
    let (asr, vad) = crate::weights::load().map_err(|e| e.to_string())?;
    let mut m = Models::load(Files {
        asr: &asr,
        vad: &vad,
    })
    .map_err(str::to_owned)?;
    m.set_threads(2);
    Ok(m)
}

#[derive(Default)]
pub(crate) struct Resampler {
    rate: u32,
    taps: usize,
    weights: Vec<f32>,
    buf: Vec<f32>,
    dropped: u64,
    out_idx: u64,
}

impl Resampler {
    pub(crate) fn new(rate: u32) -> Self {
        let cutoff = (f64::from(RATE) / f64::from(rate.max(1))).min(1.0) * 0.92;
        let r = if rate == 0 || rate == RATE {
            0
        } else {
            (8.0 / cutoff).ceil() as isize
        };
        if !(1..=256).contains(&r) {
            return Self {
                rate: if r > 256 { 0 } else { rate },
                ..Self::default()
            };
        }
        let taps = (2 * r + 1) as usize;
        let mut weights = Vec::with_capacity(PHASES * taps);
        for p in 0..PHASES {
            let s = weights.len();
            for k in -r..=r {
                let x = k as f64 - p as f64 / PHASES as f64;
                let t = std::f64::consts::PI * x * cutoff;
                let sinc = if t.abs() < 1e-12 { 1.0 } else { t.sin() / t };
                let win = 0.5 + 0.5 * (std::f64::consts::PI * x / r as f64).cos();
                weights.push(if x.abs() > r as f64 {
                    0.0
                } else {
                    (sinc * win) as f32
                });
            }
            let sum: f32 = weights[s..].iter().sum();
            weights[s..].iter_mut().for_each(|w| *w /= sum);
        }
        Self {
            rate,
            taps,
            weights,
            ..Self::default()
        }
    }

    pub(crate) fn push(&mut self, input: &[f32], eof: bool) -> Vec<f32> {
        if self.rate == 0 || (self.buf.is_empty() && input.is_empty()) {
            return Vec::new();
        }
        if self.rate == RATE {
            return input.to_vec();
        }
        let r = self.taps / 2;
        if self.buf.is_empty() {
            self.buf.resize(r, input[0]);
        }
        self.buf.extend_from_slice(input);
        let end = if eof {
            let total = self.dropped + (self.buf.len() - r) as u64;
            self.buf
                .resize(self.buf.len() + r, *self.buf.last().unwrap());
            (u128::from(total) * u128::from(RATE) / u128::from(self.rate)) as u64
        } else {
            u64::MAX
        };
        let step = f64::from(self.rate) / f64::from(RATE);
        let mut out = Vec::with_capacity((self.buf.len() * RATE as usize) / self.rate as usize);
        while self.out_idx < end {
            let pos = self.out_idx as f64 * step - self.dropped as f64;
            let s0 = (pos.floor() as isize).max(0) as usize;
            if s0 + self.taps > self.buf.len() {
                break;
            }
            let p = (((pos - pos.floor()) * PHASES as f64) as usize).min(PHASES - 1);
            let y: f32 = self.weights[p * self.taps..][..self.taps]
                .iter()
                .zip(&self.buf[s0..])
                .map(|(w, s)| w * s)
                .sum();
            out.push(y.clamp(-1.0, 1.0));
            self.out_idx += 1;
        }
        if !eof {
            let next = ((self.out_idx as f64 * step - self.dropped as f64).floor() as isize).max(0);
            let drop_n = (next as usize).min(self.buf.len().saturating_sub(1));
            self.buf.drain(..drop_n);
            self.dropped += drop_n as u64;
        }
        out
    }
}

pub fn resample(input: &[f32], rate: u32) -> Vec<f32> {
    Resampler::new(rate).push(input, true)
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
    let mut pcm = resample(audio, rate);
    if pcm.len() < (RATE / 6) as usize {
        return String::new();
    }
    pcm.resize(pcm.len() + (RATE / 5) as usize, 0.0);
    words_text(Transcription::new(m, &pcm, &languages(language), 4).flatten())
}

pub fn languages(language: &str) -> Vec<&str> {
    if language == "auto" {
        vec!["en-US", "en-CA", "en-GB", "en-AU"]
    } else {
        vec![language]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    MicOnly,
    LoopbackOnly,
    Mixed,
    TeamsOnly,
    TeamsWithMic,
}

impl Mode {
    pub fn has_mic(self) -> bool {
        matches!(self, Self::MicOnly | Self::Mixed | Self::TeamsWithMic)
    }

    pub fn teams(self) -> bool {
        matches!(self, Self::TeamsOnly | Self::TeamsWithMic)
    }
}

pub fn microphones() -> Result<Vec<String>, String> {
    cpal::default_host()
        .input_devices()
        .map_err(|e| e.to_string())?
        .map(|d| d.name().map_err(|e| e.to_string()))
        .collect()
}

fn microphone(name: &str) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    if name.is_empty() {
        return host
            .default_input_device()
            .ok_or_else(|| "No default microphone found".into());
    }
    let mut selected = None;
    for dev in host.input_devices().map_err(|e| e.to_string())? {
        if dev.name().map_err(|e| e.to_string())? == name && selected.replace(dev).is_some() {
            return Err(format!(
                "Multiple microphones named {name}. Choose Windows default."
            ));
        }
    }
    selected.ok_or_else(|| format!("Microphone unavailable: {name}"))
}

pub struct Recording {
    mic_stream: Option<cpal::Stream>,
    pub(crate) loopback: Option<WasapiLoopback>,
    data: Arc<Mutex<Vec<f32>>>,
    pub(crate) rate: u32,
    error: Arc<AtomicBool>,
    pub(crate) mode: Mode,
}

impl Recording {
    pub fn new(mode: Mode, mic_gain: f32, loop_gain: f32, mic: &str) -> Result<Self, String> {
        let mut rec = Self {
            mic_stream: None,
            loopback: None,
            data: Arc::default(),
            rate: RATE,
            error: Arc::default(),
            mode,
        };
        if mode != Mode::MicOnly {
            let mut lb = WasapiLoopback::new(Arc::clone(&rec.error))?;
            if mode.teams() {
                lb.start_teams(loop_gain)?;
            } else {
                lb.start(loop_gain)?;
            }
            rec.loopback = Some(lb);
        }
        if mode.has_mic() {
            let dev = microphone(mic)?;
            let sup = dev.default_input_config().map_err(|e| e.to_string())?;
            let (fmt, cfg) = (sup.sample_format(), sup.config());
            rec.rate = cfg.sample_rate.0;
            if rec.rate == 0 || rec.rate > 384_000 || cfg.channels == 0 {
                return Err("Unsupported audio format".into());
            }
            let s = match fmt {
                SampleFormat::F32 => rec.stream::<f32>(&dev, &cfg, mic_gain),
                SampleFormat::F64 => rec.stream::<f64>(&dev, &cfg, mic_gain),
                SampleFormat::I8 => rec.stream::<i8>(&dev, &cfg, mic_gain),
                SampleFormat::U8 => rec.stream::<u8>(&dev, &cfg, mic_gain),
                SampleFormat::I16 => rec.stream::<i16>(&dev, &cfg, mic_gain),
                SampleFormat::U16 => rec.stream::<u16>(&dev, &cfg, mic_gain),
                SampleFormat::I32 => rec.stream::<i32>(&dev, &cfg, mic_gain),
                SampleFormat::U32 => rec.stream::<u32>(&dev, &cfg, mic_gain),
                _ => return Err("Unsupported microphone format".into()),
            }
            .map_err(|e| e.to_string())?;
            s.play().map_err(|e| e.to_string())?;
            rec.mic_stream = Some(s);
        }
        Ok(rec)
    }

    fn stream<T: SizedSample>(
        &self,
        device: &cpal::Device,
        cfg: &StreamConfig,
        gain: f32,
    ) -> Result<cpal::Stream, cpal::BuildStreamError>
    where
        f32: FromSample<T>,
    {
        let channels = cfg.channels as usize;
        let cap = self.rate as usize * LIMIT_SECONDS as usize;
        let data = Arc::clone(&self.data);
        let error = Arc::clone(&self.error);
        device.build_input_stream(
            cfg,
            move |samples: &[T], _| {
                let mut buf = data.lock().unwrap_or_else(|e| e.into_inner());
                let room = cap.saturating_sub(buf.len());
                buf.extend(samples.chunks_exact(channels).take(room).map(|frame| {
                    let sum = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>();
                    (sum / channels as f32 * gain).clamp(-1.0, 1.0)
                }));
            },
            move |_| error.store(true, Ordering::Relaxed),
            None,
        )
    }

    pub(crate) fn stop(&mut self) {
        if let Some(lb) = &mut self.loopback {
            lb.stop();
        }
        self.mic_stream = None;
    }

    pub(crate) fn drain_tracks(&self) -> (Vec<f32>, Vec<f32>) {
        let mic = std::mem::take(&mut *self.data.lock().unwrap_or_else(|e| e.into_inner()));
        let play = self
            .loopback
            .as_ref()
            .map_or_else(Vec::new, WasapiLoopback::take_data);
        (mic, play)
    }

    pub fn level(&self) -> f32 {
        let peak = self
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .take(self.rate as usize / 10)
            .fold(0.0_f32, |m, s| m.max(s.abs()));
        peak.max(self.loopback.as_ref().map_or(0.0, WasapiLoopback::level))
    }

    pub fn finish(mut self) -> (Vec<f32>, u32) {
        self.stop();
        let (mut mic, play) = self.drain_tracks();
        match self.mode {
            Mode::MicOnly => (mic, self.rate),
            Mode::LoopbackOnly | Mode::TeamsOnly => (play, RATE),
            Mode::Mixed | Mode::TeamsWithMic => {
                if self.rate != RATE {
                    mic = resample(&mic, self.rate);
                }
                if !play.is_empty() {
                    mix_buffers(&mut mic, &play);
                }
                (mic, RATE)
            }
        }
    }

    pub fn failed(&self) -> bool {
        self.error.load(Ordering::Relaxed)
    }
}

fn mix_buffers(mic: &mut Vec<f32>, loopback: &[f32]) {
    mic.resize(mic.len().max(loopback.len()), 0.0);
    for (m, l) in mic.iter_mut().zip(loopback) {
        *m = (*m + l).clamp(-1.0, 1.0);
    }
}

pub(crate) fn validate_wav(spec: hound::WavSpec) -> Result<(), String> {
    let ok = match spec.sample_format {
        hound::SampleFormat::Float => spec.bits_per_sample == 32,
        hound::SampleFormat::Int => matches!(spec.bits_per_sample, 8 | 16 | 24 | 32),
    };
    if spec.channels == 0 || !(1_000..=384_000).contains(&spec.sample_rate) || !ok {
        return Err("Unsupported WAV format".into());
    }
    Ok(())
}

pub(crate) fn read_wav_mono<R: Read>(
    r: &mut hound::WavReader<R>,
    out: &mut Vec<f32>,
    max_frames: usize,
) -> Result<usize, String> {
    out.clear();
    let spec = r.spec();
    let (ch, inv) = (spec.channels as usize, 1.0 / spec.channels as f32);
    let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
    let mut next = || match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().next().map(|s| {
            let v = s.map_err(|e| e.to_string())?;
            v.is_finite()
                .then_some(v.clamp(-1.0, 1.0))
                .ok_or_else(|| "Invalid WAV sample".into())
        }),
        hound::SampleFormat::Int => r
            .samples::<i32>()
            .next()
            .map(|s| s.map(|v| v as f32 / scale).map_err(|e| e.to_string())),
    };
    for _ in 0..max_frames {
        let Some(first) = next() else { break };
        let mut sum = first?;
        for _ in 1..ch {
            sum += next().ok_or("Truncated WAV frame")??;
        }
        out.push((sum * inv).clamp(-1.0, 1.0));
    }
    Ok(out.len())
}

pub fn wav(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = r.spec();
    validate_wav(spec)?;
    let max_frames = spec.sample_rate as usize * LIMIT_SECONDS as usize;
    let mut out = Vec::with_capacity((r.duration() as usize).min(max_frames));
    read_wav_mono(&mut r, &mut out, max_frames)?;
    Ok((out, spec.sample_rate))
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
    fn streaming_resample_matches_single_pass_across_packet_boundaries() {
        for rate in [8_000, 16_000, 22_050, 44_100, 48_000, 384_000] {
            let input: Vec<_> = (0..5003).map(|i| (i as f32 * 0.03).sin()).collect();
            let mut filter = Resampler::new(rate);
            let mut actual = Vec::new();
            for packet in input.chunks(127) {
                actual.extend(filter.push(packet, false));
            }
            actual.extend(filter.push(&[], true));
            assert_eq!(actual.len(), input.len() * RATE as usize / rate as usize);
            assert!(actual == resample(&input, rate), "rate {rate}");
        }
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
