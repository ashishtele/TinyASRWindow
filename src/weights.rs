use flate2::bufread::GzDecoder;
use std::{
    io::{self, Read},
    thread,
};

const PARTS: [&[u8]; 4] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/asr-0.gz")),
    include_bytes!(concat!(env!("OUT_DIR"), "/asr-1.gz")),
    include_bytes!(concat!(env!("OUT_DIR"), "/asr-2.gz")),
    include_bytes!(concat!(env!("OUT_DIR"), "/asr-3.gz")),
];
const VAD: &[u8] = include_bytes!("../models/silero_vad.onnx.gz");

fn size(gzip: &[u8]) -> usize {
    u32::from_le_bytes(*gzip.last_chunk().expect("embedded gzip trailer")) as usize
}

fn unpack(gzip: &[u8], dst: &mut [u8]) -> io::Result<()> {
    let mut reader = GzDecoder::new(gzip);
    reader.read_exact(dst)?;
    // Read through the CRC and reject any unexpected bytes beyond ISIZE.
    if reader.read(&mut [0])? != 0 {
        return Err(io::Error::other("Incorrect embedded model length"));
    }
    Ok(())
}

pub fn load() -> io::Result<(Vec<u8>, Vec<u8>)> {
    let total = PARTS.iter().map(|p| size(p)).sum::<usize>();
    if size(PARTS[0]) == 0 || total + size(VAD) > 128 * 1024 * 1024 {
        return Err(io::Error::other("Invalid embedded model size"));
    }
    let mut asr = vec![0; total];
    let mut vad = vec![0; size(VAD)];
    thread::scope(|scope| -> io::Result<()> {
        let mut jobs = Vec::new();
        for (part, dst) in PARTS.into_iter().zip(asr.chunks_mut(size(PARTS[0]))) {
            jobs.push(thread::Builder::new().spawn_scoped(scope, move || unpack(part, dst))?);
        }
        unpack(VAD, &mut vad)?;
        for job in jobs {
            job.join()
                .map_err(|_| io::Error::other("Model decoder stopped"))??;
        }
        Ok(())
    })?;
    Ok((asr, vad))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_load_is_byte_identical_to_the_original_model() {
        let (actual, _) = load().unwrap();
        let mut original = Vec::new();
        GzDecoder::new(&include_bytes!("../models/en-ru-uk.tzf.gz")[..])
            .read_to_end(&mut original)
            .unwrap();
        assert!(original == actual);
    }
}
