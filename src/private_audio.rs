use crate::{
    meeting::Track,
    speech::{self, Mode, Resampler},
};
use std::{
    io::Read,
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

const LIVE_POLL: Duration = Duration::from_millis(200);
const MAX_BLOCK_SAMPLES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Live(Mode),
    Wav(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Pause,
    Resume,
    Stop,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Started,
    Paused(bool),
    Line {
        millis: u64,
        mic: bool,
        text: String,
    },
    Progress(u8),
}

pub fn run(
    model: &tinyasr::Models,
    lang: &str,
    microphone: &str,
    source: Source,
    control: Receiver<Control>,
    emit: impl FnMut(Event) -> bool,
) -> Result<(), String> {
    let langs = speech::languages(lang);
    let mode = match source {
        Source::Live(mode) => mode,
        Source::Wav(path) => {
            let reader = hound::WavReader::open(&path).map_err(|e| e.to_string())?;
            return run_wav_reader(reader, Track::new(model, &langs), control, emit);
        }
    };
    let open = |m| speech::Recording::new(m, 1.0, 1.0, microphone);
    run_live_with(
        mode,
        control,
        LIVE_POLL,
        open,
        |_| Track::new(model, &langs),
        emit,
    )
}

pub(crate) fn run_meeting(
    audio: speech::Recording,
    model: &tinyasr::Models,
    langs: &[&str],
    err: &str,
    stop: Receiver<()>,
    mut on_line: impl FnMut(u64, bool, String) -> bool,
) -> Result<(), String> {
    let (mode, mut audio) = (audio.mode, Some(audio));
    let open = |_| audio.take().ok_or_else(|| err.to_owned());
    let recv = |w| poll_rx(&stop, w, |_| Control::Stop);
    run_live_core(
        mode,
        LIVE_POLL,
        err,
        recv,
        open,
        |_| Track::new(model, langs),
        |ev| match ev {
            Event::Line { millis, mic, text } => on_line(millis, mic, text),
            _ => true,
        },
    )
}

trait Recognizer {
    fn step(&mut self, pcm: Vec<f32>, elapsed: Duration, stopping: bool) -> Vec<(f64, String)>;
}

impl Recognizer for Track<'_> {
    fn step(&mut self, pcm: Vec<f32>, elapsed: Duration, stopping: bool) -> Vec<(f64, String)> {
        Track::step(self, pcm, elapsed, stopping)
    }
}

trait Capture {
    fn drain_tracks(&mut self) -> (Vec<f32>, Vec<f32>);
    fn mic_rate(&self) -> u32;
    fn failed(&self) -> bool;
    fn error_message(&mut self) -> Option<String>;
    fn stop(&mut self);
}

impl Capture for speech::Recording {
    fn drain_tracks(&mut self) -> (Vec<f32>, Vec<f32>) {
        Self::drain_tracks(self)
    }
    fn mic_rate(&self) -> u32 {
        self.rate
    }
    fn failed(&self) -> bool {
        Self::failed(self)
    }
    fn error_message(&mut self) -> Option<String> {
        self.loopback.as_ref().and_then(|l| l.check_error())
    }
    fn stop(&mut self) {
        Self::stop(self);
    }
}

struct Guard<C: Capture>(C);
impl<C: Capture> Drop for Guard<C> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn poll_rx<T>(
    rx: &Receiver<T>,
    wait: Option<Duration>,
    f: fn(Option<T>) -> Control,
) -> Option<Control> {
    match wait {
        None => Some(f(rx.recv().ok())),
        Some(d) => match rx.recv_timeout(d) {
            Ok(v) => Some(f(Some(v))),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(f(None)),
        },
    }
}

fn elapsed_millis(offset: Duration, start_secs: f64) -> u64 {
    let seg = if start_secs.is_finite() && start_secs > 0.0 {
        (start_secs * 1000.0).round() as u64
    } else {
        0
    };
    (offset.as_millis().min(u128::from(u64::MAX)) as u64).saturating_add(seg)
}

fn run_live_with<C: Capture, R: Recognizer>(
    mode: Mode,
    control: Receiver<Control>,
    poll: Duration,
    open_capture: impl FnMut(Mode) -> Result<C, String>,
    make_rec: impl FnMut(bool) -> R,
    emit: impl FnMut(Event) -> bool,
) -> Result<(), String> {
    let err = if mode.has_mic() {
        "Microphone capture failed"
    } else {
        "Playback capture failed"
    };
    let recv = |w| match poll_rx(&control, w, |c| c.unwrap_or(Control::Cancel)) {
        Some(Control::Stop) if control.try_iter().any(|c| c == Control::Cancel) => {
            Some(Control::Cancel)
        }
        cmd => cmd,
    };
    run_live_core(mode, poll, err, recv, open_capture, make_rec, emit)
}

fn run_live_core<C: Capture, R: Recognizer>(
    mode: Mode,
    poll: Duration,
    default_err: &str,
    mut recv_ctrl: impl FnMut(Option<Duration>) -> Option<Control>,
    mut open_capture: impl FnMut(Mode) -> Result<C, String>,
    mut make_rec: impl FnMut(bool) -> R,
    mut emit: impl FnMut(Event) -> bool,
) -> Result<(), String> {
    let mut pending = recv_ctrl(Some(Duration::ZERO));
    if pending == Some(Control::Cancel) {
        return Ok(());
    }
    let (mut offset, mut open_ev) = (Duration::ZERO, Event::Started);
    loop {
        let mut cap = Guard(open_capture(mode)?);
        let rate = if mode.has_mic() { cap.0.mic_rate() } else { 0 };
        let mut resampler = Resampler::new(rate);
        let mut tracks = [
            (mode != Mode::MicOnly).then(|| (make_rec(false), 0usize)),
            mode.has_mic().then(|| (make_rec(true), 0usize)),
        ];
        let t0 = Instant::now();
        if !emit(open_ev) {
            return Ok(());
        }
        loop {
            let cmd = pending
                .take()
                .or_else(|| (!cap.0.failed()).then(|| recv_ctrl(Some(poll))).flatten());
            if cmd == Some(Control::Cancel) {
                return Ok(());
            }
            if cmd == Some(Control::Resume) && !cap.0.failed() {
                continue;
            }
            let stopping = cmd.is_some() || cap.0.failed();
            let err = stopping
                .then(|| {
                    cap.0.stop();
                    cap.0
                        .failed()
                        .then(|| cap.0.error_message().unwrap_or_else(|| default_err.into()))
                })
                .flatten();
            let elapsed = t0.elapsed();
            let (input, output) = cap.0.drain_tracks();
            let expected = (elapsed.as_secs_f64() * f64::from(speech::RATE)) as usize;
            let mut batch = Vec::new();
            for ((slot, pcm), mic) in tracks
                .iter_mut()
                .zip([output, resampler.push(&input, stopping)])
                .zip([false, true])
            {
                if let Some((rec, count)) = slot {
                    let end = *count + pcm.len();
                    *count = end.max(expected.min(end + speech::RATE as usize * 60));
                    for (s, text) in rec.step(pcm, elapsed, stopping) {
                        if !text.is_empty() {
                            batch.push((elapsed_millis(offset, s), mic, text));
                        }
                    }
                }
            }
            batch.sort_by_key(|(ms, _, _)| *ms);
            if !batch
                .into_iter()
                .all(|(millis, mic, text)| emit(Event::Line { millis, mic, text }))
            {
                return Ok(());
            }
            if !stopping {
                continue;
            }
            drop(cap);
            if let Some(e) = err {
                return Err(e);
            }
            if cmd != Some(Control::Pause) || !emit(Event::Paused(true)) {
                return Ok(());
            }
            let max_n = tracks.iter().flatten().map(|(_, n)| *n).max().unwrap_or(0);
            let seg = Duration::from_secs_f64(max_n as f64 / f64::from(speech::RATE));
            offset = offset.saturating_add(elapsed.max(seg));
            break;
        }
        loop {
            match recv_ctrl(None) {
                Some(Control::Pause) => continue,
                Some(Control::Resume) => break,
                _ => return Ok(()),
            }
        }
        open_ev = Event::Paused(false);
    }
}

fn poll_wav(control: &Receiver<Control>, stopped: &mut bool) -> bool {
    if *stopped {
        return true;
    }
    loop {
        match control.try_recv() {
            Ok(Control::Cancel) => return false,
            Ok(Control::Stop) => *stopped = true,
            Ok(Control::Pause | Control::Resume) => {}
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return *stopped,
        }
    }
}

fn run_wav_reader<R: Read, Rec: Recognizer>(
    mut reader: hound::WavReader<R>,
    mut track: Rec,
    control: Receiver<Control>,
    mut emit: impl FnMut(Event) -> bool,
) -> Result<(), String> {
    let spec = reader.spec();
    speech::validate_wav(spec)?;
    let mut stopped = false;
    if !poll_wav(&control, &mut stopped) || !emit(Event::Started) {
        return Ok(());
    }
    let (total, mut frames, mut last_pct) = (u64::from(reader.duration()), 0u64, None);
    let mut resampler = Resampler::new(spec.sample_rate);
    let block = ((MAX_BLOCK_SAMPLES as u64 * u64::from(spec.sample_rate)) / u64::from(speech::RATE))
        .clamp(1, MAX_BLOCK_SAMPLES as u64) as usize;
    let mut mono = Vec::with_capacity(block);

    loop {
        if !poll_wav(&control, &mut stopped) {
            return Ok(());
        }
        if !stopped && total > 0 {
            let pct = (frames.saturating_mul(100) / total).min(99) as u8;
            if last_pct != Some(pct) {
                last_pct = Some(pct);
                if !emit(Event::Progress(pct)) {
                    return Ok(());
                }
            }
        }
        let n = if stopped {
            0
        } else {
            speech::read_wav_mono(&mut reader, &mut mono, block)?
        };
        frames += n as u64;
        let eof = stopped || n == 0;
        let pcm = resampler.push(if eof { &[] } else { &mono }, eof);
        if (!pcm.is_empty() || eof)
            && !track
                .step(pcm, Duration::ZERO, eof)
                .into_iter()
                .all(|(s, text)| {
                    text.is_empty()
                        || emit(Event::Line {
                            millis: elapsed_millis(Duration::ZERO, s),
                            mic: false,
                            text,
                        })
                })
        {
            return Ok(());
        }
        if eof {
            if !stopped {
                emit(Event::Progress(100));
            }
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::VecDeque,
        io::Cursor,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc, Arc, Mutex,
        },
    };

    struct PulseRecognizer {
        session_id: usize,
        label: &'static str,
        samples: usize,
        open_start: Option<usize>,
        quiet: usize,
        seq: usize,
        max_chunk: Arc<AtomicUsize>,
    }

    impl PulseRecognizer {
        fn new(session_id: usize, label: &'static str, max_chunk: Arc<AtomicUsize>) -> Self {
            Self {
                session_id,
                label,
                samples: 0,
                open_start: None,
                quiet: 0,
                seq: 0,
                max_chunk,
            }
        }
    }

    impl Recognizer for PulseRecognizer {
        fn step(
            &mut self,
            mut pcm: Vec<f32>,
            elapsed: Duration,
            stopping: bool,
        ) -> Vec<(f64, String)> {
            let expected = (elapsed.as_secs_f64() * f64::from(speech::RATE)) as usize;
            let missing = expected.saturating_sub(self.samples + pcm.len());
            pcm.resize(pcm.len() + missing.min(speech::RATE as usize * 60), 0.0);
            self.max_chunk.fetch_max(pcm.len(), Ordering::Relaxed);

            let mut commits = Vec::new();
            for &s in &pcm {
                if s.abs() >= 0.2 {
                    if self.open_start.is_none() {
                        self.open_start = Some(self.samples);
                    }
                    self.quiet = 0;
                } else if let Some(start) = self.open_start {
                    self.quiet += 1;
                    if self.quiet >= 640 {
                        self.seq += 1;
                        commits.push((
                            start as f64 / f64::from(speech::RATE),
                            format!("{}-{}-{}", self.label, self.session_id, self.seq),
                        ));
                        self.open_start = None;
                        self.quiet = 0;
                    }
                }
                self.samples += 1;
            }
            if stopping {
                if let Some(start) = self.open_start.take() {
                    self.seq += 1;
                    commits.push((
                        start as f64 / f64::from(speech::RATE),
                        format!("{}-{}-{}", self.label, self.session_id, self.seq),
                    ));
                }
            }
            commits
        }
    }

    struct FakeCaptureState {
        stopped: AtomicBool,
        dropped: AtomicBool,
    }

    struct FakeCapture {
        mic_rate: u32,
        chunks: VecDeque<(Vec<f32>, Vec<f32>)>,
        fail_after_drains: Option<usize>,
        drains: usize,
        error_text: Option<String>,
        state: Arc<FakeCaptureState>,
    }

    impl FakeCapture {
        fn new(
            mic_rate: u32,
            chunks: Vec<(Vec<f32>, Vec<f32>)>,
            state: Arc<FakeCaptureState>,
        ) -> Self {
            Self {
                mic_rate,
                chunks: chunks.into(),
                fail_after_drains: None,
                drains: 0,
                error_text: None,
                state,
            }
        }
    }

    impl Capture for FakeCapture {
        fn drain_tracks(&mut self) -> (Vec<f32>, Vec<f32>) {
            self.drains += 1;
            self.chunks.pop_front().unwrap_or_default()
        }

        fn mic_rate(&self) -> u32 {
            self.mic_rate
        }

        fn failed(&self) -> bool {
            self.fail_after_drains
                .is_some_and(|limit| self.drains >= limit)
        }

        fn error_message(&mut self) -> Option<String> {
            self.error_text.take()
        }

        fn stop(&mut self) {
            self.state.stopped.store(true, Ordering::SeqCst);
        }
    }

    impl Drop for FakeCapture {
        fn drop(&mut self) {
            self.state.dropped.store(true, Ordering::SeqCst);
        }
    }

    fn pulse_buffer(rate: u32, total_ms: u64, pulses: &[(u64, u64, f32)]) -> Vec<f32> {
        let total = ((total_ms * u64::from(rate)) / 1000) as usize;
        let mut out = vec![0.0f32; total];
        for &(start_ms, len_ms, amp) in pulses {
            let a = ((start_ms * u64::from(rate)) / 1000) as usize;
            let b = (((start_ms + len_ms) * u64::from(rate)) / 1000) as usize;
            for sample in &mut out[a.min(total)..b.min(total)] {
                *sample = amp;
            }
        }
        out
    }

    fn synth_stereo_wav_i16(
        rate: u32,
        total_secs: u32,
        pulses_ms: &[(u64, u64, i16, i16)],
    ) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let total_frames = rate as usize * total_secs as usize;
        let mut cursor = Cursor::new(Vec::with_capacity(total_frames * 4 + 64));
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
            let mut frames = vec![(0i16, 0i16); total_frames];
            for &(start_ms, len_ms, left, right) in pulses_ms {
                let a = ((start_ms * u64::from(rate)) / 1000) as usize;
                let b = (((start_ms + len_ms) * u64::from(rate)) / 1000) as usize;
                for slot in &mut frames[a.min(total_frames)..b.min(total_frames)] {
                    *slot = (left, right);
                }
            }
            for (l, r) in frames {
                writer.write_sample(l).unwrap();
                writer.write_sample(r).unwrap();
            }
            writer.finalize().unwrap();
        }
        cursor.into_inner()
    }

    fn synth_stereo_wav_f32(
        rate: u32,
        total_ms: u64,
        pulses_ms: &[(u64, u64, f32, f32)],
    ) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let total_frames = ((total_ms * u64::from(rate)) / 1000) as usize;
        let mut cursor = Cursor::new(Vec::with_capacity(total_frames * 8 + 64));
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
            let mut frames = vec![(0.0f32, 0.0f32); total_frames];
            for &(start_ms, len_ms, left, right) in pulses_ms {
                let a = ((start_ms * u64::from(rate)) / 1000) as usize;
                let b = (((start_ms + len_ms) * u64::from(rate)) / 1000) as usize;
                for slot in &mut frames[a.min(total_frames)..b.min(total_frames)] {
                    *slot = (left, right);
                }
            }
            for (l, r) in frames {
                writer.write_sample(l).unwrap();
                writer.write_sample(r).unwrap();
            }
            writer.finalize().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn invalid_samples_are_not_transcribed_as_silence() {
        let bytes = synth_stereo_wav_f32(16_000, 100, &[(10, 10, f32::NAN, 0.0)]);
        let reader = hound::WavReader::new(Cursor::new(bytes)).unwrap();
        let rec = PulseRecognizer::new(1, "wav", Arc::new(AtomicUsize::new(0)));
        let (_tx, rx) = mpsc::channel();
        let error = run_wav_reader(reader, rec, rx, |_| true).unwrap_err();
        assert!(error.contains("sample"));
    }

    #[test]
    fn discard_queued_after_stop_prevents_final_live_flush() {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        run_live_with(
            Mode::MicOnly,
            rx,
            Duration::ZERO,
            |_| {
                Ok(FakeCapture::new(
                    16_000,
                    vec![(vec![0.5; 1600], vec![])],
                    state.clone(),
                ))
            },
            |_| PulseRecognizer::new(1, "mic", Arc::default()),
            |event| {
                assert_eq!(event, Event::Started);
                tx.send(Control::Stop).unwrap();
                tx.send(Control::Cancel).unwrap();
                true
            },
        )
        .unwrap();
        assert!(state.stopped.load(Ordering::SeqCst));
        assert!(state.dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn teams_scope_is_preserved_across_pause_and_excludes_unselected_mic() {
        for mode in [Mode::TeamsOnly, Mode::TeamsWithMic] {
            let (tx, rx) = mpsc::channel();
            let mut opened = Vec::new();
            let mut sources = Vec::new();
            run_live_with(
                mode,
                rx,
                Duration::ZERO,
                |route| {
                    opened.push(route);
                    let state = Arc::new(FakeCaptureState {
                        stopped: AtomicBool::new(false),
                        dropped: AtomicBool::new(false),
                    });
                    Ok(FakeCapture::new(
                        16_000,
                        vec![(vec![0.5; 1600], vec![0.4; 1600])],
                        state,
                    ))
                },
                |_| PulseRecognizer::new(1, "test", Arc::default()),
                |event| {
                    match event {
                        Event::Started => tx.send(Control::Pause).unwrap(),
                        Event::Paused(true) => tx.send(Control::Resume).unwrap(),
                        Event::Paused(false) => tx.send(Control::Stop).unwrap(),
                        Event::Line { mic, .. } => sources.push(mic),
                        Event::Progress(_) => unreachable!(),
                    }
                    true
                },
            )
            .unwrap();
            assert_eq!(opened, [mode, mode]);
            let expected = if mode == Mode::TeamsOnly {
                vec![false]
            } else {
                vec![false, true]
            };
            assert_eq!(sources, expected.repeat(2));
        }
    }

    #[test]
    fn live_both_separates_streams_resamples_mic_and_flushes_on_stop() {
        let mic_pcm = pulse_buffer(48_000, 500, &[(350, 150, 0.6)]);
        let play_pcm = pulse_buffer(16_000, 500, &[(100, 100, 0.6)]);
        let cap_state = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let max_chunk = Arc::new(AtomicUsize::new(0));

        let (tx, rx) = mpsc::channel();
        let tx_step = tx.clone();
        let mut events = Vec::new();
        let state_clone = Arc::clone(&cap_state);
        let max_clone = Arc::clone(&max_chunk);
        let mut rec_seq = 0usize;

        run_live_with(
            Mode::Mixed,
            rx,
            Duration::from_millis(5),
            move |mode| {
                assert_eq!(mode, speech::Mode::Mixed);
                Ok(FakeCapture::new(
                    48_000,
                    vec![(mic_pcm.clone(), play_pcm.clone())],
                    Arc::clone(&state_clone),
                ))
            },
            move |is_mic| {
                rec_seq += 1;
                PulseRecognizer::new(
                    rec_seq,
                    if is_mic { "mic" } else { "play" },
                    Arc::clone(&max_clone),
                )
            },
            |event| {
                if matches!(event, Event::Line { mic: false, .. }) {
                    let _ = tx_step.send(Control::Stop);
                }
                events.push(event);
                true
            },
        )
        .unwrap();
        drop(tx);

        assert!(cap_state.stopped.load(Ordering::SeqCst));
        assert!(cap_state.dropped.load(Ordering::SeqCst));
        assert_eq!(events.first(), Some(&Event::Started));

        let lines: Vec<(u64, bool, &str)> = events
            .iter()
            .filter_map(|e| match e {
                Event::Line { millis, mic, text } => Some((*millis, *mic, text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(!lines[0].1);
        assert!((95..=105).contains(&lines[0].0), "{}", lines[0].0);
        assert!(lines[0].2.starts_with("play-"));
        assert!(lines[1].1);
        assert!((340..=360).contains(&lines[1].0), "{}", lines[1].0);
        assert!(lines[1].2.starts_with("mic-"));
    }

    #[test]
    fn pause_drops_capture_flushes_and_resume_creates_fresh_session_preserving_active_ms() {
        let seg1_mic = pulse_buffer(16_000, 1000, &[(500, 500, 0.5)]);
        let seg2_mic = pulse_buffer(16_000, 1000, &[(250, 750, 0.5)]);

        let cap1 = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let cap2 = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let states = [Arc::clone(&cap1), Arc::clone(&cap2)];
        let chunks = [vec![(seg1_mic, Vec::new())], vec![(seg2_mic, Vec::new())]];
        let open_idx = Arc::new(AtomicUsize::new(0));
        let rec_ids = Arc::new(Mutex::new(Vec::new()));
        let max_chunk = Arc::new(AtomicUsize::new(0));

        let (tx, rx) = mpsc::channel();
        tx.send(Control::Pause).unwrap();

        let tx_cb = tx.clone();
        let cap1_check = Arc::clone(&cap1);
        let mut events = Vec::new();
        let open_idx_cb = Arc::clone(&open_idx);
        let rec_ids_make = Arc::clone(&rec_ids);

        run_live_with(
            Mode::MicOnly,
            rx,
            Duration::from_millis(5),
            move |mode| {
                assert_eq!(mode, speech::Mode::MicOnly);
                let i = open_idx_cb.fetch_add(1, Ordering::SeqCst);
                Ok(FakeCapture::new(
                    16_000,
                    chunks[i].clone(),
                    Arc::clone(&states[i]),
                ))
            },
            move |is_mic| {
                assert!(is_mic);
                let mut guard = rec_ids_make.lock().unwrap();
                let id = guard.len() + 1;
                guard.push(id);
                PulseRecognizer::new(id, "mic", Arc::clone(&max_chunk))
            },
            |event| {
                if event == Event::Paused(true) {
                    assert!(cap1_check.stopped.load(Ordering::SeqCst));
                    assert!(cap1_check.dropped.load(Ordering::SeqCst));
                    std::thread::sleep(Duration::from_millis(40));
                    tx_cb.send(Control::Resume).unwrap();
                } else if event == Event::Paused(false) {
                    tx_cb.send(Control::Stop).unwrap();
                }
                events.push(event);
                true
            },
        )
        .unwrap();

        assert!(cap2.stopped.load(Ordering::SeqCst));
        assert!(cap2.dropped.load(Ordering::SeqCst));
        assert_eq!(*rec_ids.lock().unwrap(), vec![1, 2]);
        assert_eq!(
            events,
            vec![
                Event::Started,
                Event::Line {
                    millis: 500,
                    mic: true,
                    text: "mic-1-1".into(),
                },
                Event::Paused(true),
                Event::Paused(false),
                Event::Line {
                    millis: 1250,
                    mic: true,
                    text: "mic-2-1".into(),
                },
            ]
        );
    }

    #[test]
    fn cancel_disconnect_and_emit_false_exit_promptly_with_no_more_callbacks() {
        let tail_audio = pulse_buffer(16_000, 400, &[(100, 300, 0.7)]);
        let max_chunk = Arc::new(AtomicUsize::new(0));

        // 1. Cancel drops capture without flushing uncommitted tail.
        let state_cancel = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel();
        let tx_cancel = tx.clone();
        let mut seen_cancel = Vec::new();
        let st = Arc::clone(&state_cancel);
        let audio = tail_audio.clone();
        let mc = Arc::clone(&max_chunk);
        run_live_with(
            Mode::MicOnly,
            rx,
            Duration::from_millis(50),
            move |_| {
                Ok(FakeCapture::new(
                    16_000,
                    vec![(audio.clone(), vec![])],
                    Arc::clone(&st),
                ))
            },
            move |_| PulseRecognizer::new(1, "mic", Arc::clone(&mc)),
            |ev| {
                seen_cancel.push(ev);
                tx_cancel.send(Control::Cancel).unwrap();
                true
            },
        )
        .unwrap();
        assert_eq!(seen_cancel, vec![Event::Started]);
        assert!(state_cancel.stopped.load(Ordering::SeqCst));
        assert!(state_cancel.dropped.load(Ordering::SeqCst));

        // 2. Disconnect exits promptly with no more callbacks.
        let state_disc = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel();
        let mut tx_opt = Some(tx);
        let mut seen_disc = Vec::new();
        let st = Arc::clone(&state_disc);
        let audio = tail_audio.clone();
        let mc = Arc::clone(&max_chunk);
        run_live_with(
            Mode::MicOnly,
            rx,
            Duration::from_millis(50),
            move |_| {
                Ok(FakeCapture::new(
                    16_000,
                    vec![(audio.clone(), vec![])],
                    Arc::clone(&st),
                ))
            },
            move |_| PulseRecognizer::new(1, "mic", Arc::clone(&mc)),
            |ev| {
                seen_disc.push(ev);
                tx_opt.take();
                true
            },
        )
        .unwrap();
        assert_eq!(seen_disc, vec![Event::Started]);
        assert!(state_disc.stopped.load(Ordering::SeqCst));
        assert!(state_disc.dropped.load(Ordering::SeqCst));

        // 3. emit returning false stops immediately without invoking emit again.
        let both_mic = pulse_buffer(16_000, 300, &[(50, 50, 0.7)]);
        let both_play = pulse_buffer(16_000, 300, &[(100, 50, 0.7)]);
        let state_false = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let (_tx, rx) = mpsc::channel();
        let mut calls = 0usize;
        let st = Arc::clone(&state_false);
        let mc = Arc::clone(&max_chunk);
        run_live_with(
            Mode::Mixed,
            rx,
            Duration::from_millis(5),
            move |_| {
                Ok(FakeCapture::new(
                    16_000,
                    vec![(both_mic.clone(), both_play.clone())],
                    Arc::clone(&st),
                ))
            },
            move |is_mic| PulseRecognizer::new(1, if is_mic { "m" } else { "p" }, Arc::clone(&mc)),
            |ev| {
                calls += 1;
                !matches!(ev, Event::Line { .. })
            },
        )
        .unwrap();
        assert_eq!(calls, 2);
        assert!(state_false.stopped.load(Ordering::SeqCst));
        assert!(state_false.dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn surfaces_capture_errors_on_open_runtime_and_resume() {
        let (_tx, rx) = mpsc::channel();
        let mut called = false;
        let err = run_live_with(
            Mode::LoopbackOnly,
            rx,
            Duration::from_millis(5),
            |_| Err::<FakeCapture, String>("init failed".into()),
            |_| PulseRecognizer::new(1, "p", Arc::new(AtomicUsize::new(0))),
            |_| {
                called = true;
                true
            },
        )
        .unwrap_err();
        assert_eq!(err, "init failed");
        assert!(!called);

        let state = Arc::new(FakeCaptureState {
            stopped: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let (_tx2, rx2) = mpsc::channel();
        let st = Arc::clone(&state);
        let err = run_live_with(
            Mode::LoopbackOnly,
            rx2,
            Duration::from_millis(5),
            move |_| {
                let mut cap = FakeCapture::new(16_000, vec![], Arc::clone(&st));
                cap.fail_after_drains = Some(1);
                cap.error_text = Some("device lost".into());
                Ok(cap)
            },
            |_| PulseRecognizer::new(1, "p", Arc::new(AtomicUsize::new(0))),
            |_| true,
        )
        .unwrap_err();
        assert_eq!(err, "device lost");
        assert!(state.stopped.load(Ordering::SeqCst));
        assert!(state.dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn wav_streams_past_sixty_seconds_with_downmix_resampling_bounded_blocks_and_progress() {
        // 75 seconds (> 60 s) stereo 8 kHz Int16 WAV; L=+24000, R=+8000 => mono ~ +0.49.
        let wav_bytes = synth_stereo_wav_i16(
            8_000,
            75,
            &[(2_000, 150, 24_000, 8_000), (68_500, 150, 24_000, 8_000)],
        );
        let reader = hound::WavReader::new(Cursor::new(wav_bytes)).unwrap();
        let max_chunk = Arc::new(AtomicUsize::new(0));
        let rec = PulseRecognizer::new(1, "wav", Arc::clone(&max_chunk));
        let (_tx, rx) = mpsc::channel();
        let mut events = Vec::new();

        run_wav_reader(reader, rec, rx, |ev| {
            events.push(ev);
            true
        })
        .unwrap();

        assert!(max_chunk.load(Ordering::Relaxed) <= MAX_BLOCK_SAMPLES);
        assert_eq!(events.first(), Some(&Event::Started));
        assert_eq!(events.last(), Some(&Event::Progress(100)));

        let mut progress = Vec::new();
        let mut lines = Vec::new();
        let mut saw_100 = false;
        for ev in &events {
            match ev {
                Event::Progress(p) => {
                    if *p == 100 {
                        saw_100 = true;
                    }
                    progress.push(*p);
                }
                Event::Line { millis, mic, text } => {
                    assert!(!saw_100);
                    assert!(!mic);
                    lines.push((*millis, text.clone()));
                }
                _ => {}
            }
        }
        assert_eq!(progress.first(), Some(&0));
        assert_eq!(progress.last(), Some(&100));
        assert!(progress.windows(2).all(|w| w[0] < w[1]));

        assert_eq!(lines.len(), 2);
        assert!((1980..=2020).contains(&lines[0].0), "{}", lines[0].0);
        assert!((68_480..=68_520).contains(&lines[1].0), "{}", lines[1].0);

        // Also verify 48 kHz Float32 stereo downmix + downsampling + Stop tail flush.
        let f32_wav = synth_stereo_wav_f32(48_000, 1_200, &[(300, 900, 0.8, 0.2)]);
        let reader = hound::WavReader::new(Cursor::new(f32_wav)).unwrap();
        let max_chunk2 = Arc::new(AtomicUsize::new(0));
        let rec = PulseRecognizer::new(2, "wavf", Arc::clone(&max_chunk2));
        let (tx, rx) = mpsc::channel();
        let mut f32_events = Vec::new();
        run_wav_reader(reader, rec, rx, |ev| {
            if let Event::Progress(p) = ev {
                if p >= 50 {
                    let _ = tx.send(Control::Stop);
                }
            }
            f32_events.push(ev);
            true
        })
        .unwrap();
        assert!(max_chunk2.load(Ordering::Relaxed) <= MAX_BLOCK_SAMPLES);
        let flushed: Vec<u64> = f32_events
            .iter()
            .filter_map(|ev| match ev {
                Event::Line {
                    millis, mic: false, ..
                } => Some(*millis),
                _ => None,
            })
            .collect();
        assert_eq!(flushed.len(), 1);
        assert!((285..=315).contains(&flushed[0]), "{}", flushed[0]);
    }

    #[test]
    fn wav_cancel_stops_early_and_bad_wav_surfaces_errors() {
        let wav_bytes = synth_stereo_wav_i16(16_000, 20, &[(15_000, 200, 20_000, 20_000)]);
        let reader = hound::WavReader::new(Cursor::new(wav_bytes.clone())).unwrap();
        let rec = PulseRecognizer::new(1, "wav", Arc::new(AtomicUsize::new(0)));
        let (tx, rx) = mpsc::channel();
        let mut events = Vec::new();

        run_wav_reader(reader, rec, rx, |ev| {
            if let Event::Progress(p) = ev {
                if p >= 10 {
                    let _ = tx.send(Control::Cancel);
                }
            }
            events.push(ev);
            true
        })
        .unwrap();

        assert!(!events.iter().any(|e| matches!(e, Event::Line { .. })));
        assert!(!events.contains(&Event::Progress(100)));

        // Truncated WAV surfaces read error.
        let truncated = &wav_bytes[..wav_bytes.len() / 3];
        let reader = hound::WavReader::new(Cursor::new(truncated)).unwrap();
        let rec = PulseRecognizer::new(1, "wav", Arc::new(AtomicUsize::new(0)));
        let (_tx2, rx2) = mpsc::channel();
        assert!(run_wav_reader(reader, rec, rx2, |_| true).is_err());
    }
}
