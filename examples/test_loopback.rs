#[path = "../src/wasapi_loopback.rs"]
mod wasapi_loopback;

use std::{sync::Arc, time::Duration};
use wasapi_loopback::{WasapiLoopback, SAMPLE_RATE};

fn main() -> Result<(), String> {
    let mut capture = WasapiLoopback::new(Arc::default())?;
    capture.start(1.0)?;
    println!("Play audio on the default output for five seconds.");
    std::thread::sleep(Duration::from_secs(5));
    println!("Current playback level: {:.3}", capture.level());
    capture.stop();
    if let Some(error) = capture.check_error() {
        return Err(error);
    }
    let samples = capture.take_data();
    let peak = samples.iter().map(|v| v.abs()).fold(0.0, f32::max);
    println!(
        "Captured {:.2}s, peak {peak:.4}",
        samples.len() as f32 / SAMPLE_RATE as f32
    );
    if peak < 0.001 {
        return Err("No audible playback. Check the default output device.".into());
    }
    Ok(())
}
