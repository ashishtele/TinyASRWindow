use std::{
    ffi::c_void,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use windows::Win32::{
    Foundation::*,
    Media::Audio::*,
    System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
};

pub const SAMPLE_RATE: u32 = 16000;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const KSDATAFORMAT_SUBTYPE_PCM: windows::core::GUID = windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID = windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

struct ComPtr { ptr: *mut c_void }
unsafe impl Send for ComPtr {}
unsafe impl Sync for ComPtr {}
impl Clone for ComPtr { fn clone(&self) -> Self { Self { ptr: self.ptr } } }
impl Copy for ComPtr {}
impl ComPtr {
    fn from_interface<T: windows::core::Interface>(iface: &T) -> Self { Self { ptr: iface.as_raw() } }
    fn to_interface<T: windows::core::Interface>(&self) -> T { unsafe { std::mem::transmute_copy(&self.ptr) } }
}

pub struct WasapiLoopback {
    client: ComPtr,
    capture_client: ComPtr,
    format: WAVEFORMATEX,
    buffer_frames: u32,
    running: Arc<Mutex<bool>>,
    thread_handle: Option<std::thread::JoinHandle<()>>,
    data: Arc<Mutex<Vec<f32>>>,
    error: Arc<Mutex<Option<String>>>,
    error_flag: Arc<AtomicBool>,
}

impl WasapiLoopback {
    pub fn new(error_flag: Arc<AtomicBool>) -> Result<Self, String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_err() { return Err(format!("COM init failed: {:?}", hr)); }

            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("Failed to create device enumerator: {:?}", e))?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("Failed to get default render device: {:?}", e))?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Failed to activate audio client: {:?}", e))?;

            let format_ptr = client.GetMixFormat().map_err(|e| format!("Failed to get mix format: {:?}", e))?;
            let mix_format = *format_ptr;
            let tag = mix_format.wFormatTag;
            let channels = mix_format.nChannels;
            let rate = mix_format.nSamplesPerSec;
            let bits = mix_format.wBitsPerSample;
            let block_align = mix_format.nBlockAlign;
            let avg_bytes = mix_format.nAvgBytesPerSec;
            let ext_size = mix_format.cbSize;
            eprintln!("[DEBUG] Mix format: tag={}, channels={}, rate={}, bits={}, block_align={}, avg_bytes={}, ext_size={}", tag, channels, rate, bits, block_align, avg_bytes, ext_size);

            let is_supported = if u32::from(tag) == WAVE_FORMAT_EXTENSIBLE as u32 {
                let ext_format = format_ptr as *const windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE;
                let sub_format = unsafe { std::ptr::addr_of!((*ext_format).SubFormat).read_unaligned() };
                sub_format == KSDATAFORMAT_SUBTYPE_PCM || sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            } else {
                u32::from(tag) == WAVE_FORMAT_PCM as u32 || u32::from(tag) == WAVE_FORMAT_IEEE_FLOAT as u32
            };
            if !is_supported { return Err(format!("Unsupported format tag: {}", tag)); }

            // Canonical IEEE_FLOAT format for Initialize
            let capture_format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
                nChannels: channels,
                nSamplesPerSec: rate,
                wBitsPerSample: 32,
                nBlockAlign: channels * 4,
                nAvgBytesPerSec: rate * (channels as u32) * 4,
                cbSize: 0,
            };
            eprintln!("[DEBUG] Capture format: IEEE_FLOAT, channels={}, rate={}", channels, rate);

            CoTaskMemFree(Some(format_ptr as *mut c_void));

            let ref_time = 0i64;
            let hr = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, ref_time, 0, &capture_format, Some(ptr::null()));
            if hr.is_err() { return Err(format!("Failed to initialize audio client: {:?}", hr)); }

            let buffer_frames = client.GetBufferSize().map_err(|e| format!("Failed to get buffer size: {:?}", e))?;
            let capture_client: IAudioCaptureClient = client.GetService()
                .map_err(|e| format!("Failed to get capture client: {:?}", e))?;
            let hr = client.Start();
            if hr.is_err() { return Err(format!("Failed to start capture: {:?}", hr)); }

            Ok(Self {
                client: ComPtr::from_interface(&client),
                capture_client: ComPtr::from_interface(&capture_client),
                format: capture_format,
                buffer_frames,
                running: Arc::new(Mutex::new(true)),
                thread_handle: None,
                data: Arc::new(Mutex::new(Vec::new())),
                error: Arc::new(Mutex::new(None)),
                error_flag,
            })
        }
    }

    pub fn start(&mut self, gain: f32) {
        let client = self.client;
        let capture_client = self.capture_client;
        let format = self.format;
        let running = Arc::clone(&self.running);
        let data = Arc::clone(&self.data);
        let error = Arc::clone(&self.error);
        let error_flag = Arc::clone(&self.error_flag);

        self.thread_handle = Some(std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                unsafe {
                    let client: IAudioClient = client.to_interface();
                    let capture_client: IAudioCaptureClient = capture_client.to_interface();
                    let channels = format.nChannels as usize;

                    while *running.lock().unwrap() {
                        let frames_result = capture_client.GetNextPacketSize();
                        let frames = match frames_result {
                            Ok(f) => f,
                            Err(e) => {
                                *error.lock().unwrap() = Some(format!("GetNextPacketSize failed: {:?}", e));
                                error_flag.store(true, Ordering::Relaxed);
                                eprintln!("[DEBUG] Loopback thread: GetNextPacketSize error: {:?}", e);
                                break;
                            }
                        };

                        if frames == 0 {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }

                        let mut data_ptr: *mut u8 = ptr::null_mut();
                        let mut frames_read = 0;
                        let mut flags = 0;
                        let buffer_result = capture_client.GetBuffer(&mut data_ptr, &mut frames_read, &mut flags, None, None);
                        if buffer_result.is_err() {
                            *error.lock().unwrap() = Some(format!("GetBuffer failed: {:?}", buffer_result));
                            error_flag.store(true, Ordering::Relaxed);
                            eprintln!("[DEBUG] Loopback thread: GetBuffer error: {:?}", buffer_result);
                            break;
                        }

                        if frames_read > 0 && !data_ptr.is_null() {
                            eprintln!("[DEBUG] Loopback thread: Got {} frames", frames_read);
                            let converted = convert_ieee_float_to_mono(data_ptr, frames_read as usize, channels, gain);
                            let resampled = if format.nSamplesPerSec != SAMPLE_RATE {
                                resample_linear(&converted, format.nSamplesPerSec, SAMPLE_RATE)
                            } else { converted };
                            let mut buf = data.lock().unwrap();
                            buf.extend_from_slice(&resampled);
                        }
                        capture_client.ReleaseBuffer(frames_read).ok();
                    }
                    client.Stop().ok();
                }
            }));
            if let Err(panic) = result {
                *error.lock().unwrap() = Some(format!("Loopback thread panicked: {:?}", panic));
                error_flag.store(true, Ordering::Relaxed);
                eprintln!("[DEBUG] Loopback thread panicked: {:?}", panic);
            }
        }));
    }

    pub fn take_data(&self) -> Vec<f32> { self.data.lock().unwrap().drain(..).collect() }
    pub fn check_error(&self) -> Option<String> { self.error.lock().unwrap().take() }
    pub fn stop(&mut self) {
        *self.running.lock().unwrap() = false;
        if let Some(h) = self.thread_handle.take() { h.join().ok(); }
    }
}
impl Drop for WasapiLoopback { fn drop(&mut self) { self.stop(); unsafe { CoUninitialize(); } } }

fn convert_ieee_float_to_mono(data_ptr: *const u8, frames: usize, channels: usize, gain: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    unsafe {
        let data = std::slice::from_raw_parts(data_ptr as *const f32, frames * channels);
        for frame in data.chunks_exact(channels) {
            let sum: f32 = frame.iter().sum();
            out.push((sum / channels as f32 * gain).clamp(-1.0, 1.0));
        }
    }
    out
}

fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() { return input.to_vec(); }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = (input.len() as f64 / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos as usize;
        let frac = src_pos - idx as f64;
        if idx + 1 < input.len() {
            out.push(input[idx] + (input[idx+1] - input[idx]) * frac as f32);
        } else if idx < input.len() { out.push(input[idx]); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn test_resample() {
        let input: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample_linear(&input, 48000, 16000);
        assert_eq!(out.len(), 16000);
    }
}
