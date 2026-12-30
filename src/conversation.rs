use crate::{
    grounding::{Catalog, MAX_BYTES},
    private_audio::{self, Control, Event, Source},
    review::{Line, Review},
    wide,
};
use std::{
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Component, Path, PathBuf, Prefix},
    sync::{mpsc::Receiver, Arc},
};
use windows_sys::Win32::{
    Storage::FileSystem::GetDriveTypeW, System::SystemInformation::GetLocalTime,
};

pub enum Request {
    Directory(PathBuf),
    Capture {
        source: Source,
        lang: String,
        microphone: String,
        catalog: Option<Arc<Catalog>>,
        selected: Vec<usize>,
        control: Receiver<Control>,
    },
}

pub enum Update {
    Directory(Result<Arc<Catalog>, String>),
    Started,
    Paused(bool),
    Progress(u8),
    Line(Line),
    Finished(Result<(), String>),
}

fn fixed_drive(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = wide(&format!("{}:\\", char::from(letter)));
    const DRIVE_FIXED: u32 = 3;
    path.is_absolute() && unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
}

fn local(path: &Path) -> io::Result<PathBuf> {
    if fixed_drive(path) {
        let resolved = path.canonicalize()?;
        if fixed_drive(&resolved) {
            return Ok(resolved);
        }
    }
    Err(io::Error::other("Choose a file on a local fixed drive"))
}

fn open_snapshot(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let mut options = File::options();
    let file = options.read(true).share_mode(FILE_SHARE_READ).open(path)?;
    for suffix in ["-wal", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        if Path::new(&sidecar).try_exists()? {
            return Err(io::Error::other(
                "Use a closed, checkpointed SQLite snapshot",
            ));
        }
    }
    Ok(file)
}

pub(crate) fn load_directory(path: &Path) -> Result<Arc<Catalog>, String> {
    let ext = path.extension().unwrap_or_default();
    let db = ["db", "sqlite", "sqlite3"]
        .iter()
        .any(|e| ext.eq_ignore_ascii_case(e));
    let limit = if db { 16 * 1024 * 1024 } else { MAX_BYTES };
    let mut bytes = Vec::new();
    local(path)
        .and_then(|p| if db { open_snapshot(&p) } else { File::open(p) })
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Cannot read local directory: {e}"))?;
    if bytes.len() > limit {
        return Err(format!("Directory file exceeds {} MiB", limit >> 20));
    }
    if db {
        crate::sqlite::catalog(&mut bytes)
    } else {
        Catalog::parse(std::str::from_utf8(&bytes).map_err(|_| "CSV must be UTF-8")?)
    }
    .map(Arc::new)
}

impl Request {
    pub fn run(self, model: &tinyasr::Models, emit: impl Fn(Update) -> bool) -> Update {
        match self {
            Self::Directory(path) => Update::Directory(load_directory(&path)),
            Self::Capture {
                source,
                lang,
                microphone,
                catalog,
                selected,
                control,
            } => {
                let (source, channel) = match source {
                    Source::Wav(path) => match local(&path) {
                        Ok(p) => (Source::Wav(p), "WAV"),
                        Err(e) => return Update::Finished(Err(e.to_string())),
                    },
                    Source::Live(mode) => {
                        let label = if mode.teams() { "Teams" } else { "Playback" };
                        (Source::Live(mode), label)
                    }
                };
                let forward = |event| {
                    emit(match event {
                        Event::Started => Update::Started,
                        Event::Paused(v) => Update::Paused(v),
                        Event::Progress(p) => Update::Progress(p),
                        Event::Line { millis, mic, text } => {
                            let label = if mic { "Mic" } else { channel };
                            let line =
                                Line::new(millis, label, text, catalog.as_deref(), &selected);
                            Update::Line(line)
                        }
                    })
                };
                let result =
                    private_audio::run(model, &lang, &microphone, source, control, forward);
                Update::Finished(result)
            }
        }
    }
}

pub enum Export<'a> {
    Transcript,
    Report(&'a str),
}

pub fn save(review: &Review, catalog: Option<&Catalog>, export: Export<'_>) -> io::Result<PathBuf> {
    let root =
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("Missing LOCALAPPDATA"))?;
    save_in(Path::new(&root), review, catalog, export)
}

fn save_in(
    root: &Path,
    review: &Review,
    catalog: Option<&Catalog>,
    export: Export<'_>,
) -> io::Result<PathBuf> {
    let prefix = match export {
        Export::Transcript if review.can_save() => "Reviewed",
        Export::Transcript => return Err(io::Error::other("Review is not complete")),
        Export::Report(preview) if review.report(catalog)? == preview => "CallReport",
        Export::Report(_) => return Err(io::Error::other("Report changed. Preview it again.")),
    };
    let mut folder = local(root)?;
    for name in ["TinyASR", "Reviewed"] {
        folder.push(name);
        if !folder.try_exists()? {
            fs::create_dir(&folder)?;
        }
        folder = local(&folder)?;
    }
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    let path = folder.join(format!(
        "{prefix}-{:04}-{:02}-{:02}-{:02}{:02}{:02}-{:03}.txt",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    ));
    let mut file = BufWriter::new(File::create_new(&path)?);
    let result = match export {
        Export::Transcript => review.write(catalog, &mut file),
        Export::Report(preview) => file.write_all(preview.as_bytes()),
    };
    if let Err(e) = result
        .and_then(|_| file.flush())
        .and_then(|_| file.get_ref().sync_all())
    {
        drop(file);
        if let Err(cleanup) = fs::remove_file(&path) {
            return Err(io::Error::other(format!(
                "{e}; incomplete export could not be removed: {cleanup}"
            )));
        }
        return Err(e);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::Decision;

    #[test]
    fn reject_nonlocal_sources_before_opening_them() {
        assert!(local(Path::new(r"\\example.invalid\share\file.wav")).is_err());
        assert!(local(Path::new(r"foo.csv")).is_err());
    }

    #[test]
    fn report_only_saves_the_exact_reviewed_preview() {
        let root = std::env::temp_dir().join(format!("tinyasr-report-{}", std::process::id()));
        let mut line = Line::new(42_000, "Teams", "Please send the slides.".into(), None, &[]);
        line.marked = true;
        let mut review = Review {
            lines: vec![line],
            incomplete: true,
            ..Review::default()
        };
        let stale = review.report(None).unwrap();
        review.lines[0].edited = Some("I will send the brochure.".into());
        review.lines[0].refresh(None);
        fs::create_dir(&root).unwrap();
        assert!(save_in(&root, &review, None, Export::Report(&stale)).is_err());
        assert!(save_in(&root, &review, None, Export::Transcript).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let text = review.report(None).unwrap();
        assert!(text.contains("INCOMPLETE") && text.contains("[00:00:42] Teams"));
        assert!(!text.contains("slides"));
        let path = save_in(&root, &review, None, Export::Report(&text)).unwrap();
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("CallReport-"));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
        fs::remove_dir(root.join("TinyASR")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    #[ignore = "set TINYASR_TEST_REVIEW_WAV to synthetic English speech: The patient reported dizziness after taking twenty milligrams. I will follow up on Friday."]
    fn private_wav_safety_review_to_report() {
        let (_tx, control) = std::sync::mpsc::channel();
        let job = Request::Capture {
            source: Source::Wav(std::env::var_os("TINYASR_TEST_REVIEW_WAV").unwrap().into()),
            lang: "en".into(),
            microphone: String::new(),
            control,
            selected: vec![],
            catalog: None,
        };
        let review = std::cell::RefCell::new(Review::default());
        let result = job.run(&crate::speech::model().unwrap(), |update| {
            if let Update::Line(line) = update {
                review.borrow_mut().lines.push(line);
            }
            true
        });
        let Update::Finished(result) = result else {
            panic!("expected completion")
        };
        result.unwrap();
        let mut review = review.into_inner();
        assert!(review.report(None).is_err());
        for line in &mut review.lines {
            line.flags_reviewed = true;
        }
        let text = review.report(None).unwrap();
        for expected in [
            "WAV",
            "reaction",
            "dose",
            "follow-up",
            "dizziness",
            "Friday",
        ] {
            assert!(text.contains(expected), "missing {expected} in {text}");
        }
        assert!(text.contains("20 mg") || text.contains("20 milligrams"));
        for line in &review.lines {
            assert!(text.contains(&line.original));
        }
        assert!(!review.can_save());
    }

    #[test]
    #[ignore = "set TINYASR_TEST_HCP_WAV to synthetic English speech: Hello Doctor Mira Lendell. We discussed Velunexa at our last meeting."]
    fn private_wav_flags_unlisted_pronunciations_for_review() {
        let wav = PathBuf::from(std::env::var_os("TINYASR_TEST_HCP_WAV").unwrap());
        let catalog = Arc::new(Catalog::parse(
            "kind,name,aliases\ndrug,Velunexa,\nphysician,Dr. Mira Lendell,\nphysician,Dr. Mara Lendell,",
        ).unwrap());
        let (_tx, control) = std::sync::mpsc::channel();
        let job = Request::Capture {
            source: Source::Wav(wav),
            lang: "en".into(),
            microphone: String::new(),
            control,
            selected: vec![1, 0],
            catalog: Some(catalog.clone()),
        };
        let lines = std::cell::RefCell::new(Vec::new());
        let result = job.run(&crate::speech::model().unwrap(), |update| {
            if let Update::Line(line) = update {
                assert_eq!(line.rendered(Some(&catalog)), line.original);
                lines.borrow_mut().push(line);
            }
            true
        });
        let Update::Finished(result) = result else {
            panic!("expected completion")
        };
        result.unwrap();
        let lines = lines.into_inner();
        let checks: Vec<_> = lines.iter().flat_map(|line| &line.checks).collect();
        assert_eq!(checks.len(), 2);
        assert!(checks[0].candidates.contains(&1));
        assert_eq!(checks[1].candidates, [0]);
        assert!(checks.iter().all(|c| c.decision == Decision::Pending));
    }

    #[test]
    #[ignore = "set TINYASR_TEST_WAV to a synthetic English WAV containing 'next steps'"]
    fn private_wav_to_approved_local_export() {
        let fixture = PathBuf::from(std::env::var_os("TINYASR_TEST_WAV").unwrap());
        let folder = std::env::temp_dir().join(format!("tinyasr-private-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let wav = folder.join("long.wav");
        let (samples, rate) = crate::speech::wav(&fixture).unwrap();
        let mut audio = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..65 * rate {
            audio.write_sample(0i16).unwrap();
        }
        for sample in samples {
            audio
                .write_sample((sample * i16::MAX as f32) as i16)
                .unwrap();
        }
        audio.finalize().unwrap();
        let roster = folder.join("sample.csv");
        fs::write(&roster, "kind,name,aliases\ndrug,Nextepsa,next steps\n").unwrap();
        let catalog = load_directory(&roster).unwrap();
        let (_tx, control) = std::sync::mpsc::channel();
        let job = Request::Capture {
            source: Source::Wav(wav.clone()),
            lang: "en".into(),
            microphone: "not a microphone".into(),
            control,
            selected: vec![0],
            catalog: Some(catalog.clone()),
        };
        let review = std::cell::RefCell::new(Review::default());
        let result = job.run(&crate::speech::model().unwrap(), |update| {
            if let Update::Line(line) = update {
                assert_eq!(line.source, "WAV");
                review.borrow_mut().lines.push(line);
            }
            true
        });
        let Update::Finished(result) = result else {
            panic!("expected completion")
        };
        result.unwrap();
        let mut review = review.into_inner();
        assert!(review.pending() > 0);
        assert!(review
            .lines
            .iter()
            .any(|line| line.millis >= 60_000 && line.pending() > 0));
        assert!(save_in(&folder, &review, Some(&catalog), Export::Transcript).is_err());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        for line in &mut review.lines {
            for c in &mut line.checks {
                c.decision = Decision::Use(c.candidates[0]);
            }
        }
        review.confirmed = true;
        let output = save_in(&folder, &review, Some(&catalog), Export::Transcript).unwrap();
        let text = fs::read_to_string(&output).unwrap();
        assert!(text.contains("Nextepsa") && !text.contains("next steps"));
        fs::remove_file(&output).unwrap();
        fs::remove_dir(output.parent().unwrap()).unwrap();
        fs::remove_dir(folder.join("TinyASR")).unwrap();
        fs::remove_file(roster).unwrap();
        fs::remove_file(wav).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
