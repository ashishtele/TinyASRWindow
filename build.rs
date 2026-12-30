use flate2::{
    read::{GzDecoder, GzEncoder},
    Compression,
};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=app-icon.rc");
    println!("cargo:rerun-if-changed=icon.ico");
    let version = [
        concat!("ASR_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
        concat!("ASR_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
        concat!("ASR_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
        concat!("ASR_VERSION=", env!("CARGO_PKG_VERSION")),
    ];
    embed_resource::compile_for_everything("app-icon.rc", version)
        .manifest_required()
        .expect("compile the TinyASR icon");
    // Independent gzip members let the app load weights concurrently without an on-disk cache.
    let path = "models/en-ru-uk.tzf.gz";
    println!("cargo:rerun-if-changed={path}");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut weights = Vec::new();
    GzDecoder::new(File::open(path)?).read_to_end(&mut weights)?;
    for (i, part) in weights.chunks(weights.len().div_ceil(4)).enumerate() {
        let mut output = File::create(out.join(format!("asr-{i}.gz")))?;
        io::copy(
            &mut GzEncoder::new(part, Compression::default()),
            &mut output,
        )?;
    }
    Ok(())
}
