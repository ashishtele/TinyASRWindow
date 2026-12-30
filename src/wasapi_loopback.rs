use std::{
    ffi::c_void,
    ptr,
    sync::{Arc, Mutex},
    time::Duration,
};

use windows::Win32::{
    Foundation::*,
    Media::Audio::*,
    System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
};

pub const SAMPLE_RATE: u32 = 16000;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;

/// Raw COM pointer wrapper - Send + Sync
struct ComPtr {
    ptr: *mut c_void,
}

unsafe impl Send for ComPtr {}
unsafe impl Sync for ComPtr {}

impl Clone for ComPtr {
    fn clone(&self) -> Self {
        Self { ptr: self.ptr }
    }
}

impl Copy for ComPtr {}

impl ComPtr {
    fn from_interface<T: windows::core::Interface>(iface: &T) -> Self {
        Self { ptr: iface.as_raw() }
    }
    
    fn to_interface<T: windows::core::Interface>(&self) -> T {
        unsafe { std::mem::transmute_copy(&self.ptr) }
    }
}

/// WASAPI Loopback capture for system audio
pub struct WasapiLoopback {
    client: ComPtr,
    capture_client: ComPtr,
    format: WAVEFORMATEX,
    buffer_frames: u32,
    running: Arc<Mutex<bool>>,
    thread_handle: Option<std::thread::JoinHandle<()>>,
    data: Arc<Mutex<Vec<f32>>>,
    error: Arc<Mutex<Option<String>>>,
}

impl WasapiLoopback {
    /// Create and initialize WASAPI loopback capture
    pub fn new() -> Result<Self, String> {
        unsafe {
            // Initialize COM
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_err() {
                return Err(format!("COM init failed: {:?}", hr));
            }

            // Get default audio endpoint (render device for loopback)
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                &MMDeviceEnumerator,
                None,
                CLSCTX_ALL,
            ).map_err(|e| format!("Failed to create device enumerator: {:?}", e))?;

            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("Failed to get default render device: {:?}", e))?;

            // Activate audio client
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Failed to activate audio client: {:?}", e))?;

            // Get mix format
            let format_ptr = client.GetMixFormat().map_err(|e| format!("Failed to get mix format: {:?}", e))?;
            let format = *format_ptr;
            CoTaskMemFree(Some(format_ptr as *mut c_void));

            // Verify format is PCM or IEEE float
            let format_tag = format.wFormatTag;
            if u32::from(format_tag) != WAVE_FORMAT_PCM as u32 && u32::from(format_tag) != WAVE_FORMAT_IEEE_FLOAT as u32 {
                return Err(format!("Unsupported format tag: {}", format_tag));
            }

            // Initialize for loopback capture
            let ref_time = 10_000_000i64; // 1 second in 100ns units
            let hr = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                ref_time,
                0,
                &format,
                Some(ptr::null()),
            );
            if hr.is_err() {
                return Err(format!("Failed to initialize audio client: {:?}", hr));
            }

            // Get buffer size
            let buffer_frames = client.GetBufferSize().map_err(|e| format!("Failed to get buffer size: {:?}", e))?;

            // Get capture client
            let capture_client: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("Failed to get capture client: {:?}", e))?;

            // Start capture
            let hr = client.Start();
            if hr.is_err() {
                return Err(format!("Failed to start capture: {:?}", hr));
            }

            Ok(Self {
                client: ComPtr::from_interface(&client),
                capture_client: ComPtr::from_interface(&capture_client),
                format,
                buffer_frames,
                running: Arc::new(Mutex::new(true)),
                thread_handle: None,
                data: Arc::new(Mutex::new(Vec::new())),
                error: Arc::new(Mutex::new(None)),
            })
        }
    }

    /// Start the capture thread
    pub fn start(&mut self, gain: f32) {
        let client = self.client;
        let capture_client = self.capture_client;
        let format = self.format;
        let buffer_frames = self.buffer_frames;
        let running = Arc::clone(&self.running);
        let data = Arc::clone(&self.data);
        let error = Arc::clone(&self.error);

        self.thread_handle = Some(std::thread::spawn(move || {
            unsafe {
                let client: IAudioClient = client.to_interface();
                let capture_client: IAudioCaptureClient = capture_client.to_interface();
                
                let bytes_per_frame = (format.nChannels as usize) * (format.wBitsPerSample as usize / 8);
                let mut frames_available = 0;

                while *running.lock().unwrap() {
                    // Get next packet size
                    let frames_result = capture_client.GetNextPacketSize();
                    match frames_result {
                        Ok(frames) => {
                            frames_available = frames;
                        }
                        Err(e) => {
                            *error.lock().unwrap() = Some(format!("GetNextPacketSize failed: {:?}", e));
                            break;
                        }
                    }

                    if frames_available == 0 {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }

                    // Get buffer
                    let mut data_ptr: *mut u8 = ptr::null_mut();
                    let mut frames_read = 0;
                    let mut flags = 0;
                    let buffer_result = capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut frames_read,
                        &mut flags,
                        None,
                        None,
                    );
                    if buffer_result.is_err() {
                        *error.lock().unwrap() = Some(format!("GetBuffer failed: {:?}", buffer_result));
                        break;
                    }

                    if frames_read > 0 && !data_ptr.is_null() {
                        // Convert to f32 at 16kHz mono
                        let converted = convert_audio_buffer(
                            data_ptr,
                            frames_read as usize,
                            &format,
                            bytes_per_frame,
                            gain,
                        );

                        // Resample to 16kHz if needed
                        let resampled = if format.nSamplesPerSec != SAMPLE_RATE {
                            resample_linear(&converted, format.nSamplesPerSec, SAMPLE_RATE)
                        } else {
                            converted
                        };

                        let mut buf = data.lock().unwrap();
                        buf.extend_from_slice(&resampled);
                    }

                    // Release buffer
                    capture_client.ReleaseBuffer(frames_read).ok();
                }

                // Stop client
                client.Stop().ok();
            }
        }));
    }

    /// Get captured audio data
    pub fn take_data(&self) -> Vec<f32> {
        self.data.lock().unwrap().drain(..).collect()
    }

    /// Check for errors
    pub fn check_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }

    /// Stop capture
    pub fn stop(&mut self) {
        *self.running.lock().unwrap() = false;
        if let Some(handle) = self.thread_handle.take() {
            handle.join().ok();
        }
    }
}

impl Drop for WasapiLoopback {
    fn drop(&mut self) {
        self.stop();
        unsafe {
            CoUninitialize();
        }
    }
}

/// Convert audio buffer to f32 mono
fn convert_audio_buffer(
    data_ptr: *const u8,
    frames: usize,
    format: &WAVEFORMATEX,
    bytes_per_frame: usize,
    gain: f32,
) -> Vec<f32> {
    let channels = format.nChannels as usize;
    let bits = format.wBitsPerSample as usize;
    let format_tag = u32::from(format.wFormatTag);
    let mut out = Vec::with_capacity(frames);

    unsafe {
        // Use if-else instead of match to avoid pattern expression issues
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
                    let sample = i32::from_le_bytes([
                        frame[offset],
                        frame[offset + 1],
                        frame[offset + 2],
                        0,
                    ]) >> 8;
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
        } else {
            // Unsupported format, return silence
            out.resize(frames, 0.0);
        }
    }
    out
}

/// Simple linear resampling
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
            let v = input[idx] + (input[idx + 1] - input[idx]) * frac as f32;
            out.push(v);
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
}