use crate::{private_audio, speech, UiLanguage};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
    sync::mpsc::Receiver,
    time::Duration,
};
use tinyasr::{Event, Models, Options, Session};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

const R: usize = speech::RATE as usize;

pub fn folder() -> io::Result<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA"))?;
    let path = PathBuf::from(root).join("TinyASR").join("Transcripts");
    fs::create_dir_all(&path)?;
    Ok(path)
}

fn new_file() -> io::Result<(PathBuf, File)> {
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    let path = folder()?.join(format!(
        "Meeting-{:04}-{:02}-{:02}-{:02}{:02}{:02}-{:03}.txt",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    ));
    let file = File::create_new(&path)?;
    Ok((path, file))
}

fn new_session<'a>(m: &'a Models, langs: &[&str]) -> Session<'a> {
    let opt = Options {
        low_cpu: true,
        ..Options::default()
    };
    Session::new(m, langs, opt)
}

pub(crate) struct Track<'a> {
    model: &'a Models,
    langs: &'a [&'a str],
    session: Session<'a>,
    samples: usize,
    start_samples: usize,
    untrimmed: usize,
    open_words: bool,
}

impl<'a> Track<'a> {
    pub(crate) fn new(model: &'a Models, langs: &'a [&'a str]) -> Self {
        Self {
            model,
            langs,
            session: new_session(model, langs),
            samples: 0,
            start_samples: 0,
            untrimmed: 0,
            open_words: false,
        }
    }

    pub(crate) fn step(
        &mut self,
        mut pcm: Vec<f32>,
        elapsed: Duration,
        stopping: bool,
    ) -> Vec<(f64, String)> {
        // WASAPI sends no packets while the output device is idle; advance the speech clock.
        let expected = (elapsed.as_secs_f64() * R as f64) as usize;
        let pad = expected
            .saturating_sub(self.samples + pcm.len())
            .min(R * 60);
        pcm.resize(pcm.len() + pad, 0.0);

        let mut out = Vec::new();
        for chunk in pcm.chunks(R * 5) {
            self.samples += chunk.len();
            self.untrimmed += chunk.len();
            let events = self.session.push(chunk);
            for ev in &events {
                match ev {
                    Event::Commit(_) => (self.untrimmed, self.open_words) = (0, false),
                    Event::Partial { open, tail } => {
                        self.open_words = !open.is_empty() || !tail.is_empty();
                    }
                    _ => {}
                }
            }
            let base = self.start_samples as f64 / R as f64;
            out.extend(commits(base, events));
            let quiet = !self.open_words
                && self.untrimmed >= R * 30
                && chunk.iter().rev().take(R / 10).all(|s| s.abs() < 1e-3);
            if !stopping && (self.untrimmed >= R * 90 || quiet) {
                out.extend(commits(base, self.session.finish()));
                self.session = new_session(self.model, self.langs);
                (self.start_samples, self.untrimmed, self.open_words) = (self.samples, 0, false);
            }
        }
        if stopping {
            out.extend(commits(
                self.start_samples as f64 / R as f64,
                self.session.finish(),
            ));
        }
        out
    }
}

fn commits(offset_secs: f64, events: Vec<Event>) -> Vec<(f64, String)> {
    events
        .into_iter()
        .filter_map(|ev| match ev {
            Event::Commit(words) => {
                let start = offset_secs + f64::from(words.first()?.start).max(0.0);
                let text = speech::words_text(words);
                (!text.is_empty()).then_some((start, text))
            }
            _ => None,
        })
        .collect()
}

fn write_line(out: &mut impl Write, label: &str, secs: u64, text: &str) -> io::Result<()> {
    writeln!(
        out,
        "[{:02}:{:02}:{:02}] {label}: {text}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

pub fn run(
    model: &Models,
    lang: &str,
    with_mic: bool,
    microphone: &str,
    ui: UiLanguage,
    stop: Receiver<()>,
    started: impl FnOnce(),
) -> Result<Option<PathBuf>, String> {
    let langs = speech::languages(lang);
    let mode = if with_mic {
        speech::Mode::Mixed
    } else {
        speech::Mode::LoopbackOnly
    };
    let audio = speech::Recording::new(mode, 1.0, 1.0, microphone)?;
    let (path, mut file) = new_file().map_err(|e| e.to_string())?;
    started();
    let labels = [
        ui.choose("Система", "Playback"),
        ui.choose("Микрофон", "Mic"),
    ];
    let (mut wrote, mut io_err) = (false, Ok(()));
    let res = private_audio::run_meeting(
        audio,
        model,
        &langs,
        ui.text().recording_error,
        stop,
        |ms, mic, t| {
            io_err = write_line(&mut file, labels[usize::from(mic)], ms / 1000, &t);
            wrote |= io_err.is_ok();
            io_err.is_ok()
        },
    );
    let res = io_err.map_err(|e| e.to_string()).and(res);
    if wrote && res.is_ok() {
        return file
            .sync_all()
            .map(|()| Some(path))
            .map_err(|e| e.to_string());
    }
    drop(file);
    if !wrote {
        let rm = fs::remove_file(&path).map_err(|e| e.to_string());
        return res.and(rm).map(|()| None);
    }
    res.map(|()| None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tinyasr::Word;

    impl Track<'_> {
        fn feed(
            &mut self,
            label: &str,
            pcm: Vec<f32>,
            elapsed: Duration,
            stopping: bool,
            out: &mut impl Write,
        ) -> io::Result<()> {
            for (start, text) in self.step(pcm, elapsed, stopping) {
                write_line(out, label, start as u64, &text)?;
            }
            Ok(())
        }
    }

    fn write_commits(out: &mut impl Write, label: &str, events: Vec<Event>) -> io::Result<()> {
        for (start, text) in commits(0.0, events) {
            write_line(out, label, start as u64, &text)?;
        }
        Ok(())
    }

    #[test]
    fn only_final_words_are_written_with_source_and_elapsed_time() {
        let word = Word {
            start: 3672.25,
            end: 3672.8,
            text: "Hello".into(),
            join: false,
        };
        let mut out = Vec::new();
        write_commits(
            &mut out,
            "Playback",
            vec![
                Event::Partial {
                    open: vec![word.clone()],
                    tail: vec![],
                },
                Event::Commit(vec![word.clone()]),
            ],
        )
        .unwrap();
        write_commits(&mut out, "Mic", vec![Event::Commit(vec![word])]).unwrap();
        assert_eq!(out, b"[01:01:12] Playback: Hello\n[01:01:12] Mic: Hello\n");
    }

    #[test]
    fn commits_apply_offset_and_ignore_empty_segments() {
        let word = |text: &str, start: f32, join: bool| Word {
            start,
            end: start + 0.2,
            text: text.into(),
            join,
        };
        let got = commits(
            60.0,
            vec![
                Event::Commit(vec![]),
                Event::Commit(vec![word("   ", 1.0, false)]),
                Event::Partial {
                    open: vec![word("Draft", 2.0, false)],
                    tail: vec![],
                },
                Event::Commit(vec![word("Final", 5.25, false), word(".", 5.45, true)]),
            ],
        );
        assert_eq!(got.len(), 1);
        assert!((got[0].0 - 65.25).abs() < 1e-5);
        assert_eq!(got[0].1, "Final.");
    }

    #[test]
    #[ignore = "set TINYASR_TEST_WAV to an English speech WAV containing the word meeting"]
    fn streams_past_one_minute_and_flushes_speech_on_stop() {
        let path = PathBuf::from(std::env::var_os("TINYASR_TEST_WAV").unwrap());
        let (samples, rate) = speech::wav(&path).unwrap();
        let pcm = speech::resample(&samples, rate);
        let model = speech::model().unwrap();
        let mut track = Track::new(&model, &["en"]);
        let mut out = Vec::new();
        for second in 1..=65 {
            track
                .feed(
                    "Playback",
                    vec![],
                    Duration::from_secs(second),
                    false,
                    &mut out,
                )
                .unwrap();
        }
        assert!(out.is_empty());
        let mut elapsed = Duration::from_secs(65);
        for frame in pcm.chunks(speech::RATE as usize / 2) {
            elapsed += Duration::from_secs_f64(frame.len() as f64 / speech::RATE as f64);
            track
                .feed("Playback", frame.to_vec(), elapsed, false, &mut out)
                .unwrap();
        }
        track
            .feed("Playback", vec![], elapsed, true, &mut out)
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with("[00:01:") && text.contains("Playback: "),
            "{text}"
        );
        assert!(text.to_lowercase().contains("meeting"), "{text}");
    }
}
