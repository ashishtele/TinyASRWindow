#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(non_snake_case)]
mod autostart;
mod conversation;
mod ducking;
mod grounding;
mod meeting;
mod overlay;
mod panels;
mod phonetic;
mod private_audio;
mod review;
mod signals;
mod speech;
mod sqlite;
mod ui;
mod vocabulary;
mod wasapi_loopback;
mod weights;
mod workspace;
use panels::{Page, Panel};
use speech::Mode;
use ui::UiLanguage;
use vocabulary::Vocabulary;
#[cfg(not(windows))]
compile_error!("TinyASR Dictation targets Windows.");
use std::{
    cell::RefCell,
    fs,
    mem::{size_of, zeroed},
    path::{Path, PathBuf},
    ptr::{copy_nonoverlapping, null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Globalization::GetUserDefaultUILanguage,
    Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT},
    System::{
        DataExchange::*,
        LibraryLoader::GetModuleHandleW,
        Memory::*,
        SystemServices::LANG_ENGLISH,
        Threading::{CreateMutexW, GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
const APP_ICON_ID: usize = 101;

unsafe fn app_tray_icon() -> HICON {
    let icon = LoadImageW(
        GetModuleHandleW(null()),
        APP_ICON_ID as *const u16,
        IMAGE_ICON,
        GetSystemMetrics(SM_CXSMICON),
        GetSystemMetrics(SM_CYSMICON),
        LR_SHARED,
    );
    if icon.is_null() {
        LoadIconW(null_mut(), IDI_APPLICATION)
    } else {
        icon
    }
}

#[test]
fn app_icon_resource_is_loadable() {
    use windows_sys::Win32::System::LibraryLoader::FindResourceW;
    unsafe {
        let module = GetModuleHandleW(null());
        assert!(!FindResourceW(module, APP_ICON_ID as *const u16, 14usize as *const u16).is_null());
        assert_ne!(app_tray_icon(), LoadIconW(null_mut(), IDI_APPLICATION));
    }
}

const TRAY: u32 = WM_APP + 1;
const KEY_DOWN: u32 = WM_APP + 2;
const KEY_UP: u32 = WM_APP + 3;
const BIND: u32 = WM_APP + 4;
const TICK: usize = 1;
const PASTE_TICK: usize = 2;
const PASTE_POLL_MS: u32 = 50;
const PASTE_GRACE_MS: u64 = 1150;
const DEFAULT_KEY: u32 = VK_LCONTROL as u32;
const MOD_DOWN: u32 = WM_APP + 5;
const MOD_UP: u32 = WM_APP + 6;
const MOD_CANCEL: u32 = WM_APP + 7;
const WORKER_READY: u32 = WM_APP + 10;
const MOD_RECORD: u32 = 1;
const MOD_LEARN: u32 = 2;
const MOD_CHORD: u32 = 3;
const MOD_DELAY_MS: u64 = 160;
static MOD_KEY: AtomicU32 = AtomicU32::new(0);
static MOD_PHASE: AtomicU32 = AtomicU32::new(0);
static PASSED_KEY: AtomicU32 = AtomicU32::new(0);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static KEY: AtomicU32 = AtomicU32::new(DEFAULT_KEY);
static HELD: AtomicBool = AtomicBool::new(false);
static LEARN: AtomicBool = AtomicBool::new(false);
static EAT_UP: AtomicU32 = AtomicU32::new(0);
static TASKBAR: AtomicU32 = AtomicU32::new(0);
static INPUT_SERIAL: AtomicU32 = AtomicU32::new(0);
thread_local! { static STATE:RefCell<Option<App>>=const {RefCell::new(None)}; }

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn into_wide(dst: &mut [u16], s: &str) {
    let n = dst.len().saturating_sub(1);
    for (to, from) in dst[..n].iter_mut().zip(s.encode_utf16()) {
        *to = from;
    }
}
macro_rules! cue_pair {
    ($name:literal) => {
        [
            include_bytes!(concat!("../sounds/", $name, "-start.wav")),
            include_bytes!(concat!("../sounds/", $name, "-stop.wav")),
        ]
    };
}
const SOUND_CUES: [[&[u8]; 2]; 4] = [
    cue_pair!("01-Felt"),
    cue_pair!("02-Wood"),
    cue_pair!("03-Rubber"),
    cue_pair!("04-Round-Pop"),
];

fn cue(choice: usize, start: bool) {
    let sound = SOUND_CUES[choice][usize::from(!start)];
    // Static storage keeps the WAV valid until asynchronous playback ends.
    let flags = SND_ASYNC | SND_NODEFAULT | SND_MEMORY;
    unsafe {
        PlaySoundW(sound.as_ptr().cast(), null_mut(), flags);
    }
}

#[test]
fn embedded_cues_are_short_distinct_and_unclipped() {
    let mut unique = std::collections::HashSet::new();
    for (pair, durations) in SOUND_CUES
        .into_iter()
        .zip([[68, 74], [59, 65], [61, 67], [73, 79]])
    {
        for (wav, duration) in pair.into_iter().zip(durations) {
            assert!(unique.insert(wav));
            let mut reader = hound::WavReader::new(std::io::Cursor::new(wav)).unwrap();
            let spec = reader.spec();
            assert_eq!(
                (spec.channels, spec.sample_rate, spec.bits_per_sample),
                (1, 48000, 16)
            );
            assert_eq!(reader.duration() * 1000 / spec.sample_rate, duration);
            let samples: Vec<i16> = reader.samples().collect::<Result<_, _>>().unwrap();
            assert_eq!(samples.first(), Some(&0));
            assert_eq!(samples.last(), Some(&0));
            let peak = samples.iter().map(|x| x.unsigned_abs()).max().unwrap();
            assert!((2000..16000).contains(&peak));
        }
    }
}
fn valid_key(k: u32) -> bool {
    let Ok(key) = u16::try_from(k) else {
        return false;
    };
    match key {
        VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2 => true,
        VK_ESCAPE | VK_LWIN | VK_RWIN | VK_PACKET | VK_RMENU | VK_MENU | VK_SHIFT | VK_CONTROL => {
            false
        }
        _ => (8..=254).contains(&key),
    }
}
fn mouse_press(msg: u32, data: u32) -> Option<(u32, bool)> {
    match msg {
        WM_MBUTTONDOWN | WM_MBUTTONUP => Some((u32::from(VK_MBUTTON), msg == WM_MBUTTONDOWN)),
        WM_XBUTTONDOWN | WM_XBUTTONUP => match (data >> 16) & 0xffff {
            1 => Some((u32::from(VK_XBUTTON1), msg == WM_XBUTTONDOWN)),
            2 => Some((u32::from(VK_XBUTTON2), msg == WM_XBUTTONDOWN)),
            _ => None,
        },
        _ => None,
    }
}
fn pass_through_modifier(k: u32) -> bool {
    [VK_LMENU, VK_LCONTROL, VK_RCONTROL, VK_LSHIFT, VK_RSHIFT]
        .iter()
        .any(|&key| k == u32::from(key))
}
fn key_name(k: u32, ui: UiLanguage) -> String {
    match k as u16 {
        VK_MBUTTON => ui.choose("Нажатие колёсика", "Middle mouse button").into(),
        VK_XBUTTON1 => ui.choose("Боковая кнопка 1", "Mouse side button 1").into(),
        VK_XBUTTON2 => ui.choose("Боковая кнопка 2", "Mouse side button 2").into(),
        VK_RMENU => ui.choose("Правый Alt", "Right Alt").into(),
        VK_LMENU => ui.choose("Левый Alt", "Left Alt").into(),
        VK_LCONTROL => ui.choose("Левый Ctrl", "Left Ctrl").into(),
        VK_RCONTROL => ui.choose("Правый Ctrl", "Right Ctrl").into(),
        VK_LSHIFT => ui.choose("Левый Shift", "Left Shift").into(),
        VK_RSHIFT => ui.choose("Правый Shift", "Right Shift").into(),
        _ => {
            let sc = unsafe { MapVirtualKeyW(k, MAPVK_VK_TO_VSC_EX) };
            let extended = if sc & 0xff00 != 0 { 1 << 24 } else { 0 };
            let mut b = [0u16; 64];
            let code = ((sc & 0xff) << 16 | extended) as i32;
            let n = unsafe { GetKeyNameTextW(code, b.as_mut_ptr(), b.len() as i32) };
            if n > 0 {
                String::from_utf16_lossy(&b[..n as usize])
            } else {
                format!("VK {k:#04X}")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Config {
    key: u32,
    lang: String,
    ui: UiLanguage,
    sound: bool,
    sound_choice: usize,
    autostart_initialized: bool,
    ducking: bool,
    loopback: bool,
    loopback_balance: u32, // 0-100: 0 = mic only, 100 = loopback only
    microphone: String,
    learning: bool,
    setup_seen: bool,
}
const LANGS: [&str; 4] = ["ru", "uk", "en", "auto"];
const BALANCES: [u32; 5] = [0, 25, 50, 75, 100];

impl Default for Config {
    fn default() -> Self {
        Self::parse("")
    }
}
impl Config {
    fn parse(data: &str) -> Self {
        let mut c = Self {
            key: DEFAULT_KEY,
            lang: "ru".into(),
            ui: UiLanguage::default(),
            sound: true,
            sound_choice: 0,
            autostart_initialized: false,
            ducking: true,
            loopback: false,
            loopback_balance: 50,
            microphone: String::new(),
            learning: false,
            setup_seen: false,
        };
        for line in data.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "ui_language" => c.ui = UiLanguage::parse(v).unwrap_or(c.ui),
                "hotkey_vk" => c.key = v.parse().ok().filter(|&k| valid_key(k)).unwrap_or(c.key),
                "language" if LANGS.contains(&v) => v.clone_into(&mut c.lang),
                "microphone" => v.clone_into(&mut c.microphone),
                "learning" => c.learning = v == "true",
                "setup_seen" => c.setup_seen = v == "true",
                "autostart_initialized" => c.autostart_initialized = v == "true",
                "ducking" => c.ducking = v.parse().unwrap_or(c.ducking),
                "loopback" => c.loopback = v.parse().unwrap_or(c.loopback),
                "loopback_balance" => {
                    c.loopback_balance = v.parse().unwrap_or(c.loopback_balance).min(100)
                }
                "sound_choice" => {
                    let n = v.parse().unwrap_or(0);
                    if (1..=SOUND_CUES.len()).contains(&n) {
                        c.sound_choice = n - 1;
                    }
                }
                "sound" => c.sound = v.parse().unwrap_or(c.sound),
                _ => {}
            }
        }
        c
    }
    fn save(&self, p: &Path) -> std::io::Result<()> {
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = p.with_extension("tmp");
        if self.microphone.contains(['\r', '\n']) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Invalid microphone name",
            ));
        }
        fs::write(
            &tmp,
            format!(
                concat!(
                    "# TinyASR: Windows virtual-key number; language = ru, uk, en, auto\n",
                    "hotkey_vk={}\nlanguage={}\nui_language={}\nsound={}\nsound_choice={}\n",
                    "autostart_initialized={}\nducking={}\nloopback={}\nloopback_balance={}\n",
                    "microphone={}\nlearning={}\nsetup_seen={}\n"
                ),
                self.key,
                self.lang,
                self.ui.code(),
                self.sound,
                self.sound_choice + 1,
                self.autostart_initialized,
                self.ducking,
                self.loopback,
                self.loopback_balance,
                self.microphone,
                self.learning,
                self.setup_seen
            ),
        )?;
        fs::rename(tmp, p)
    }
}
fn config_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("TinyASR")
        .join("config.ini")
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    top: HWND,
    focus: HWND,
    pid: u32,
}
impl Target {
    unsafe fn read(top: HWND) -> Option<Self> {
        if top.is_null() || GetForegroundWindow() != top {
            return None;
        }
        let mut pid = 0;
        let tid = GetWindowThreadProcessId(top, &mut pid);
        if tid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        let mut g: GUITHREADINFO = zeroed();
        g.cbSize = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(tid, &mut g) == 0 {
            return None;
        }
        Some(Self {
            top,
            focus: g.hwndFocus,
            pid,
        })
    }
    unsafe fn still(self) -> bool {
        !self.focus.is_null() && Self::read(self.top) == Some(self)
    }
}

enum Job {
    Private(conversation::Request),
    Dictation {
        pcm: Vec<f32>,
        rate: u32,
        lang: String,
    },
    Meeting {
        mode: Mode,
        microphone: String,
        lang: String,
        ui: UiLanguage,
        stop: mpsc::Receiver<()>,
    },
}
enum Reply {
    Private(conversation::Update),
    Ready,
    Error,
    Text(String),
    MeetingStarted(Mode),
    MeetingDone(Result<Option<PathBuf>, String>),
}
struct Active {
    audio: speech::Recording,
    start: Instant,
    target: Option<Target>,
    manual: bool,
}
struct Pending {
    text: String,
    target: Option<Target>,
    deadline: Instant,
}
struct App {
    cfg: Config,
    overlay: overlay::Overlay,
    panel: Option<Panel>,
    workspace: Option<workspace::Workspace>,
    vocabulary: Result<Vocabulary, String>,
    last: String,
    corrected: bool,
    continuation: Option<(Target, u32, Instant, char)>,
    ducker: ducking::Ducker,
    path: PathBuf,
    ready: bool,
    engine_failed: bool,
    active: Option<Active>,
    meeting: Option<mpsc::Sender<()>>,
    exit_after_meeting: bool,
    processing: bool,
    destination: Option<Target>,
    pending: Option<Pending>,
    no_speech_until: Option<Instant>,
    bind_until: Option<Instant>,
    mod_pending: Option<(Instant, HWND)>,
    jobs: mpsc::SyncSender<Job>,
    replies: mpsc::Receiver<Reply>,
}
impl App {
    fn new(overlay: overlay::Overlay, path: PathBuf) -> Self {
        let mut cfg = fs::read_to_string(&path)
            .map(|t| Config::parse(&t))
            .unwrap_or_default();
        // The low 10 bits of a Windows LANGID identify the primary language.
        if !path.exists()
            && u32::from(unsafe { GetUserDefaultUILanguage() }) & 0x3ff == LANG_ENGLISH
        {
            cfg.lang = "en".into();
            cfg.ui = UiLanguage::English;
        }
        KEY.store(cfg.key, Relaxed);
        let (jobs, rx) = mpsc::sync_channel::<Job>(1);
        let (sender, replies) = mpsc::channel();
        thread::spawn(move || {
            // Wake the UI immediately; the timer also drains replies after modal dialogs.
            let send = |reply| {
                if sender.send(reply).is_err() {
                    return false;
                }
                let hwnd = WINDOW.load(Relaxed) as HWND;
                if !hwnd.is_null() {
                    unsafe {
                        PostMessageW(hwnd, WORKER_READY, 0, 0);
                    }
                }
                true
            };
            let m = match speech::model() {
                Ok(m) => m,
                Err(_) => {
                    send(Reply::Error);
                    return;
                }
            };
            if !send(Reply::Ready) {
                return;
            }
            while let Ok(job) = rx.recv() {
                let reply = match job {
                    Job::Private(request) => {
                        Reply::Private(request.run(&m, |event| send(Reply::Private(event))))
                    }
                    Job::Dictation { pcm, rate, lang } => {
                        Reply::Text(speech::recognize(&m, &pcm, rate, &lang))
                    }
                    Job::Meeting {
                        mode,
                        microphone,
                        lang,
                        ui,
                        stop,
                    } => {
                        let started = || {
                            send(Reply::MeetingStarted(mode));
                        };
                        Reply::MeetingDone(meeting::run(
                            &m,
                            &lang,
                            mode,
                            &microphone,
                            ui,
                            stop,
                            started,
                        ))
                    }
                };
                if !send(reply) {
                    break;
                }
            }
        });
        Self {
            cfg,
            overlay,
            panel: None,
            workspace: None,
            vocabulary: Vocabulary::load(&panels::vocabulary_path(&path))
                .map_err(|e| e.to_string()),
            last: String::new(),
            corrected: false,
            continuation: None,
            ducker: ducking::Ducker::default(),
            path,
            ready: false,
            engine_failed: false,
            active: None,
            meeting: None,
            exit_after_meeting: false,
            processing: false,
            destination: None,
            pending: None,
            no_speech_until: None,
            bind_until: None,
            mod_pending: None,
            jobs,
            replies,
        }
    }
    unsafe fn feedback(&self) {
        self.overlay.update(
            self.active.as_ref().map(|a| a.audio.level()),
            self.processing && self.meeting.is_none(),
        );
    }
    unsafe fn tray(&self, hwnd: HWND, action: u32) -> bool {
        self.feedback();
        if let Some(p) = self.panel.as_ref().filter(|p| p.page == Page::Setup) {
            p.practice_state(self.cfg.ui, self.active.is_some(), self.processing);
        }
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY;
        let t = self.cfg.ui.text();
        let (ico, state) = if self.engine_failed {
            (IDI_ERROR, t.model_error)
        } else if let Some(workspace) = &self.workspace {
            workspace.tray_status()
        } else if self.meeting.is_some() && !self.processing {
            (IDI_WARNING, t.meeting_active)
        } else if self.active.is_some() {
            (IDI_WARNING, t.recording)
        } else if self.processing || !self.ready {
            (IDI_INFORMATION, t.processing)
        } else if self.bind_until.is_some() {
            (IDI_QUESTION, t.binder)
        } else if self.no_speech_until.is_some() {
            (IDI_APPLICATION, t.no_speech)
        } else {
            (IDI_APPLICATION, t.ready)
        };
        data.hIcon = if ico == IDI_APPLICATION {
            app_tray_icon()
        } else {
            LoadIconW(null_mut(), ico)
        };
        let tip = if self.meeting.is_some() || self.workspace.is_some() {
            format!("TinyASR · {state}")
        } else {
            let key = key_name(self.cfg.key, self.cfg.ui);
            format!("TinyASR · {state} · {key}")
        };
        into_wide(&mut data.szTip, &tip);
        Shell_NotifyIconW(action, &data) != 0
    }
    unsafe fn note(&self, hwnd: HWND, message: &str) {
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        into_wide(&mut data.szInfoTitle, "TinyASR");
        into_wide(&mut data.szInfo, message);
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
    unsafe fn save(&self, hwnd: HWND) {
        if self.cfg.save(&self.path).is_err() {
            self.note(hwnd, self.cfg.ui.text().save_error);
        }
    }
    fn busy(&self) -> bool {
        self.active.is_some() || self.meeting.is_some() || self.processing || self.pending.is_some()
    }
    unsafe fn begin(&mut self, hwnd: HWND, target: HWND, manual: bool) {
        if self.busy()
            || self.workspace.is_some()
            || self.bind_until.is_some()
            || self.engine_failed
        {
            return;
        }
        let microphone = if let Some(p) = &self.panel {
            if p.page != Page::Setup || target != p.hwnd {
                return;
            }
            let Some(name) = p.selected_mic() else {
                self.note(hwnd, self.cfg.ui.text().mic_error);
                return;
            };
            name
        } else {
            &self.cfg.microphone
        };
        let balance = if self.cfg.loopback && self.panel.is_none() {
            self.cfg.loopback_balance
        } else {
            0
        };
        let mode = match balance {
            0 => speech::Mode::MicOnly,
            100 => speech::Mode::LoopbackOnly,
            _ => speech::Mode::Mixed,
        };
        let gain = balance as f32 / 100.0;
        match speech::Recording::new(mode, 1.0 - gain, gain, microphone) {
            Ok(audio) => {
                self.no_speech_until = None;
                if self.cfg.ducking {
                    let _ = self.ducker.start();
                }
                self.active = Some(Active {
                    audio,
                    start: Instant::now(),
                    target: Target::read(target),
                    manual,
                });
                self.tray(hwnd, NIM_MODIFY);
                if self.cfg.sound {
                    cue(self.cfg.sound_choice, true);
                }
            }
            Err(e) => self.note(hwnd, &format!("{} {e}", self.cfg.ui.text().mic_error)),
        }
    }
    unsafe fn end(&mut self, hwnd: HWND, error: bool) {
        let Some(active) = self.active.take() else {
            return;
        };
        self.ducker.stop();
        let (pcm, rate) = active.audio.finish();
        if self.cfg.sound {
            cue(self.cfg.sound_choice, false);
        }
        if error {
            self.note(hwnd, self.cfg.ui.text().recording_error);
        } else if pcm.len() >= rate as usize / 6 {
            let job = Job::Dictation {
                pcm,
                rate,
                lang: self.cfg.lang.clone(),
            };
            self.processing = self.jobs.try_send(job).is_ok();
            if self.processing {
                self.destination = active.target;
            } else {
                self.note(hwnd, self.cfg.ui.text().recognition_error);
                self.destination = None;
            }
        }
        self.tray(hwnd, NIM_MODIFY);
    }
    unsafe fn start_meeting(&mut self, hwnd: HWND, mode: Mode) {
        let (tx, stop) = mpsc::channel();
        let job = Job::Meeting {
            mode,
            microphone: self.cfg.microphone.clone(),
            lang: self.cfg.lang.clone(),
            ui: self.cfg.ui,
            stop,
        };
        if self.jobs.try_send(job).is_err() {
            self.note(hwnd, self.cfg.ui.text().recognition_error);
            return;
        }
        self.mod_pending = None;
        KEY.store(0, Relaxed);
        self.meeting = Some(tx);
        self.tray(hwnd, NIM_MODIFY);
    }
    unsafe fn stop_meeting(&mut self, hwnd: HWND) {
        if let Some(stop) = self.meeting.as_ref().filter(|_| !self.processing) {
            // A closed receiver means the worker has already finished.
            let _ = stop.send(());
            self.processing = true;
            self.tray(hwnd, NIM_MODIFY);
        }
    }
    unsafe fn open_transcripts(&self, hwnd: HWND) {
        use std::os::windows::ffi::OsStrExt;
        let t = self.cfg.ui.text();
        match meeting::folder() {
            Ok(path) => {
                let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                if ShellExecuteW(hwnd, null(), path.as_ptr(), null(), null(), SW_SHOWNORMAL)
                    as isize
                    <= 32
                {
                    self.note(hwnd, t.folder_error);
                }
            }
            Err(e) => self.note(hwnd, &format!("{} {e}", t.folder_error)),
        }
    }
    unsafe fn cancel_recording(&mut self, hwnd: HWND) {
        self.mod_pending = None;
        if self.active.take().is_some() {
            self.ducker.stop();
            if self.cfg.sound {
                cue(self.cfg.sound_choice, false);
            }
            self.tray(hwnd, NIM_MODIFY);
        }
    }
    unsafe fn tick(&mut self, hwnd: HWND) {
        if let Some(workspace) = &self.workspace {
            workspace.tick();
        }
        if self.active.is_some() || (self.processing && self.meeting.is_none()) {
            self.feedback();
        }
        if self.continuation.is_some_and(|(target, serial, time, _)| {
            serial != INPUT_SERIAL.load(Relaxed)
                || !target.still()
                || time.elapsed() > Duration::from_secs(30)
        }) {
            self.continuation = None;
        }
        if self.no_speech_until.is_some_and(|at| Instant::now() >= at) {
            self.no_speech_until = None;
            self.tray(hwnd, NIM_MODIFY);
        }
        if let Some((at, target)) = self.mod_pending {
            if MOD_PHASE.load(Relaxed) != MOD_RECORD {
                self.mod_pending = None;
            } else if Instant::now() >= at {
                self.mod_pending = None;
                if GetForegroundWindow() == target {
                    self.begin(hwnd, target, false);
                }
            }
        }
        if self.bind_until.is_some_and(|at| Instant::now() >= at) {
            self.bind_until = None;
            LEARN.store(false, Relaxed);
            self.tray(hwnd, NIM_MODIFY);
        }
        if let Some(r) = &self.active {
            let failed = r.audio.failed();
            if failed || r.start.elapsed().as_secs() >= u64::from(speech::LIMIT_SECONDS) {
                self.end(hwnd, failed);
            }
        }
        self.drain_replies(hwnd);
    }
    unsafe fn drain_replies(&mut self, hwnd: HWND) {
        let t = self.cfg.ui.text();
        loop {
            let msg = match self.replies.try_recv() {
                Ok(msg) => msg,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !self.engine_failed {
                        self.engine_failed = true;
                        let error = conversation::Update::Finished(Err(t.recognition_error.into()));
                        self.private_update(hwnd, error);
                        self.tray(hwnd, NIM_MODIFY);
                        self.note(hwnd, t.recognition_error);
                    }
                    break;
                }
            };
            match msg {
                Reply::Private(update) => self.private_update(hwnd, update),
                Reply::Ready => {
                    self.ready = true;
                    self.tray(hwnd, NIM_MODIFY);
                }
                Reply::Error => {
                    self.engine_failed = true;
                    self.processing = false;
                    self.destination = None;
                    self.tray(hwnd, NIM_MODIFY);
                    self.note(hwnd, t.model_load_error);
                }
                Reply::MeetingStarted(mode) => {
                    if !self.processing {
                        let notice = match mode {
                            Mode::TeamsOnly => t.teams_notice,
                            Mode::TeamsWithMic => t.teams_mic_notice,
                            Mode::Mixed | Mode::MicOnly => t.mic_notice,
                            Mode::LoopbackOnly => t.playback_notice,
                        };
                        self.note(hwnd, notice);
                    }
                }
                Reply::MeetingDone(result) => {
                    self.meeting = None;
                    self.processing = false;
                    KEY.store(self.cfg.key, Relaxed);
                    self.tray(hwnd, NIM_MODIFY);
                    match result {
                        Ok(Some(path)) => {
                            self.note(hwnd, &format!("{} {}", t.saved, path.display()))
                        }
                        Ok(None) => self.note(hwnd, t.no_speech),
                        Err(e) => self.note(hwnd, &format!("{} {e}", t.meeting_error)),
                    }
                    if self.exit_after_meeting {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                }
                Reply::Text(text) => {
                    self.processing = false;
                    let target = self.destination.take();
                    if let Some(p) = &self.panel {
                        p.practice_result(if text.is_empty() { t.no_speech } else { &text });
                    } else if text.is_empty() {
                        // A quiet tooltip, not a system notification.
                        self.no_speech_until = Some(Instant::now() + Duration::from_secs(5));
                    } else {
                        self.no_speech_until = None;
                        let text = match &self.vocabulary {
                            Ok(v) => v.apply(&text, self.cfg.learning),
                            Err(e) => {
                                self.note(hwnd, e);
                                text
                            }
                        };
                        self.last.clone_from(&text);
                        self.corrected = false;
                        self.pending = Some(Pending {
                            text,
                            target,
                            deadline: Instant::now() + Duration::from_millis(PASTE_GRACE_MS),
                        });
                        SetTimer(hwnd, PASTE_TICK, PASTE_POLL_MS, None);
                    }
                    self.tray(hwnd, NIM_MODIFY);
                }
            }
        }
        if self.pending.is_some() {
            self.try_paste(hwnd);
        }
    }
    unsafe fn try_paste(&mut self, hwnd: HWND) {
        self.try_paste_pending(hwnd);
        if self.pending.is_none() {
            KillTimer(hwnd, PASTE_TICK);
        }
    }
    unsafe fn try_paste_pending(&mut self, hwnd: HWND) {
        let Some(p) = self.pending.take() else {
            return;
        };
        let timed_out = Instant::now() >= p.deadline;
        let ready = !timed_out && p.target.is_some_and(|t| t.still()) && !modifiers_down();
        if !ready && !timed_out && p.target.is_some() {
            self.pending = Some(p);
            return;
        }
        let joined = self.continuation.and_then(|(target, serial, time, last)| {
            (ready
                && Some(target) == p.target
                && serial == INPUT_SERIAL.load(Relaxed)
                && time.elapsed() <= Duration::from_secs(30))
            .then(|| vocabulary::continuation(last, &p.text))
        });
        let to_paste = joined.as_deref().unwrap_or(&p.text);
        if !clipboard(hwnd, to_paste) {
            if !timed_out {
                self.pending = Some(p);
            } else {
                self.note(hwnd, self.cfg.ui.text().clipboard_error);
            }
            return;
        }
        self.continuation = None;
        if !ready || Instant::now() >= p.deadline {
            self.note(hwnd, self.cfg.ui.text().copied);
        } else if p.target.is_some_and(|t| t.still()) && !modifiers_down() {
            // Never retry after asking Windows to deliver a shortcut: its target
            // may have received some or all of the key events.
            if !paste() {
                self.note(hwnd, self.cfg.ui.text().copied);
            } else if let (Some(target), Some(last)) = (p.target, p.text.chars().last()) {
                self.continuation =
                    Some((target, INPUT_SERIAL.load(Relaxed), Instant::now(), last));
            }
        } else {
            self.pending = Some(p);
        }
    }

    unsafe fn bind(&mut self, hwnd: HWND, v: u32) {
        self.bind_until = None;
        if valid_key(v) {
            self.cfg.key = v;
            KEY.store(v, Relaxed);
            self.save(hwnd);
            self.note(
                hwnd,
                &format!(
                    "{}: {}",
                    self.cfg.ui.text().shortcut,
                    key_name(v, self.cfg.ui)
                ),
            );
        }
        self.tray(hwnd, NIM_MODIFY);
    }
    unsafe fn init_autostart(&mut self, hwnd: HWND) {
        if self.cfg.autostart_initialized {
            return;
        }
        // Save the one-time decision first. Later user/Windows changes are not overridden.
        self.cfg.autostart_initialized = true;
        if self.cfg.save(&self.path).is_err() {
            self.cfg.autostart_initialized = false;
            self.note(hwnd, self.cfg.ui.text().autostart_save_error);
        } else if autostart::set_enabled(true).is_err() {
            self.note(hwnd, self.cfg.ui.text().autostart_enable_error);
        }
    }

    unsafe fn menu(&mut self, hwnd: HWND) {
        if let Some(workspace) = &self.workspace {
            ShowWindow(workspace.hwnd, SW_RESTORE);
            SetForegroundWindow(workspace.hwnd);
            return;
        }
        if let Some(p) = &self.panel {
            ShowWindow(p.hwnd, SW_RESTORE);
            SetForegroundWindow(p.hwnd);
            return;
        }
        let previous = GetForegroundWindow();
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let busy = self.busy();
        let ui = self.cfg.ui;
        let t = ui.text();
        let line = if self.meeting.is_some() && !self.processing {
            t.meeting_active
        } else if self.active.is_some() {
            t.recording_menu
        } else if self.processing {
            t.recognizing_menu
        } else {
            t.idle_menu
        };
        let item = |id, label: &str, enabled| menu_item(menu, id, label, enabled, false);
        let separator = || AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let can_start = !busy && self.ready && !self.engine_failed && self.bind_until.is_none();
        let has_last = !self.last.is_empty() && !busy;
        let can_correct = self.cfg.learning && has_last && !self.corrected && can_start;
        item(0, line, false);
        separator();
        item(90, t.private_conversation, can_start);
        separator();
        if self.active.is_some() {
            item(81, t.stop_dictation, true);
        } else {
            item(80, t.start_dictation, can_start);
        }
        item(82, t.copy_last, has_last);
        if self.cfg.learning {
            item(83, t.correct_last, can_correct);
        }
        separator();
        if self.meeting.is_some() {
            item(72, t.stop_meeting, !self.processing);
        } else {
            submenu(menu, t.start_meeting, can_start, |sub| {
                menu_item(sub, 74, t.teams_playback, can_start, false);
                menu_item(sub, 75, t.teams_mic, can_start, false);
                AppendMenuW(sub, MF_SEPARATOR, 0, null());
                menu_item(sub, 71, t.meeting_playback, can_start, false);
                menu_item(sub, 70, t.meeting_mic, can_start, false);
            });
        }
        item(73, t.open_transcripts, true);
        separator();
        item(84, t.setup, can_start);
        item(85, t.vocabulary, can_start);
        let key = key_name(self.cfg.key, ui);
        item(1, &format!("{}: {key}…", t.shortcut), !busy);
        submenu(menu, t.speech_language, !busy, |sub| {
            let labels = ["Русский", "Українська", "English", t.auto_language];
            for (i, label) in labels.into_iter().enumerate() {
                menu_item(sub, 10 + i, label, true, self.cfg.lang == LANGS[i]);
            }
        });
        append_ui_language_menu(menu, ui);
        submenu(menu, t.sounds, true, |sounds| {
            menu_item(sounds, 2, t.enable_sounds, true, self.cfg.sound);
            AppendMenuW(sounds, MF_SEPARATOR, 0, null());
            for (i, label) in t.sound_labels.iter().enumerate() {
                menu_item(sounds, 20 + i, label, !busy, false);
            }
            let choice = 20 + self.cfg.sound_choice as u32;
            CheckMenuRadioItem(sounds, 20, 23, choice, MF_BYCOMMAND);
        });
        menu_item(menu, 5, t.ducking, true, self.cfg.ducking);
        submenu(menu, t.loopback, true, |sub| {
            menu_item(sub, 60, t.loopback_enable, true, self.cfg.loopback);
            AppendMenuW(sub, MF_SEPARATOR, 0, null());
            for (i, label) in t.balances.iter().enumerate() {
                let selected = self.cfg.loopback_balance == BALANCES[i];
                menu_item(sub, 61 + i, label, !busy, selected);
            }
        });
        let auto = autostart::enabled().ok();
        menu_item(
            menu,
            4,
            t.windows_startup,
            auto.is_some(),
            auto == Some(true),
        );
        separator();
        item(3, t.exit, true);
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
        let id = TrackPopupMenu(menu, flags, pt.x, pt.y, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match id {
            90 if can_start => self.open_workspace(hwnd),
            80 if can_start => {
                SetForegroundWindow(previous);
                self.begin(hwnd, previous, true);
            }
            81 => {
                let target = self.active.as_ref().and_then(|a| a.target);
                if target.is_some_and(|t| t.top == previous) {
                    SetForegroundWindow(previous);
                }
                self.end(hwnd, false);
            }
            82 if has_last => {
                let ok = clipboard(hwnd, &self.last);
                self.note(hwnd, if ok { t.copied } else { t.clipboard_error });
            }
            83 if can_correct => self.open_panel(hwnd, Page::Correction),
            84 if can_start => self.open_panel(hwnd, Page::Setup),
            85 if can_start => self.open_panel(hwnd, Page::Vocabulary),
            70 if can_start => self.start_meeting(hwnd, Mode::Mixed),
            71 if can_start => self.start_meeting(hwnd, Mode::LoopbackOnly),
            74 if can_start => self.start_meeting(hwnd, Mode::TeamsOnly),
            75 if can_start => self.start_meeting(hwnd, Mode::TeamsWithMic),
            72 => self.stop_meeting(hwnd),
            73 => self.open_transcripts(hwnd),
            1 if !busy => {
                self.bind_until = Some(Instant::now() + Duration::from_secs(15));
                LEARN.store(true, Relaxed);
                self.tray(hwnd, NIM_MODIFY);
                self.note(hwnd, t.binding_hint);
            }
            3 => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            4 => {
                if auto.is_some_and(|on| autostart::set_enabled(!on).is_err()) {
                    self.note(hwnd, t.autostart_change_error);
                }
            }
            _ => {
                match id {
                    2 => self.cfg.sound = !self.cfg.sound,
                    5 => {
                        self.cfg.ducking = !self.cfg.ducking;
                        if !self.cfg.ducking {
                            self.ducker.shutdown();
                        }
                    }
                    60 => self.cfg.loopback = !self.cfg.loopback,
                    61..=65 if !busy => self.cfg.loopback_balance = BALANCES[(id - 61) as usize],
                    20..=23 if !busy => self.cfg.sound_choice = (id - 20) as usize,
                    30 => self.cfg.ui = UiLanguage::Russian,
                    31 => self.cfg.ui = UiLanguage::English,
                    10..=13 if !busy => self.cfg.lang = LANGS[(id - 10) as usize].into(),
                    _ => return,
                }
                self.save(hwnd);
                if ui != self.cfg.ui {
                    self.tray(hwnd, NIM_MODIFY);
                }
            }
        }
    }
}

unsafe fn menu_item(menu: HMENU, id: usize, label: &str, enabled: bool, checked: bool) {
    let flags = if enabled { MF_STRING } else { MF_GRAYED };
    let flags = if checked { flags | MF_CHECKED } else { flags };
    AppendMenuW(menu, flags, id, wide(label).as_ptr());
}
unsafe fn submenu(menu: HMENU, label: &str, enabled: bool, fill: impl FnOnce(HMENU)) {
    let sub = CreatePopupMenu();
    if sub.is_null() {
        return;
    }
    fill(sub);
    let flags = MF_POPUP | if enabled { 0 } else { MF_GRAYED };
    if AppendMenuW(menu, flags, sub as usize, wide(label).as_ptr()) == 0 {
        DestroyMenu(sub);
    }
}
unsafe fn append_ui_language_menu(menu: HMENU, ui: UiLanguage) {
    submenu(menu, ui.text().interface_language, true, |sub| {
        menu_item(sub, 30, "Русский", true, false);
        menu_item(sub, 31, "English", true, false);
        CheckMenuRadioItem(sub, 30, 31, ui.choose(30, 31), MF_BYCOMMAND);
    });
}
unsafe fn modifiers_down() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|v| GetAsyncKeyState(i32::from(v)) < 0)
}
unsafe fn clipboard(hwnd: HWND, text: &str) -> bool {
    let buf = wide(text);
    let mem = GlobalAlloc(GMEM_MOVEABLE, buf.len() * 2);
    if mem.is_null() {
        return false;
    }
    let raw = GlobalLock(mem);
    if raw.is_null() {
        GlobalFree(mem);
        return false;
    }
    copy_nonoverlapping(buf.as_ptr(), raw.cast::<u16>(), buf.len());
    GlobalUnlock(mem);
    if OpenClipboard(hwnd) == 0 {
        GlobalFree(mem);
        return false;
    }
    let ok = EmptyClipboard() != 0 && !SetClipboardData(13, mem).is_null(); // CF_UNICODETEXT
    CloseClipboard();
    if !ok {
        GlobalFree(mem);
    }
    ok
}
unsafe fn paste() -> bool {
    fn key(v: u16, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: v,
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }
    let a = [
        key(VK_CONTROL, false),
        key(0x56, false),
        key(0x56, true),
        key(VK_CONTROL, true),
    ];
    SendInput(a.len() as u32, a.as_ptr(), size_of::<INPUT>() as i32) == a.len() as u32
}
unsafe fn shortcut(hwnd: HWND, vk: u32, down: bool, mouse: bool) -> bool {
    let key = KEY.load(Relaxed);
    if down && (mouse || vk != key) {
        INPUT_SERIAL.fetch_add(1, Relaxed);
    }
    if EAT_UP.load(Relaxed) == vk {
        if !down {
            EAT_UP.store(0, Relaxed);
        }
        return true;
    }
    let modifier = MOD_KEY.load(Relaxed);
    if down && modifier != 0 && modifier != vk && MOD_PHASE.swap(MOD_CHORD, Relaxed) == MOD_RECORD {
        PostMessageW(hwnd, MOD_CANCEL, 0, 0);
    }
    let learning = LEARN.load(Relaxed);
    if pass_through_modifier(vk) && (modifier == vk || learning || vk == key) {
        if down && modifier == 0 && !modifiers_down() {
            MOD_KEY.store(vk, Relaxed);
            MOD_PHASE.store(if learning { MOD_LEARN } else { MOD_RECORD }, Relaxed);
            if !learning {
                PostMessageW(hwnd, MOD_DOWN, 0, GetForegroundWindow() as isize);
            }
        } else if !down && modifier == vk {
            MOD_KEY.store(0, Relaxed);
            match MOD_PHASE.swap(0, Relaxed) {
                MOD_RECORD => {
                    PostMessageW(hwnd, MOD_UP, 0, 0);
                }
                MOD_LEARN if LEARN.swap(false, Relaxed) => {
                    PostMessageW(hwnd, BIND, vk as usize, 0);
                }
                _ => {}
            }
        }
        return false; // Always let Windows handle the original modifier event.
    }
    if learning {
        if !down || (!valid_key(vk) && vk != VK_ESCAPE as u32) || modifiers_down() {
            return false;
        }
        LEARN.store(false, Relaxed);
        EAT_UP.store(vk, Relaxed);
        PostMessageW(hwnd, BIND, vk as usize, 0);
        return true;
    }
    if PASSED_KEY.load(Relaxed) == vk {
        if !down {
            PASSED_KEY.store(0, Relaxed);
        }
        return false;
    }
    if vk != key {
        return false;
    }
    if !down {
        if !HELD.swap(false, Relaxed) {
            return false;
        }
        PostMessageW(hwnd, KEY_UP, 0, 0);
    } else if !HELD.load(Relaxed) {
        if modifiers_down() {
            if !mouse {
                PASSED_KEY.store(vk, Relaxed);
            }
            return false;
        }
        HELD.store(true, Relaxed);
        PostMessageW(hwnd, KEY_DOWN, 0, GetForegroundWindow() as isize);
    }
    true
}
unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let hwnd = WINDOW.load(Relaxed) as HWND;
    if code == 0 && !hwnd.is_null() {
        let k = &*(l as *const KBDLLHOOKSTRUCT);
        let down = matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if k.flags & LLKHF_INJECTED == 0
            && (down || matches!(w as u32, WM_KEYUP | WM_SYSKEYUP))
            && shortcut(hwnd, k.vkCode, down, false)
        {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}
unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let hwnd = WINDOW.load(Relaxed) as HWND;
    if code == 0 && !hwnd.is_null() {
        let item = &*(l as *const MSLLHOOKSTRUCT);
        if item.flags & LLMHF_INJECTED == 0 {
            let press = match w as u32 {
                WM_LBUTTONDOWN => Some((VK_LBUTTON.into(), true)),
                WM_RBUTTONDOWN => Some((VK_RBUTTON.into(), true)),
                msg => mouse_press(msg, item.mouseData),
            };
            if press.is_some_and(|(vk, down)| shortcut(hwnd, vk, down, true)) {
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    let handled = STATE.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(a) = state.as_mut() else {
            return false;
        };
        match msg {
            WM_CLOSE if a.workspace.is_some() => a.close_workspace(hwnd),
            workspace::ACTION => a.workspace_action(hwnd, w, l as HWND),
            WM_CLOSE if a.meeting.is_some() => {
                a.exit_after_meeting = true;
                a.stop_meeting(hwnd);
            }
            TRAY if l == WM_LBUTTONUP as isize || l == WM_RBUTTONUP as isize => a.menu(hwnd),
            panels::ACTION => a.panel_action(hwnd, w as i32, l as HWND),
            KEY_DOWN => a.begin(hwnd, l as HWND, false),
            KEY_UP | MOD_UP if !a.active.as_ref().is_some_and(|r| r.manual) => {
                a.mod_pending = None;
                a.end(hwnd, false);
            }
            MOD_DOWN => {
                a.mod_pending = Some((
                    Instant::now() + Duration::from_millis(MOD_DELAY_MS),
                    l as HWND,
                ))
            }
            MOD_CANCEL if !a.active.as_ref().is_some_and(|r| r.manual) => a.cancel_recording(hwnd),
            BIND => a.bind(hwnd, w as u32),
            WM_TIMER if w == TICK => a.tick(hwnd),
            WORKER_READY => a.drain_replies(hwnd),
            WM_TIMER if w == PASTE_TICK => a.try_paste(hwnd),
            m if m != 0 && m == TASKBAR.load(Relaxed) => {
                a.tray(hwnd, NIM_ADD);
            }
            _ => return false,
        }
        true
    });
    if handled {
        0
    } else {
        DefWindowProcW(hwnd, msg, w, l)
    }
}

unsafe fn tray_main() -> Result<(), String> {
    let ui = fs::read_to_string(config_path())
        .map(|data| Config::parse(&data).ui)
        .unwrap_or_default();
    let mutex = CreateMutexW(null(), 0, wide("Local\\TinyASR.Dictation.v1").as_ptr());
    let winerr = GetLastError();
    if mutex.is_null() {
        return Err(ui.text().start_error.into());
    }
    if winerr == ERROR_ALREADY_EXISTS {
        CloseHandle(mutex);
        return Ok(());
    }
    let result = run_window(ui);
    CloseHandle(mutex);
    result
}
unsafe fn run_window(ui: UiLanguage) -> Result<(), String> {
    let h = GetModuleHandleW(null());
    let name = wide("TinyASR.Dictation.Window");
    let mut wc: WNDCLASSW = zeroed();
    wc.lpfnWndProc = Some(wnd);
    wc.hInstance = h;
    wc.lpszClassName = name.as_ptr();
    if RegisterClassW(&wc) == 0 {
        return Err(ui.text().class_error.into());
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        name.as_ptr(),
        wide("TinyASR").as_ptr(),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        h,
        null(),
    );
    if hwnd.is_null() {
        return Err(ui.text().window_error.into());
    }
    let overlay = overlay::Overlay::create(hwnd)?;
    WINDOW.store(hwnd as isize, Relaxed);
    TASKBAR.store(
        RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
        Relaxed,
    );
    let (hook_ready, hook_result) = mpsc::sync_channel(1);
    let key_thread = thread::spawn(move || unsafe {
        let mut m: MSG = zeroed();
        PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE);
        let hhook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(null()), 0);
        if hhook.is_null() {
            let _ = hook_ready.send(None);
            return;
        }
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), GetModuleHandleW(null()), 0);
        if mouse.is_null() {
            UnhookWindowsHookEx(hhook);
            let _ = hook_ready.send(None);
            return;
        }
        if hook_ready.send(Some(GetCurrentThreadId())).is_ok() {
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        UnhookWindowsHookEx(mouse);
        UnhookWindowsHookEx(hhook);
    });
    let Ok(Some(key_tid)) = hook_result.recv() else {
        let _ = key_thread.join();
        DestroyWindow(hwnd);
        return Err(ui.text().hook_error.into());
    };
    let mut app = App::new(overlay, config_path());
    let icon = app.tray(hwnd, NIM_ADD);
    if !icon {
        PostThreadMessageW(key_tid, WM_QUIT, 0, 0);
        let _ = key_thread.join();
        DestroyWindow(hwnd);
        return Err(ui.text().tray_error.into());
    }
    app.init_autostart(hwnd);
    if !app.cfg.setup_seen {
        app.open_panel(hwnd, Page::Setup);
    }
    STATE.with(|s| *s.borrow_mut() = Some(app));
    SetTimer(hwnd, TICK, 100, None);
    let mut m: MSG = zeroed();
    while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
        let dialog = STATE.with(|s| {
            s.borrow().as_ref().and_then(|app| {
                app.panel
                    .as_ref()
                    .map(|p| p.hwnd)
                    .or_else(|| app.workspace.as_ref().map(|p| p.hwnd))
            })
        });
        if dialog.is_some_and(|h| IsDialogMessageW(h, &m) != 0) {
            continue;
        }
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    WINDOW.store(0, Relaxed);
    PostThreadMessageW(key_tid, WM_QUIT, 0, 0);
    let _ = key_thread.join();
    STATE.with(|s| {
        if let Some(app) = s.borrow_mut().take() {
            app.tray(hwnd, NIM_DELETE);
        }
    });
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if ducking::maybe_worker(&args) {
        return;
    }
    if args.get(1).is_some_and(|v| v == "--transcribe") {
        if args.len() != 5 {
            std::process::exit(2);
        }
        let input = PathBuf::from(&args[2]);
        let output = PathBuf::from(&args[3]);
        let lang = args[4].to_string_lossy();
        if !LANGS.contains(&lang.as_ref()) {
            std::process::exit(2);
        }
        let start = Instant::now();
        let result = speech::model().and_then(|m| {
            let loaded_ms = start.elapsed().as_millis();
            let (audio, rate) = speech::wav(&input)?;
            let now = Instant::now();
            let text = speech::recognize(&m, &audio, rate, &lang);
            Ok(format!(
                "languages={:?}\nload_ms={loaded_ms}\nrecognition_ms={}\n{text}\n",
                m.langs(),
                now.elapsed().as_millis()
            ))
        });
        match result {
            Ok(report) => {
                if fs::write(output, report).is_err() {
                    std::process::exit(1);
                }
            }
            Err(e) => {
                let _ = fs::write(output, format!("error={e}"));
                std::process::exit(1);
            }
        }
        return;
    }
    unsafe {
        if let Err(e) = tray_main() {
            MessageBoxW(
                null_mut(),
                wide(&e).as_ptr(),
                wide("TinyASR").as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_mapping() {
        assert_eq!(
            mouse_press(WM_MBUTTONDOWN, 0),
            Some((u32::from(VK_MBUTTON), true))
        );
        assert_eq!(
            mouse_press(WM_MBUTTONUP, 0),
            Some((u32::from(VK_MBUTTON), false))
        );
        assert_eq!(
            mouse_press(WM_XBUTTONDOWN, 1 << 16),
            Some((u32::from(VK_XBUTTON1), true))
        );
        assert_eq!(
            mouse_press(WM_XBUTTONUP, 2 << 16),
            Some((u32::from(VK_XBUTTON2), false))
        );
        assert_eq!(mouse_press(WM_LBUTTONDOWN, 0), None);
        assert_eq!(mouse_press(WM_RBUTTONDOWN, 0), None);
        assert_eq!(mouse_press(WM_MOUSEWHEEL, 120 << 16), None);
    }
    #[test]
    fn sound_selection_round_trips_without_changing_mute() {
        let mut path = std::env::temp_dir();
        path.push(format!("tinyasr-sound-test-{}.ini", std::process::id()));
        for n in 1..=4 {
            let cfg = Config::parse(&format!("hotkey_vk=162\nsound=false\nsound_choice={n}"));
            assert_eq!(cfg.sound_choice, n - 1);
            assert!(!cfg.sound);
            cfg.save(&path).unwrap();
            let saved = fs::read_to_string(&path).unwrap();
            assert_eq!(Config::parse(&saved), cfg);
            assert!(!cfg.autostart_initialized);
            let initialized = Config {
                autostart_initialized: true,
                ..cfg
            };
            initialized.save(&path).unwrap();
            assert_eq!(
                Config::parse(&fs::read_to_string(&path).unwrap()),
                initialized
            );
        }
        fs::remove_file(path).unwrap();
        for n in ["0", "5", "-1", "bad", ""] {
            assert_eq!(Config::parse(&format!("sound_choice={n}")).sound_choice, 0);
        }
        assert_eq!(Config::parse("sound=true").sound_choice, 0);
    }

    #[test]
    fn ducking_is_on_by_default_and_honors_explicit_off() {
        assert!(Config::default().ducking);
        assert!(!Config::parse("ducking=false").ducking);
        assert!(Config::parse("ducking=1").ducking);
        assert!(Config::parse("ducking=true").ducking);
    }

    #[test]
    fn interface_language_is_independent_and_persists() {
        assert_eq!(Config::parse("language=en").ui, UiLanguage::Russian);
        assert_eq!(Config::parse("ui_language=uk").ui, UiLanguage::Russian);
        let cfg = Config::parse("language=uk\nui_language=en\nhotkey_vk=119\nducking=false\nmicrophone=USB Headset\nlearning=true\nsetup_seen=true");
        assert_eq!(cfg.microphone, "USB Headset");
        assert!(cfg.learning && cfg.setup_seen);
        assert!(!Config::parse("language=en").learning);
        assert_eq!(cfg.ui, UiLanguage::English);
        assert_eq!(cfg.lang, "uk");
        let path = std::env::temp_dir().join(format!("tinyasr-ui-test-{}.ini", std::process::id()));
        cfg.save(&path).unwrap();
        assert_eq!(Config::parse(&fs::read_to_string(&path).unwrap()), cfg);
        fs::remove_file(path).unwrap();
        assert_eq!(key_name(u32::from(VK_LCONTROL), cfg.ui), "Left Ctrl");
    }

    #[test]
    fn win32_interface_language_menu_has_both_options_and_correct_selection() {
        unsafe {
            for (ui, expected_title, checked) in [
                (UiLanguage::Russian, "Язык интерфейса", 30),
                (UiLanguage::English, "Interface language", 31),
            ] {
                let menu = CreatePopupMenu();
                assert!(!menu.is_null());
                append_ui_language_menu(menu, ui);
                let mut label = [0u16; 64];
                let len = GetMenuStringW(
                    menu,
                    0,
                    label.as_mut_ptr(),
                    label.len() as i32,
                    MF_BYPOSITION,
                );
                assert_eq!(
                    String::from_utf16_lossy(&label[..len as usize]),
                    expected_title
                );
                let submenu = GetSubMenu(menu, 0);
                assert!(!submenu.is_null());
                assert_eq!(GetMenuItemCount(submenu), 2);
                assert_ne!(GetMenuState(submenu, checked, MF_BYCOMMAND) & MF_CHECKED, 0);
                assert_eq!(
                    GetMenuState(submenu, 61 - checked, MF_BYCOMMAND) & MF_CHECKED,
                    0
                );
                DestroyMenu(menu);
            }
        }
    }

    #[test]
    fn validates_config() {
        for button in [VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2] {
            assert!(valid_key(button.into()));
            assert_eq!(
                Config::parse(&format!("hotkey_vk={button}")).key,
                u32::from(button)
            );
        }
        assert!(!valid_key(u32::from(VK_LBUTTON)));
        assert!(!valid_key(u32::from(VK_RBUTTON)));
        assert!(valid_key(u32::from(VK_F1)));
        assert!(valid_key(u32::from(VK_F24)));
        assert!(valid_key(0x41));
        assert!(valid_key(u32::from(VK_SPACE)));
        assert_eq!(Config::default().key, u32::from(VK_LCONTROL));
        assert!(pass_through_modifier(u32::from(VK_LMENU)));
        assert!(pass_through_modifier(u32::from(VK_LCONTROL)));
        assert!(!pass_through_modifier(u32::from(VK_F9)));
        for denied in [VK_ESCAPE, VK_RMENU, VK_LWIN, VK_RWIN, VK_PACKET, VK_CONTROL] {
            assert!(!valid_key(denied.into()));
            let config = Config::parse(&format!("hotkey_vk={denied}"));
            assert_eq!(config.key, DEFAULT_KEY);
        }
        let c = Config::parse("hotkey_vk=119\nlanguage=uk\nsound=false");
        assert_eq!(
            c,
            Config {
                key: 119,
                lang: "uk".into(),
                ui: UiLanguage::Russian,
                sound: false,
                sound_choice: 0,
                autostart_initialized: false,
                ducking: true,
                loopback: false,
                loopback_balance: 50,
                ..Config::default()
            }
        );
        assert_eq!(
            Config::parse("hotkey_vk=27\nlanguage=xx\nsound=oops"),
            Config::default()
        );
    }
}
