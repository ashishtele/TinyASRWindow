use std::{
    ffi::c_void,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::core::{Error as WinError, Result as WinResult, GUID};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};

#[path = "wasapi_loopback/teams.rs"]
mod teams;

pub const SAMPLE_RATE: u32 = 16000;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * 60;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    System,
    Teams,
}

#[derive(Clone, Copy)]
enum CaptureFormat {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
}

struct Defer<F: FnMut()>(F);
impl<F: FnMut()> Drop for Defer<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Shared {
    running: AtomicBool,
    data: Mutex<Vec<f32>>,
    error: Mutex<Option<String>>,
    error_flag: Arc<AtomicBool>,
}

pub struct WasapiLoopback {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
    source: Source,
}

impl WasapiLoopback {
    pub fn new(error_flag: Arc<AtomicBool>) -> Result<Self, String> {
        Ok(Self {
            shared: Arc::new(Shared {
                error_flag,
                ..Shared::default()
            }),
            handle: None,
            source: Source::System,
        })
    }

    pub fn start(&mut self, gain: f32) -> Result<(), String> {
        self.start_source(gain, Source::System)
    }

    #[allow(dead_code)] // The standalone system-loopback example shares this module.
    pub fn start_teams(&mut self, gain: f32) -> Result<(), String> {
        self.start_source(gain, Source::Teams)
    }

    fn start_source(&mut self, gain: f32, source: Source) -> Result<(), String> {
        if let Some(handle) = &self.handle {
            if self.source != source || handle.is_finished() {
                return Err("Stop loopback capture before changing or restarting it".into());
            }
            return Ok(());
        }
        if self.source != source {
            // Never expose undrained system audio as Teams audio after a restart.
            lock(&self.shared.data).clear();
            self.source = source;
        }
        self.shared.running.store(true, Ordering::Relaxed);
        let (shared, (tx, rx)) = (Arc::clone(&self.shared), channel());
        let h = thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                run_capture(&shared, gain, source, &tx)
            }));
            let err = match r {
                Ok(Ok(())) => return,
                Ok(Err(e)) if source == Source::Teams => format!("Teams audio: {e}"),
                Ok(Err(e)) => e.to_string(),
                Err(p) => format!("Loopback thread panicked: {p:?}"),
            };
            let _ = tx.send(Err(err.clone()));
            *lock(&shared.error) = Some(err);
            shared.error_flag.store(true, Ordering::Relaxed);
        });
        let res = rx
            .recv()
            .unwrap_or_else(|_| Err("Loopback capture thread stopped".into()));
        if res.is_ok() {
            self.handle = Some(h);
        } else {
            let _ = h.join();
        }
        res
    }

    pub fn take_data(&self) -> Vec<f32> {
        std::mem::take(&mut *lock(&self.shared.data))
    }

    pub fn level(&self) -> f32 {
        lock(&self.shared.data)
            .iter()
            .rev()
            .take(SAMPLE_RATE as usize / 10)
            .fold(0.0_f32, |m, s| m.max(s.abs()))
    }

    pub fn check_error(&self) -> Option<String> {
        lock(&self.shared.error).take()
    }

    pub fn stop(&mut self) {
        self.shared.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WasapiLoopback {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe fn system_client() -> WinResult<(IAudioClient, WAVEFORMATEX, CaptureFormat)> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let client: IAudioClient = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)?
        .Activate(CLSCTX_ALL, None)?;
    let fmt_ptr = client.GetMixFormat()?;
    let _fmt_mem = Defer(|| CoTaskMemFree(Some(fmt_ptr.cast::<c_void>())));
    let cap_fmt = detect_format(fmt_ptr)
        .filter(|_| (*fmt_ptr).nChannels > 0 && (*fmt_ptr).nSamplesPerSec > 0)
        .ok_or_else(|| WinError::new(E_FAIL, "Unsupported system audio format"))?;

    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        1_000_000,
        0,
        fmt_ptr,
        None,
    )?;
    Ok((client, *fmt_ptr, cap_fmt))
}

unsafe fn run_capture(
    shared: &Shared,
    gain: f32,
    source: Source,
    ready_tx: &Sender<Result<(), String>>,
) -> WinResult<()> {
    let apartment = match source {
        Source::System => COINIT_APARTMENTTHREADED,
        Source::Teams => COINIT_MULTITHREADED,
    };
    CoInitializeEx(None, apartment).ok()?;
    let _com = Defer(|| CoUninitialize());
    let target = match source {
        Source::System => None,
        Source::Teams => Some(teams::Target::find()?),
    };
    let (client, fmt, cap_fmt) = match &target {
        None => system_client()?,
        Some(target) => (target.activate()?, teams::FORMAT, CaptureFormat::Pcm16),
    };
    let (ch, src_rate) = (fmt.nChannels as usize, fmt.nSamplesPerSec);
    let stride = fmt.nBlockAlign as usize;

    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    let _stop = Defer(|| drop(client.Stop()));
    if let Some(target) = &target {
        target.check_alive()?;
    }
    let _ = ready_tx.send(Ok(()));

    let (mut mono, mut resampled) = (Vec::new(), Vec::new());
    while shared.running.load(Ordering::Relaxed) {
        if capture.GetNextPacketSize()? == 0 {
            if let Some(target) = &target {
                target.wait_for_audio()?;
            } else {
                thread::sleep(Duration::from_millis(5));
            }
            continue;
        }
        let (mut ptr, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
        capture.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)?;
        if frames > 0 {
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            if !silent && ptr.is_null() {
                let _ = capture.ReleaseBuffer(frames);
                return Err(WinError::new(E_FAIL, "Missing system audio buffer"));
            }
            if silent {
                mono.clear();
                mono.resize(frames as usize, 0.0);
            } else {
                let bytes = std::slice::from_raw_parts(ptr, frames as usize * stride);
                convert_into(&mut mono, bytes, ch, cap_fmt, gain);
            }
        }
        capture.ReleaseBuffer(frames)?;
        if let Some(target) = &target {
            target.check_alive()?;
        }
        if frames > 0 {
            let samples = if src_rate != SAMPLE_RATE {
                resample_into(&mut resampled, &mono, src_rate, SAMPLE_RATE);
                &resampled
            } else {
                &mono
            };
            let mut buf = lock(&shared.data);
            let keep = MAX_SAMPLES.saturating_sub(buf.len()).min(samples.len());
            buf.extend_from_slice(&samples[..keep]);
        }
    }
    Ok(())
}

unsafe fn detect_format(fmt: *const WAVEFORMATEX) -> Option<CaptureFormat> {
    let mut tag = (*fmt).wFormatTag;
    let bits = (*fmt).wBitsPerSample;
    if usize::from((*fmt).nBlockAlign) * 8 != usize::from((*fmt).nChannels) * usize::from(bits) {
        return None;
    }
    if tag == 0xFFFE {
        if (*fmt).cbSize < 22 {
            return None;
        }
        let sub = ptr::addr_of!((*(fmt as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned();
        let ks = |t: u128| GUID::from_u128((t << 96) | 0x0000_0010_8000_00aa_0038_9b71);
        tag = [(1, ks(1)), (3, ks(3))]
            .into_iter()
            .find_map(|(t, g)| (sub == g).then_some(t))
            .unwrap_or(0);
    }
    match (tag, bits) {
        (3, 32) => Some(CaptureFormat::Float32),
        (1, 16) => Some(CaptureFormat::Pcm16),
        (1, 24) => Some(CaptureFormat::Pcm24),
        (1, 32) => Some(CaptureFormat::Pcm32),
        _ => None,
    }
}

fn convert_into(out: &mut Vec<f32>, bytes: &[u8], ch: usize, fmt: CaptureFormat, gain: f32) {
    out.clear();
    let (w, is_f32) = match fmt {
        CaptureFormat::Float32 => (4, true),
        CaptureFormat::Pcm16 => (2, false),
        CaptureFormat::Pcm24 => (3, false),
        CaptureFormat::Pcm32 => (4, false),
    };
    let decode = |c: &[u8]| {
        let mut b = [0u8; 4];
        b[4 - w..].copy_from_slice(c);
        if is_f32 {
            f32::from_le_bytes(b)
        } else {
            i32::from_le_bytes(b) as f32 / 2_147_483_648.0
        }
    };
    let inv = gain / ch as f32;
    out.extend(
        bytes
            .chunks_exact(ch * w)
            .map(|f| (f.chunks_exact(w).map(decode).sum::<f32>() * inv).clamp(-1.0, 1.0)),
    );
}

fn resample_into(out: &mut Vec<f32>, input: &[f32], from_rate: u32, to_rate: u32) {
    out.clear();
    if from_rate == to_rate || input.is_empty() {
        return out.extend_from_slice(input);
    }
    let (ratio, last) = (f64::from(from_rate) / f64::from(to_rate), input.len() - 1);
    out.reserve((input.len() * to_rate as usize) / from_rate as usize + 1);
    let mut i = 0usize;
    while (i as f64 * ratio) as usize <= last {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let a = input[idx];
        out.push(a + (input[(idx + 1).min(last)] - a) * (pos - idx as f64) as f32);
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
        let mut out = Vec::new();
        resample_into(&mut out, input, from_rate, to_rate);
        out
    }

    #[test]
    fn test_resample() {
        let input: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample_linear(&input, 48000, 16000);
        assert_eq!(out.len(), 16000);
    }

    #[test]
    fn pcm16_is_converted_to_mono_and_gain_is_applied() {
        let input = [16384i16, -16384, 16384, 16384].map(i16::to_le_bytes);
        let mut out = Vec::new();
        convert_into(&mut out, input.as_flattened(), 2, CaptureFormat::Pcm16, 0.5);
        assert_eq!(out, [0.0, 0.25]);
    }

    #[test]
    fn teams_pcm_matches_the_mono_asr_stream_and_clips_gain() {
        let fmt = teams::FORMAT;
        let format = unsafe { detect_format(&fmt) }.unwrap();
        let input = [i16::MIN, -8192, 0, 8192, i16::MAX].map(i16::to_le_bytes);
        let mut out = Vec::new();
        convert_into(
            &mut out,
            input.as_flattened(),
            fmt.nChannels as usize,
            format,
            2.0,
        );
        assert_eq!(out, [-1.0, -0.5, 0.0, 0.5, 1.0]);
        assert_eq!(fmt.nSamplesPerSec as usize, SAMPLE_RATE as usize);
        assert_eq!(fmt.nAvgBytesPerSec as usize, SAMPLE_RATE as usize * 2);
    }

    #[test]
    fn teams_start_cannot_succeed_on_an_existing_system_worker() {
        let mut capture = WasapiLoopback::new(Arc::default()).unwrap();
        let (tx, rx) = channel::<()>();
        capture.handle = Some(thread::spawn(move || {
            let _ = rx.recv();
        }));
        let result = capture.start_teams(1.0);
        drop(tx);
        capture.stop();
        assert!(result.is_err());
    }

    #[test]
    fn playback_requires_matching_frame_stride_and_float_width() {
        let mut fmt = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            ..Default::default()
        };
        assert!(matches!(
            unsafe { detect_format(&fmt) },
            Some(CaptureFormat::Float32)
        ));
        fmt.nBlockAlign = 4;
        assert!(unsafe { detect_format(&fmt) }.is_none());
        fmt.wBitsPerSample = 16;
        assert!(unsafe { detect_format(&fmt) }.is_none());
        fmt.wFormatTag = 0xFFFE;
        assert!(unsafe { detect_format(&fmt) }.is_none());
    }
}
