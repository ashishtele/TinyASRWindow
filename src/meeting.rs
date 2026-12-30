use crate::{speech, UiLanguage};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use tinyasr::{Event, Models, Options, Session};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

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

struct Track<'a> {
    session: Session<'a>,
    label: &'static str,
    samples: usize,
}

impl<'a> Track<'a> {
    fn new(model: &'a Models, langs: &[&str], label: &'static str) -> Self {
        let options = Options {
            low_cpu: true,
            ..Options::default()
        };
        Self {
            session: Session::new(model, langs, options),
            label,
            samples: 0,
        }
    }

    fn feed(
        &mut self,
        mut pcm: Vec<f32>,
        elapsed: Duration,
        stopping: bool,
        out: &mut impl Write,
    ) -> io::Result<()> {
        // WASAPI sends no packets while the output device is idle. Advance the
        // speech clock through these pauses without buffering a whole meeting.
        let expected = (elapsed.as_secs_f64() * speech::RATE as f64) as usize;
        let missing = expected.saturating_sub(self.samples + pcm.len());
        pcm.resize(pcm.len() + missing.min(speech::RATE as usize * 60), 0.0);
        self.samples += pcm.len();
        let mut events = self.session.push(&pcm);
        if stopping {
            events.extend(self.session.finish());
        }
        write_commits(out, self.label, events)
    }
}

fn write_commits(out: &mut impl Write, label: &str, events: Vec<Event>) -> io::Result<()> {
    for event in events {
        if let Event::Commit(words) = event {
            let Some(first) = words.first() else { continue };
            let s = first.start as u64;
            let text = speech::words_text(words);
            if !text.is_empty() {
                writeln!(
                    out,
                    "[{:02}:{:02}:{:02}] {label}: {text}",
                    s / 3600,
                    s / 60 % 60,
                    s % 60
                )?;
            }
        }
    }
    Ok(())
}

pub fn run(
    model: &Models,
    lang: &str,
    with_mic: bool,
    ui: UiLanguage,
    stop: Receiver<()>,
    started: impl FnOnce(),
) -> Result<Option<PathBuf>, String> {
    let langs = speech::languages(lang);
    let mut playback = Track::new(model, &langs, ui.choose("Система", "Playback"));
    let mut mic = with_mic.then(|| Track::new(model, &langs, ui.choose("Микрофон", "Mic")));
    let mode = if with_mic {
        speech::Mode::Mixed
    } else {
        speech::Mode::LoopbackOnly
    };
    let mut audio = speech::Recording::new(mode, 1.0, 1.0)?;
    let start = Instant::now();
    let (path, mut file) = new_file().map_err(|e| e.to_string())?;
    started();
    loop {
        let stopping = !matches!(
            stop.recv_timeout(Duration::from_millis(400)),
            Err(RecvTimeoutError::Timeout)
        ) || audio.failed();
        if stopping {
            audio.stop();
        }
        let elapsed = start.elapsed();
        let (input, output) = audio.drain_tracks();
        playback
            .feed(output, elapsed, stopping, &mut file)
            .map_err(|e| e.to_string())?;
        if let Some(mic) = &mut mic {
            mic.feed(
                speech::resample(&input, audio.mic_rate()),
                elapsed,
                stopping,
                &mut file,
            )
            .map_err(|e| e.to_string())?;
        }
        if stopping {
            if audio.failed() {
                return Err(audio
                    .loopback_error()
                    .unwrap_or_else(|| ui.text().recording_error.into()));
            }
            file.sync_all().map_err(|e| e.to_string())?;
            let empty = file.metadata().map_err(|e| e.to_string())?.len() == 0;
            if empty {
                drop(file);
                fs::remove_file(path).map_err(|e| e.to_string())?;
                return Ok(None);
            }
            return Ok(Some(path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tinyasr::Word;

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
    #[ignore = "set TINYASR_TEST_WAV to an English speech WAV containing the word meeting"]
    fn streams_past_one_minute_and_flushes_speech_on_stop() {
        let path = PathBuf::from(std::env::var_os("TINYASR_TEST_WAV").unwrap());
        let (samples, rate) = speech::wav(&path).unwrap();
        let pcm = speech::resample(&samples, rate);
        let model = speech::model().unwrap();
        let mut track = Track::new(&model, &["en"], "Playback");
        let mut out = Vec::new();
        for second in 1..=65 {
            track
                .feed(vec![], Duration::from_secs(second), false, &mut out)
                .unwrap();
        }
        assert!(out.is_empty());
        let mut elapsed = Duration::from_secs(65);
        for frame in pcm.chunks(speech::RATE as usize / 2) {
            elapsed += Duration::from_secs_f64(frame.len() as f64 / speech::RATE as f64);
            track
                .feed(frame.to_vec(), elapsed, false, &mut out)
                .unwrap();
        }
        track.feed(vec![], elapsed, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with("[00:01:") && text.contains("Playback: "),
            "{text}"
        );
        assert!(text.to_lowercase().contains("meeting"), "{text}");
    }
}
