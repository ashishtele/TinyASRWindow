// Standalone loopback test - copies wasapi_loopback code with EXTENSIBLE fix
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

const SAMPLE_RATE: u32 = 16000;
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

struct WasapiLoopback {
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
    fn new(error_flag: Arc<AtomicBool>) -> Result<Self, String> {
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
            let format = *format_ptr;
            eprintln!("[DEBUG] Mix format: tag={}, channels={}, rate={}, bits={}, block_align={}, avg_bytes={}, ext_size={}", format.wFormatTag, format.nChannels, format.nSamplesPerSec, format.wBitsPerSample, format.nBlockAlign, format.nAvgBytesPerSec, format.cbSize);
            CoTaskMemFree(Some(format_ptr as *mut c_void));
            
            // Check format (including EXTENSIBLE)
            let format_tag = format.wFormatTag;
            let is_supported = if u32::from(format_tag) == WAVE_FORMAT_EXTENSIBLE as u32 {
                let ext_format = format_ptr as *const windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE;
                let sub_format = unsafe { std::ptr::addr_of!((*ext_format).SubFormat).read_unaligned() };
                sub_format == KSDATAFORMAT_SUBTYPE_PCM || sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            } else {
                u32::from(format_tag) == WAVE_FORMAT_PCM as u32 || u32::from(format_tag) == WAVE_FORMAT_IEEE_FLOAT as u32
            };
            if !is_supported { return Err(format!("Unsupported format tag: {}", format_tag)); }
            
            let ref_time = 0i64; // Default buffer duration
            let hr = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, ref_time, 0, &format, Some(ptr::null()));
            if hr.is_err() { return Err(format!("Failed to initialize audio client: {:?}", hr)); }
            
            let buffer_frames = client.GetBufferSize().map_err(|e| format!("Failed to get buffer size: {:?}", e))?;
            let capture_client: IAudioCaptureClient = client.GetService()
                .map_err(|e| format!("Failed to get capture client: {:?}", e))?;
            let hr = client.Start();
            if hr.is_err() { return Err(format!("Failed to start capture: {:?}", hr)); }
            
            Ok(Self {
                client: ComPtr::from_interface(&client),
                capture_client: ComPtr::from_interface(&capture_client),
                format,
                buffer_frames,
                running: Arc::new(Mutex::new(true)),
                thread_handle: None,
                data: Arc::new(Mutex::new(Vec::new())),
                error: Arc::new(Mutex::new(None)),
                error_flag,
            })
        }
    }
    
    fn get_effective_format_tag(&self) -> u32 {
        let format_tag = u32::from(self.format.wFormatTag);
        if format_tag == WAVE_FORMAT_EXTENSIBLE as u32 {
            let ext_format = &self.format as *const WAVEFORMATEX as *const windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE;
            let sub_format = unsafe { std::ptr::addr_of!((*ext_format).SubFormat).read_unaligned() };
            if sub_format == KSDATAFORMAT_SUBTYPE_PCM { WAVE_FORMAT_PCM as u32 }
            else if sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT { WAVE_FORMAT_IEEE_FLOAT as u32 }
            else { format_tag }
        } else { format_tag }
    }
    
    fn start(&mut self, gain: f32) {
        let client = self.client;
        let capture_client = self.capture_client;
        let format = self.format;
        let format_tag = self.get_effective_format_tag();
        let bytes_per_frame = (format.nChannels as usize) * (format.wBitsPerSample as usize / 8);
        let running = Arc::clone(&self.running);
        let data = Arc::clone(&self.data);
        let error = Arc::clone(&self.error);
        let error_flag = Arc::clone(&self.error_flag);
        
        self.thread_handle = Some(std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                unsafe {
                    let client: IAudioClient = client.to_interface();
                    let capture_client: IAudioCaptureClient = capture_client.to_interface();
                    let mut frames_available = 0;
                    
                    while *running.lock().unwrap() {
                        let frames_result = capture_client.GetNextPacketSize();
                        let frames = match frames_result {
                            Ok(f) => f,
                            Err(e) => {
                                *error.lock().unwrap() = Some(format!("GetNextPacketSize failed: {:?}", e));
                                error_flag.store(true, Ordering::Relaxed);
                                eprintln!("[TEST] GetNextPacketSize error: {:?}", e);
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
                            eprintln!("[TEST] GetBuffer error: {:?}", buffer_result);
                            break;
                        }
                        
                        if frames_read > 0 && !data_ptr.is_null() {
                            eprintln!("[TEST] Got {} frames", frames_read);
                            let converted = convert_audio_buffer(data_ptr, frames_read as usize, &format, bytes_per_frame, gain, format_tag);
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
                eprintln!("[TEST] Loopback thread panicked: {:?}", panic);
            }
        }));
    }
    
    fn take_data(&self) -> Vec<f32> { self.data.lock().unwrap().drain(..).collect() }
    fn check_error(&self) -> Option<String> { self.error.lock().unwrap().take() }
    fn stop(&mut self) {
        *self.running.lock().unwrap() = false;
        if let Some(h) = self.thread_handle.take() { h.join().ok(); }
    }
}
impl Drop for WasapiLoopback { fn drop(&mut self) { self.stop(); unsafe { CoUninitialize(); } } }

fn convert_audio_buffer(data_ptr: *const u8, frames: usize, format: &WAVEFORMATEX, bytes_per_frame: usize, gain: f32, format_tag: u32) -> Vec<f32> {
    let channels = format.nChannels as usize;
    let bits = format.wBitsPerSample as usize;
    let mut out = Vec::with_capacity(frames);
    unsafe {
        if format_tag == WAVE_FORMAT_PCM as u32 && bits == 16 {
            let data = std::slice::from_raw_parts(data_ptr as *const i16, frames * channels);
            for frame in data.chunks_exact(channels) {
                let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                out.push((sum / channels as f32 * gain).clamp(-1.0, 1.0));
            }
        } else if format_tag == WAVE_FORMAT_PCM as u32 && bits == 24 {
            let data = std::slice::from_raw_parts(data_ptr, frames * bytes_per_frame);
            for frame in data.chunks_exact(bytes_per_frame) {
                let mut sum = 0.0f32;
                for ch in 0..channels {
                    let offset = ch * 3;
                    let sample = i32::from_le_bytes([frame[offset], frame[offset+1], frame[offset+2], 0]) >> 8;
                    sum += sample as f32 / 8388608.0;
                }
                out.push((sum / channels as f32 * gain).clamp(-1.0, 1.0));
            }
        } else if format_tag == WAVE_FORMAT_PCM as u32 && bits == 32 {
            let data = std::slice::from_raw_parts(data_ptr as *const i32, frames * channels);
            for frame in data.chunks_exact(channels) {
                let sum: f32 = frame.iter().map(|&s| s as f32 / 2147483648.0).sum();
                out.push((sum / channels as f32 * gain).clamp(-1.0, 1.0));
            }
        } else if format_tag == WAVE_FORMAT_IEEE_FLOAT as u32 && bits == 32 {
            let data = std::slice::from_raw_parts(data_ptr as *const f32, frames * channels);
            for frame in data.chunks_exact(channels) {
                let sum: f32 = frame.iter().sum();
                out.push((sum / channels as f32 * gain).clamp(-1.0, 1.0));
            }
        } else { out.resize(frames, 0.0); }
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

fn main() {
    println!("=== WASAPI Loopback Test ===");
    let error_flag = Arc::new(AtomicBool::new(false));
    
    println!("Creating WasapiLoopback...");
    let mut loopback = match WasapiLoopback::new(Arc::clone(&error_flag)) {
        Ok(lb) => { println!("✓ Created successfully"); lb }
        Err(e) => { eprintln!("✗ Failed: {}", e); return; }
    };
    
    println!("Starting capture...");
    loopback.start(1.0);
    std::thread::sleep(Duration::from_millis(500));
    
    if let Some(e) = loopback.check_error() { eprintln!("✗ Init error: {}", e); return; }
    println!("✓ Started, capturing for 5 seconds...");
    std::thread::sleep(Duration::from_secs(5));
    
    println!("Stopping...");
    loopback.stop();
    let data = loopback.take_data();
    println!("Captured {} samples ({:.2}s)", data.len(), data.len() as f32 / 16000.0);
    
    if data.is_empty() { eprintln!("✗ No audio captured!"); }
    else {
        let max = data.iter().map(|f| f.abs()).fold(0.0f32, f32::max);
        let rms = (data.iter().map(|f| f*f).sum::<f32>() / data.len() as f32).sqrt();
        println!("  Max: {:.4}, RMS: {:.4}", max, rms);
        if max < 0.001 { eprintln!("⚠ Silent - check audio output device"); }
        else { println!("✓ Audio captured!"); }
    }
    if error_flag.load(Ordering::Relaxed) { eprintln!("⚠ Error flag set"); }
}
