use std::{
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::channel,
        Arc, Mutex,
    },
    time::Duration,
};

use windows::Win32::{
    Media::Audio::*,
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    },
};

pub const SAMPLE_RATE: u32 = 16000;
const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const KSDATAFORMAT_SUBTYPE_PCM: windows::core::GUID =
    windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
    windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Clone, Copy)]
enum CaptureFormat {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
}

pub struct WasapiLoopback {
    running: Arc<Mutex<bool>>,
    thread_handle: Option<std::thread::JoinHandle<()>>,
    data: Arc<Mutex<Vec<f32>>>,
    error: Arc<Mutex<Option<String>>>,
    error_flag: Arc<AtomicBool>,
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

impl WasapiLoopback {
    pub fn new(error_flag: Arc<AtomicBool>) -> Result<Self, String> {
        Ok(Self {
            running: Arc::new(Mutex::new(false)),
            thread_handle: None,
            data: Arc::new(Mutex::new(Vec::new())),
            error: Arc::new(Mutex::new(None)),
            error_flag,
        })
    }

    pub fn start(&mut self, gain: f32) -> Result<(), String> {
        if self.thread_handle.is_some() {
            return Ok(());
        }

        *self
            .running
            .lock()
            .map_err(|_| "Loopback state lock failed")? = true;
        let running = Arc::clone(&self.running);
        let data = Arc::clone(&self.data);
        let error = Arc::clone(&self.error);
        let error_flag = Arc::clone(&self.error_flag);
        let (ready_tx, ready_rx) = channel();

        self.thread_handle = Some(std::thread::spawn(move || {
            capture_thread(running, data, error, error_flag, gain, ready_tx);
        }));

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("Loopback capture thread stopped during initialization".into()),
        }
    }

    pub fn take_data(&self) -> Vec<f32> {
        std::mem::take(&mut *self.data.lock().unwrap())
    }

    pub fn check_error(&self) -> Option<String> {
        self.error.lock().map(|mut e| e.take()).unwrap_or(None)
    }

    pub fn stop(&mut self) {
        *self.running.lock().unwrap() = false;
        if let Some(handle) = self.thread_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WasapiLoopback {
    fn drop(&mut self) {
        self.stop();
    }
}

fn capture_thread(
    running: Arc<Mutex<bool>>,
    data: Arc<Mutex<Vec<f32>>>,
    error: Arc<Mutex<Option<String>>>,
    error_flag: Arc<AtomicBool>,
    gain: f32,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() {
            return Err(format!("COM init failed: {:?}", hr));
        }
        let _apartment = ComApartment;

        let enumerator: IMMDeviceEnumerator =
            match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                Ok(v) => v,
                Err(e) => return Err(format!("Failed to create device enumerator: {:?}", e)),
            };
        let device = match enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
            Ok(v) => v,
            Err(e) => return Err(format!("Failed to get default render device: {:?}", e)),
        };
        let client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
            Ok(v) => v,
            Err(e) => return Err(format!("Failed to activate audio client: {:?}", e)),
        };
        let format_ptr = match client.GetMixFormat() {
            Ok(v) => v,
            Err(e) => return Err(format!("Failed to get mix format: {:?}", e)),
        };
        let format = *format_ptr;
        let capture_format = match detect_capture_format(format_ptr, format.wFormatTag) {
            Some(format) => format,
            None => {
                CoTaskMemFree(Some(format_ptr.cast()));
                return Err(format!(
                    "Unsupported system audio format: tag={}, bits={}",
                    { format.wFormatTag },
                    { format.wBitsPerSample }
                ));
            }
        };

        let channels = format.nChannels as usize;
        let source_rate = format.nSamplesPerSec;

        // Shared-mode loopback works reliably only when initialization and
        // capture_client calls happen in the same COM apartment/thread.
        let hr = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            1_000_000,
            0,
            &*format_ptr,
            None,
        );
        if hr.is_err() {
            CoTaskMemFree(Some(format_ptr.cast()));
            return Err(format!("Failed to initialize audio client: {:?}", hr));
        }

        let capture_client: IAudioCaptureClient = match client.GetService() {
            Ok(v) => v,
            Err(e) => {
                CoTaskMemFree(Some(format_ptr.cast()));
                return Err(format!("Failed to get capture client: {:?}", e));
            }
        };
        if let Err(e) = client.Start() {
            CoTaskMemFree(Some(format_ptr.cast()));
            return Err(format!("Failed to start capture: {:?}", e));
        }
        CoTaskMemFree(Some(format_ptr.cast()));

        let _ = ready_tx.send(Ok(()));

        while *running.lock().unwrap_or_else(|e| e.into_inner()) {
            let frames = match capture_client.GetNextPacketSize() {
                Ok(v) => v,
                Err(e) => {
                    let message = format!("GetNextPacketSize failed: {:?}", e);
                    *error.lock().unwrap() = Some(message.clone());
                    error_flag.store(true, Ordering::Relaxed);
                    break;
                }
            };

            if frames == 0 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            let mut data_ptr: *mut u8 = ptr::null_mut();
            let mut frames_read = 0;
            let mut flags = 0;
            if let Err(e) =
                capture_client.GetBuffer(&mut data_ptr, &mut frames_read, &mut flags, None, None)
            {
                let message = format!("GetBuffer failed: {:?}", e);
                *error.lock().unwrap() = Some(message.clone());
                error_flag.store(true, Ordering::Relaxed);
                break;
            }

            if frames_read > 0 {
                let converted = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    vec![0.0; frames_read as usize]
                } else if !data_ptr.is_null() {
                    convert_audio_to_mono(
                        data_ptr,
                        frames_read as usize,
                        channels,
                        capture_format,
                        gain,
                    )
                } else {
                    let _ = capture_client.ReleaseBuffer(frames_read);
                    return Err("Missing system audio buffer".into());
                };
                let resampled = if source_rate != SAMPLE_RATE {
                    resample_linear(&converted, source_rate, SAMPLE_RATE)
                } else {
                    converted
                };
                if let Ok(mut buf) = data.lock() {
                    buf.extend_from_slice(&resampled);
                }
            }
            capture_client
                .ReleaseBuffer(frames_read)
                .map_err(|e| format!("ReleaseBuffer failed: {e}"))?;
        }

        let _ = client.Stop();
        Ok(())
    }));

    match result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            let _ = ready_tx.send(Err(e.clone()));
            *error.lock().unwrap() = Some(e);
            error_flag.store(true, Ordering::Relaxed);
        }
        Err(panic) => {
            let message = format!("Loopback thread panicked: {:?}", panic);
            let _ = ready_tx.send(Err(message.clone()));
            *error.lock().unwrap() = Some(message);
            error_flag.store(true, Ordering::Relaxed);
        }
    }
}

fn detect_capture_format(format_ptr: *const WAVEFORMATEX, tag: u16) -> Option<CaptureFormat> {
    unsafe {
        let tag = u32::from(tag);
        if tag == WAVE_FORMAT_EXTENSIBLE as u32 {
            let ext = format_ptr as *const WAVEFORMATEXTENSIBLE;
            let sub_format = std::ptr::addr_of!((*ext).SubFormat).read_unaligned();
            if sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                return Some(CaptureFormat::Float32);
            }
            if sub_format == KSDATAFORMAT_SUBTYPE_PCM {
                return pcm_format((*format_ptr).wBitsPerSample);
            }
            return None;
        }
        if tag == WAVE_FORMAT_IEEE_FLOAT as u32 {
            return Some(CaptureFormat::Float32);
        }
        if tag == WAVE_FORMAT_PCM as u32 {
            return pcm_format((*format_ptr).wBitsPerSample);
        }
        None
    }
}

fn pcm_format(bits: u16) -> Option<CaptureFormat> {
    match bits {
        16 => Some(CaptureFormat::Pcm16),
        24 => Some(CaptureFormat::Pcm24),
        32 => Some(CaptureFormat::Pcm32),
        _ => None,
    }
}

fn convert_audio_to_mono(
    data_ptr: *const u8,
    frames: usize,
    channels: usize,
    format: CaptureFormat,
    gain: f32,
) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(frames);
    unsafe {
        match format {
            CaptureFormat::Float32 => {
                let data = std::slice::from_raw_parts(data_ptr as *const f32, frames * channels);
                for frame in data.chunks_exact(channels) {
                    let value = frame.iter().sum::<f32>() / channels as f32;
                    out.push((value * gain).clamp(-1.0, 1.0));
                }
            }
            CaptureFormat::Pcm16 => {
                let data = std::slice::from_raw_parts(data_ptr as *const i16, frames * channels);
                for frame in data.chunks_exact(channels) {
                    let value =
                        frame.iter().map(|v| *v as f32 / 32768.0).sum::<f32>() / channels as f32;
                    out.push((value * gain).clamp(-1.0, 1.0));
                }
            }
            CaptureFormat::Pcm24 => {
                let data = std::slice::from_raw_parts(data_ptr, frames * channels * 3);
                for frame in data.chunks_exact(channels * 3) {
                    let mut sum = 0.0;
                    for channel in frame.chunks_exact(3) {
                        let raw = (channel[0] as i32)
                            | ((channel[1] as i32) << 8)
                            | ((channel[2] as i32) << 16);
                        let signed = if raw & 0x800000 != 0 {
                            raw - 0x1000000
                        } else {
                            raw
                        };
                        sum += signed as f32 / 8388608.0;
                    }
                    out.push((sum / channels as f32 * gain).clamp(-1.0, 1.0));
                }
            }
            CaptureFormat::Pcm32 => {
                let data = std::slice::from_raw_parts(data_ptr as *const i32, frames * channels);
                for frame in data.chunks_exact(channels) {
                    let value = frame.iter().map(|v| *v as f32 / 2147483648.0).sum::<f32>()
                        / channels as f32;
                    out.push((value * gain).clamp(-1.0, 1.0));
                }
            }
        }
    }
    out
}

fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = (input.len() as f64 / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos as usize;
        let frac = src_pos - idx as f64;
        if idx + 1 < input.len() {
            out.push(input[idx] + (input[idx + 1] - input[idx]) * frac as f32);
        } else if idx < input.len() {
            out.push(input[idx]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resample() {
        let input: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample_linear(&input, 48000, 16000);
        assert_eq!(out.len(), 16000);
    }

    #[test]
    fn pcm16_is_converted_to_mono_and_gain_is_applied() {
        let input = [16384i16, -16384i16];
        let out = convert_audio_to_mono(input.as_ptr().cast(), 1, 2, CaptureFormat::Pcm16, 0.5);
        assert_eq!(out.len(), 1);
        assert!(out[0].abs() < 0.001);
    }
}
