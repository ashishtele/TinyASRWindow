use crate::{
    conversation::{self, Export, Request, Update},
    grounding::{Catalog, Evidence, Kind},
    panels::Dialog,
    private_audio::{Control, Source},
    review::{timestamp, Decision, Line, Review, DEMO},
    speech::Mode,
    wide, App, Job, UiLanguage, KEY,
};
use std::{
    cell::Cell,
    ffi::OsString,
    mem::size_of,
    ops::Deref,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::null,
    sync::{atomic::Ordering::Relaxed, mpsc, Arc},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{
            Dialogs::*, EM_REPLACESEL, EM_SCROLLCARET, EM_SETLIMITTEXT, EM_SETREADONLY, EM_SETSEL,
        },
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        Shell::NIM_MODIFY,
        WindowsAndMessaging::*,
    },
};

pub const ACTION: u32 = WM_APP + 9;
const SEARCH: i32 = 104;
const MATCHES: i32 = 105;
const SHORTLIST: i32 = 109;
const SOURCE: i32 = 111;
const CONSENT: i32 = 115;
const START: i32 = 116;
const LIVE: i32 = 202;
const PAUSE: i32 = 204;
const MARK: i32 = 205;
const STOP: i32 = 206;
const FILTER: i32 = 301;
const LINES: i32 = 302;
const MENTION: i32 = 307;
const OPTIONS: i32 = 308;
const ACCEPT: i32 = 309;
const KEEP: i32 = 310;
const PREVIEW: i32 = 312;
const EDIT: i32 = 313;
const REDACT: i32 = 314;
const RESET: i32 = 315;
const CONFIRM: i32 = 316;
const SAVE: i32 = 317;
const LOOKUP: i32 = 318;
const NEXT_FLAG: i32 = 350;
const ACK: i32 = 351;
const INCLUDE: i32 = 352;
const REPORT: i32 = 353;
const REPORT_TEXT: i32 = 400;
const BACK: i32 = 401;
const APPROVE: i32 = 402;
const SAVE_REPORT: i32 = 403;

// Keep each audio route paired with its label and consent notice.
const SOURCES: [(Option<Mode>, u32, u32); 6] = [
    (Some(Mode::MicOnly), 320, 330),
    (Some(Mode::TeamsOnly), 324, 348),
    (Some(Mode::TeamsWithMic), 325, 349),
    (Some(Mode::LoopbackOnly), 322, 332),
    (Some(Mode::Mixed), 321, 331),
    (None, 323, 333),
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Prepare,
    Loading,
    Starting,
    Live,
    Changing,
    Paused,
    Stopping,
    Discarding,
    Review,
    Report,
}

#[derive(Default)]
pub struct Workspace {
    dialog: Dialog,
    phase: Phase,
    directory: Option<Arc<Catalog>>,
    matches: Vec<usize>,
    selected: Vec<usize>,
    control: Option<mpsc::Sender<Control>>,
    imported: bool,
    clock: Option<Instant>,
    elapsed: Duration,
    displayed: Cell<Option<(u64, usize)>>,
    pending: usize,
    flags: usize,
    bookmarks: usize,
    review: Review,
    visible: Vec<usize>,
    current: Option<usize>,
    editing: bool,
    saved: bool,
    report_saved: bool,
}

impl Deref for Workspace {
    type Target = Dialog;
    fn deref(&self) -> &Dialog {
        &self.dialog
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.cancel();
    }
}

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    let command = match msg {
        WM_INITDIALOG => return 1,
        WM_CTLCOLORDLG => return GetStockObject(WHITE_BRUSH) as isize,
        WM_CTLCOLORSTATIC => {
            let dc = w as HDC;
            let color = match GetDlgCtrlID(l as HWND) {
                10 | 11 | 100 | 200 | 201 | 305 | 311 => 0x00685905,
                13 => 0x00645443,
                _ => 0x00382b1a,
            };
            SetTextColor(dc, color);
            SetBkColor(dc, 0xffffff);
            return GetStockObject(WHITE_BRUSH) as isize;
        }
        WM_CLOSE => IDCANCEL as usize,
        WM_COMMAND => {
            let id = (w & 0xffff) as i32;
            let notify = (w >> 16) as u32;
            match (id, notify) {
                (SEARCH | FILTER | LOOKUP, EN_CHANGE)
                | (SOURCE | MENTION | OPTIONS, CBN_SELCHANGE)
                | (LINES, LBN_SELCHANGE)
                | (MATCHES | SHORTLIST, LBN_DBLCLK)
                | (
                    IDCANCEL | 101 | 102 | 106 | 107 | CONSENT | START | PAUSE | MARK | STOP | 303
                    | 304 | ACCEPT | KEEP | EDIT | REDACT | RESET | CONFIRM | SAVE | NEXT_FLAG
                    | ACK | INCLUDE | REPORT | BACK | APPROVE | SAVE_REPORT,
                    0,
                ) => id as usize,
                _ => return 0,
            }
        }
        _ => return 0,
    };
    PostMessageW(GetWindow(hwnd, GW_OWNER), ACTION, command, hwnd as isize);
    1
}

unsafe fn pick_file(owner: HWND, directory: bool) -> Result<Option<PathBuf>, String> {
    let filter = wide(if directory {
        "CSV / SQLite\0*.csv;*.db;*.sqlite;*.sqlite3\0CSV (*.csv)\0*.csv\0SQLite\0*.db;*.sqlite;*.sqlite3\0"
    } else {
        "WAV (*.wav)\0*.wav\0"
    });
    let mut path = vec![0u16; 32768];
    let mut options = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_DONTADDTORECENT,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut options) == 0 {
        let error = CommDlgExtendedError();
        return if error == 0 {
            Ok(None)
        } else {
            Err(format!("Windows file dialog: {error}"))
        };
    }
    let end = path.iter().position(|&v| v == 0).unwrap_or(path.len());
    Ok(Some(OsString::from_wide(&path[..end]).into()))
}

impl Workspace {
    unsafe fn new(
        owner: HWND,
        ui: UiLanguage,
        lang: &str,
        microphone: &str,
    ) -> Result<Self, String> {
        let mut this = Self::default();
        this.dialog = Dialog::new(owner, 204, Some(dialog), ui)?;
        let hwnd = this.hwnd;
        SetWindowTextW(hwnd, wide(&this.string(347)).as_ptr());
        let mut font = LOGFONTW::default();
        let base = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
        let bytes = size_of::<LOGFONTW>() as i32;
        if GetObjectW(base, bytes, (&raw mut font).cast()) != 0 {
            font.lfHeight = font.lfHeight * 3 / 2;
            font.lfWeight = FW_SEMIBOLD as i32;
            this.dialog.title_font = CreateFontIndirectW(&font);
            if !this.title_font.is_null() {
                this.send(10, WM_SETFONT, this.title_font as usize, 1);
            }
        }
        this.labels(
            0,
            &[
                10,
                11,
                12,
                13,
                100,
                101,
                102,
                103,
                106,
                107,
                108,
                110,
                112,
                CONSENT,
                MARK,
                STOP,
                300,
                303,
                304,
                ACCEPT,
                KEEP,
                311,
                EDIT,
                RESET,
                CONFIRM,
                SAVE,
                NEXT_FLAG,
                ACK,
                INCLUDE,
                REPORT,
                BACK,
                APPROVE,
                SAVE_REPORT,
            ],
        );
        for (_, id, _) in SOURCES {
            this.add(SOURCE, &this.string(id));
        }
        this.select(SOURCE, Some(0));
        let mic = if microphone.is_empty() {
            &this.string(343)
        } else {
            microphone
        };
        this.set(113, &format!("{}   /   {mic}", lang.to_uppercase()));
        this.send(LIVE, EM_SETLIMITTEXT, 4_000_000, 0);
        this.send(PREVIEW, EM_SETLIMITTEXT, 32000, 0);
        this.send(OPTIONS, CB_SETDROPPEDWIDTH, 550, 0);
        this.page(1);
        this.source_info();
        this.search();
        Ok(this)
    }

    fn cancel(&mut self) {
        if let Some(tx) = self.control.take() {
            let _ = tx.send(Control::Cancel);
        }
    }

    unsafe fn read(&self, id: i32) -> String {
        let h = GetDlgItem(self.hwnd, id);
        let len = GetWindowTextLengthW(h);
        let mut buffer = vec![0; len as usize + 1];
        let n = GetWindowTextW(h, buffer.as_mut_ptr(), len + 1);
        String::from_utf16_lossy(&buffer[..n as usize])
    }

    unsafe fn visible(&self, id: i32, show: bool) {
        let mode = if show { SW_SHOWNA } else { SW_HIDE };
        ShowWindow(GetDlgItem(self.hwnd, id), mode);
    }

    unsafe fn page(&self, page: i32) {
        for id in (100..=116)
            .chain(200..=206)
            .chain(300..=317)
            .chain(NEXT_FLAG..=REPORT)
            .chain(REPORT_TEXT..=SAVE_REPORT)
        {
            self.visible(id, page == id / 100);
        }
        self.visible(13, page == 1);
        self.labels(0, &[IDCANCEL]);
    }

    unsafe fn clear(&self, id: i32) {
        let msg = list_msg(id, CB_RESETCONTENT, LB_RESETCONTENT);
        self.send(id, msg, 0, 0);
    }

    unsafe fn add(&self, id: i32, text: &str) {
        let msg = list_msg(id, CB_ADDSTRING, LB_ADDSTRING);
        self.send(id, msg, 0, wide(text).as_ptr() as isize);
    }

    unsafe fn selected_index(&self, id: i32) -> Option<usize> {
        let msg = list_msg(id, CB_GETCURSEL, LB_GETCURSEL);
        self.send(id, msg, 0, 0).try_into().ok()
    }

    unsafe fn select(&self, id: i32, index: Option<usize>) {
        let msg = list_msg(id, CB_SETCURSEL, LB_SETCURSEL);
        self.send(id, msg, index.unwrap_or(usize::MAX), 0);
    }

    unsafe fn selected<'a, T>(&self, id: i32, items: &'a [T]) -> Option<&'a T> {
        items.get(self.selected_index(id)?)
    }

    unsafe fn source_info(&self) {
        let Some(&(mode, _, id)) = self.selected(SOURCE, &SOURCES) else {
            self.enable(START, false);
            self.set(114, &self.string(337));
            return;
        };
        let notice = self.string(id);
        self.set(114, &format!("{notice}\r\n{}", self.string(334)));
        self.set(START, &self.string(if mode.is_none() { 336 } else { 335 }));
        self.enable(START, self.phase == Phase::Prepare && self.checked(CONSENT));
    }

    fn label(&self, catalog: &Catalog, id: usize) -> String {
        let entry = &catalog.entries[id];
        let kind = match entry.kind {
            Kind::Drug => self.ui.choose("Препарат", "Drug"),
            Kind::Physician => self.ui.choose("Врач", "HCP"),
        };
        format!("{kind}   /   {}", entry.name)
    }

    unsafe fn search(&mut self) {
        let (field, list) = if self.editing {
            (LOOKUP, OPTIONS)
        } else {
            for id in [SEARCH, 106, 107] {
                self.enable(id, self.directory.is_some() && self.phase == Phase::Prepare);
            }
            self.clear(SHORTLIST);
            (SEARCH, MATCHES)
        };
        self.clear(list);
        self.matches.clear();
        let Some(catalog) = &self.directory else {
            return;
        };
        let query = self.read(field);
        if self.editing && query.is_empty() {
            self.matches.extend_from_slice(&self.selected);
        }
        for kind in [Kind::Physician, Kind::Drug] {
            for id in catalog.search(query.trim(), kind, 40) {
                if (self.editing && !query.is_empty()) || !self.selected.contains(&id) {
                    self.matches.push(id);
                }
            }
        }
        for &id in &self.matches {
            self.add(list, &self.label(catalog, id));
        }
        self.select(list, Some(0));
        if self.editing {
            self.enable(ACCEPT, !self.matches.is_empty());
        } else {
            for &id in &self.selected {
                self.add(SHORTLIST, &self.label(catalog, id));
            }
            self.select(SHORTLIST, self.selected.len().checked_sub(1));
        }
    }
}

fn list_msg(id: i32, combo: u32, list: u32) -> u32 {
    match id {
        SOURCE | MENTION | OPTIONS => combo,
        _ => list,
    }
}

fn row(line: &Line, text: &str) -> String {
    let mark = if line.marked { '*' } else { ' ' };
    let state = match () {
        _ if line.redacted => "[-]",
        _ if line.needs_review() => "[!]",
        _ if line.pending() > 0 => "[?]",
        _ if !line.checks.is_empty() || line.edited.is_some() => "[+]",
        _ => "   ",
    };
    let time = timestamp(line.millis);
    format!("{mark}{state} {time} {}  {text:.100}", line.source)
}

impl App {
    pub unsafe fn open_workspace(&mut self, hwnd: HWND) {
        let lang = &self.cfg.lang;
        match Workspace::new(hwnd, self.cfg.ui, lang, &self.cfg.microphone) {
            Ok(workspace) => {
                self.mod_pending = None;
                self.continuation = None;
                KEY.store(0, Relaxed);
                workspace.show();
                SetFocus(GetDlgItem(workspace.hwnd, 101));
                self.workspace = Some(workspace);
                self.tray(hwnd, NIM_MODIFY);
            }
            Err(e) => self.note(hwnd, &e),
        }
    }

    unsafe fn drop_workspace(&mut self, hwnd: HWND) {
        self.workspace = None;
        KEY.store(self.cfg.key, Relaxed);
        self.tray(hwnd, NIM_MODIFY);
    }

    pub unsafe fn close_workspace(&mut self, hwnd: HWND) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        if work.phase == Phase::Discarding {
            return;
        }
        if !work.saved && (work.control.is_some() || !work.review.lines.is_empty()) {
            let flags = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
            if work.message(&work.string(338), flags) != IDYES {
                return;
            }
        }
        if work.control.is_some() || work.phase == Phase::Loading {
            work.cancel();
            work.phase = Phase::Discarding;
            work.set(LIVE, "");
            work.review = Review::default();
            work.set(11, work.ui.choose("ЗАВЕРШЕНИЕ", "DISCARDING"));
            EnableWindow(work.hwnd, 0);
        } else {
            self.drop_workspace(hwnd);
        }
    }

    pub unsafe fn workspace_action(&mut self, hwnd: HWND, w: WPARAM, sender: HWND) {
        if self.workspace.as_ref().map(|w| w.hwnd) != Some(sender) {
            return;
        }
        let id = w as i32;
        if id == IDCANCEL {
            self.close_workspace(hwnd);
            return;
        }
        let Some(mut work) = self.workspace.take() else {
            return;
        };
        let old = work.phase;
        let result = match work.phase {
            Phase::Prepare => work.prepare(id, self),
            Phase::Live | Phase::Paused => work.live(id),
            Phase::Review => work.review_action(id),
            Phase::Report => work.report_action(id),
            _ => Ok(()),
        };
        if let Err(e) = result {
            work.alert(&e);
        }
        let changed = old != work.phase;
        self.workspace = Some(work);
        if changed {
            self.tray(hwnd, NIM_MODIFY);
        }
    }

    pub unsafe fn private_update(&mut self, hwnd: HWND, update: Update) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        let before = work.phase;
        if work.update(update) {
            self.drop_workspace(hwnd);
        } else if work.phase != before {
            self.tray(hwnd, NIM_MODIFY);
        }
    }
}

impl Workspace {
    unsafe fn demo(&mut self) -> Result<(), String> {
        let catalog = Catalog::parse(DEMO)?;
        self.selected.clear();
        self.matches.clear();
        self.clear(MATCHES);
        self.clear(SHORTLIST);
        self.set(SEARCH, "");
        self.review.demo = true;
        for (ms, source, text) in [
            (1300, "Mic", "Hello, Dr. Mairo Landel."),
            (3500, "Playback", "Could we go over Valenix and ori vanta?"),
            (7800, "Mic", "I will follow up on Friday."),
            (
                10400,
                "Playback",
                "The patient reported dizziness after the first dose.",
            ),
            (14200, "Playback", "Prior authorization is still pending."),
        ] {
            self.review
                .lines
                .push(Line::new(ms, source, text.into(), Some(&catalog), &[]));
        }
        self.review.lines[2].marked = true;
        self.directory = Some(Arc::new(catalog));
        self.show_review();
        Ok(())
    }

    unsafe fn show_review(&mut self) {
        self.review.lines.sort_by_key(|line| line.millis);
        self.set(LIVE, "");
        self.pending = self.review.pending();
        self.flags = self
            .review
            .lines
            .iter()
            .filter(|l| l.needs_review())
            .count();
        self.bookmarks = self.review.lines.iter().filter(|l| l.marked).count();
        self.current = self
            .review
            .lines
            .iter()
            .position(|l| l.pending() > 0 || l.needs_review());
        self.review_page();
        self.refresh_lines();
    }

    unsafe fn review_page(&mut self) {
        self.phase = Phase::Review;
        self.page(3);
        let ui = self.ui;
        self.set(
            10,
            if self.review.demo {
                ui.choose("Демо · вымышленные данные", "Review · fictional demo")
            } else if self.review.incomplete {
                ui.choose("Неполная расшифровка", "Review · incomplete capture")
            } else {
                ui.choose("Проверка расшифровки", "Review conversation")
            },
        );
        self.review_status();
        SetFocus(GetDlgItem(self.hwnd, LINES));
    }

    unsafe fn preview_report(&mut self) -> Result<(), String> {
        let ui = self.ui;
        let text = self
            .review
            .report(self.directory.as_deref())
            .map_err(|e| e.to_string())?;
        self.set(REPORT_TEXT, &text);
        if self.read(REPORT_TEXT) != text {
            self.set(REPORT_TEXT, "");
            return Err(ui
                .choose(
                    "Не удалось показать весь отчёт.",
                    "Cannot display the complete report.",
                )
                .into());
        }
        self.phase = Phase::Report;
        self.page(4);
        self.set(10, ui.choose("Отчёт о беседе", "Call report preview"));
        self.set(11, ui.choose("04   /   ОТЧЁТ", "04   /   REPORT"));
        self.set(12, ui.choose(
            "Только выбранные фразы. Отчёт не заменяет сообщение о нежелательных явлениях.",
            "Selected lines only. This report does not replace safety reporting. Saving it does not save the transcript.",
        ));
        self.send(APPROVE, BM_SETCHECK, 0, 0);
        self.enable(APPROVE, !self.report_saved);
        self.enable(SAVE_REPORT, false);
        SetFocus(GetDlgItem(self.hwnd, REPORT_TEXT));
        self.send(REPORT_TEXT, EM_SETSEL, 0, 0);
        Ok(())
    }

    unsafe fn report_action(&mut self, id: i32) -> Result<(), String> {
        let ui = self.ui;
        match id {
            BACK => {
                self.set(REPORT_TEXT, "");
                self.review_page();
                self.detail();
            }
            APPROVE => self.enable(SAVE_REPORT, !self.report_saved && self.checked(APPROVE)),
            SAVE_REPORT if !self.report_saved && self.checked(APPROVE) => {
                let text = self.read(REPORT_TEXT);
                let path = conversation::save(
                    &self.review,
                    self.directory.as_deref(),
                    Export::Report(&text),
                )
                .map_err(|e| e.to_string())?;
                self.report_saved = true;
                self.enable(APPROVE, false);
                self.enable(SAVE_REPORT, false);
                let title = ui.choose("Отчёт сохранён:", "Report saved:");
                self.message(&format!("{title}\n{}", path.display()), MB_OK);
            }
            _ => {}
        }
        Ok(())
    }

    unsafe fn refresh_lines(&mut self) {
        let filter = self.read(FILTER).trim().to_lowercase();
        self.send(LINES, WM_SETREDRAW, 0, 0);
        self.clear(LINES);
        self.visible.clear();
        for (i, line) in self.review.lines.iter().enumerate() {
            let text = line.rendered(self.directory.as_deref());
            if !filter.is_empty() && !text.to_lowercase().contains(&filter) {
                continue;
            }
            self.add(LINES, &row(line, &text));
            self.visible.push(i);
        }
        self.send(LINES, WM_SETREDRAW, 1, 0);
        InvalidateRect(GetDlgItem(self.hwnd, LINES), null(), 1);
        let index = self
            .current
            .and_then(|i| self.visible.binary_search(&i).ok());
        self.select(LINES, index.or(Some(0)));
        self.detail();
    }

    unsafe fn review_status(&self) {
        let left = self.ui.choose("не проверено", "checks left");
        let status = if self.flags == 0 {
            format!("03   /   {} {left}", self.pending)
        } else {
            let names = self.ui.choose("имён", "names");
            let flags = self.ui.choose("меток", "flags");
            format!(
                "03   /   {} {names}   /   {} {flags}",
                self.pending, self.flags
            )
        };
        self.set(11, &status);
        self.enable(303, self.pending > 0);
        self.enable(304, self.bookmarks > 0);
        self.enable(NEXT_FLAG, self.flags > 0);
        let ready = self.pending == 0 && self.flags == 0;
        self.enable(CONFIRM, ready && !self.saved);
        self.enable(SAVE, ready && !self.saved && self.review.confirmed);
        self.enable(REPORT, ready);
    }

    unsafe fn next(&mut self, id: i32) {
        let start = self.current.map_or(0, |i| i + 1);
        let n = self.review.lines.len();
        if let Some(i) = (start..start + n).map(|v| v % n).find(|&i| {
            let line = &self.review.lines[i];
            match id {
                303 => line.pending() > 0,
                NEXT_FLAG => line.needs_review(),
                _ => line.marked,
            }
        }) {
            if self.read(FILTER).is_empty() {
                self.select(LINES, Some(i));
                self.detail();
            } else {
                self.current = Some(i);
                self.set(FILTER, "");
                self.refresh_lines();
            }
        }
    }

    unsafe fn detail(&mut self) {
        let ui = self.ui;
        self.current = self.selected(LINES, &self.visible).copied();
        let line = self.current.map(|i| &self.review.lines[i]);
        self.clear(MENTION);
        let redacted = line.is_some_and(|l| l.redacted);
        if let Some(l) = line.filter(|l| l.has_flags()) {
            let state = if l.flags_reviewed {
                ui.choose("Проверено", "Reviewed")
            } else {
                ui.choose("Проверьте", "Check this line")
            };
            self.set(12, &format!("{state}: {}", l.labels(ui, true)));
        } else {
            self.labels(700, &[12]);
        }
        self.enable(
            ACK,
            !self.saved && line.is_some_and(|l| l.needs_review() && l.pending() == 0),
        );
        self.enable(INCLUDE, line.is_some_and(Line::report_allowed));
        self.send(
            INCLUDE,
            BM_SETCHECK,
            usize::from(line.is_some_and(Line::included)),
            0,
        );
        if line.is_some_and(|l| !l.report_allowed() && !l.redacted) {
            self.set(
                INCLUDE,
                ui.choose("Личные данные: скрыто", "Personal details: excluded"),
            );
        } else {
            self.labels(0, &[INCLUDE]);
        }
        let redact = ui.choose("Скрыть", "Redact line");
        let undo = ui.choose("Вернуть", "Unredact");
        self.set(REDACT, if redacted { undo } else { redact });
        self.enable(
            EDIT,
            !self.saved && !redacted && line.is_some_and(|l| l.pending() == 0),
        );
        self.enable(REDACT, !self.saved && line.is_some());
        self.enable(RESET, !self.saved && line.is_some());
        if let Some(line) = line {
            let time = timestamp(line.millis);
            let label = ui.choose("Распознано", "Original recognition");
            let source = line.source;
            self.set(305, &format!("{time}    /    {source}    /    {label}"));
            self.set(
                306,
                if redacted {
                    "[redacted]"
                } else {
                    &line.original
                },
            );
            self.set(PREVIEW, &line.rendered(self.directory.as_deref()));
            if !line.redacted && line.edited.is_none() {
                for check in &line.checks {
                    let state = match check.decision {
                        Decision::Original => ui.choose("Оставлено", "Kept"),
                        Decision::Use(_) => ui.choose("Принято", "Applied"),
                        Decision::Pending if check.candidates.len() > 1 => {
                            ui.choose("Несколько вариантов", "Ambiguous")
                        }
                        Decision::Pending => match check.evidence {
                            Evidence::Alias => ui.choose("Вариант из справочника", "Listed alias"),
                            Evidence::Spelling(_) => {
                                ui.choose("Похожее написание", "Similar spelling")
                            }
                            Evidence::Phonetic(_) => {
                                ui.choose("Похожее звучание", "Sounds similar")
                            }
                        },
                    };
                    let name = &line.original[check.span.clone()];
                    self.add(MENTION, &format!("{state}   /   {name}"));
                }
                let pending = line
                    .checks
                    .iter()
                    .position(|c| c.decision == Decision::Pending);
                self.select(MENTION, pending.or(Some(0)));
            }
        } else {
            self.set(305, ui.choose("Нет совпадений", "No matching lines"));
            self.set(306, "");
            self.set(PREVIEW, "");
        }
        self.candidates();
    }

    unsafe fn candidates(&self) {
        self.clear(OPTIONS);
        let check = self
            .current
            .and_then(|i| self.selected(MENTION, &self.review.lines[i].checks));
        if let (Some(check), Some(catalog)) = (check, &self.directory) {
            for &id in &check.candidates {
                let focus = if self.selected.contains(&id) {
                    " *"
                } else {
                    ""
                };
                self.add(OPTIONS, &format!("{}{focus}", self.label(catalog, id)));
            }
            let choice = match check.decision {
                Decision::Use(id) => check.candidates.iter().position(|n| *n == id),
                _ if check.candidates.len() == 1 => Some(0),
                _ => None,
            };
            self.select(OPTIONS, choice);
        } else {
            self.add(MENTION, &self.string(340));
            self.select(MENTION, Some(0));
        }
        for id in [MENTION, OPTIONS, KEEP] {
            self.enable(id, !self.saved && check.is_some());
        }
        self.enable(
            ACCEPT,
            !self.saved && self.selected_index(OPTIONS).is_some(),
        );
    }

    unsafe fn edit_mode(&mut self, enabled: bool) {
        self.editing = enabled;
        self.visible(REPORT, !enabled);
        self.visible(13, enabled && self.directory.is_some());
        self.send(PREVIEW, EM_SETREADONLY, (!enabled) as usize, 0);
        for id in [
            FILTER, LINES, 303, 304, MENTION, OPTIONS, ACCEPT, KEEP, REDACT, CONFIRM, SAVE,
            NEXT_FLAG, ACK, INCLUDE, REPORT,
        ] {
            self.enable(id, !enabled);
        }
        if self.directory.is_some() {
            self.visible(MENTION, !enabled);
            self.visible(LOOKUP, enabled);
            if enabled {
                self.labels(800, &[13]);
                self.labels(300, &[ACCEPT]);
                self.set(LOOKUP, "");
                self.enable(OPTIONS, true);
                self.search();
            } else {
                self.labels(700, &[13]);
            }
        }
        if enabled {
            self.labels(300, &[EDIT, RESET]);
            SetFocus(GetDlgItem(self.hwnd, PREVIEW));
        } else {
            self.labels(0, &[EDIT, RESET, ACCEPT]);
        }
    }

    unsafe fn review_action(&mut self, id: i32) -> Result<(), String> {
        let ui = self.ui;
        if self.editing && !matches!(id, EDIT | RESET | LOOKUP | ACCEPT | OPTIONS) {
            return Ok(());
        }
        match id {
            LOOKUP if self.editing => self.search(),
            ACCEPT if self.editing => {
                let index = self.selected(OPTIONS, &self.matches);
                if let (Some(catalog), Some(&i)) = (&self.directory, index) {
                    let name = wide(&catalog.entries[i].name);
                    self.send(PREVIEW, EM_REPLACESEL, 1, name.as_ptr() as isize);
                    SetFocus(GetDlgItem(self.hwnd, PREVIEW));
                }
            }
            FILTER => self.refresh_lines(),
            LINES => self.detail(),
            303 | 304 | NEXT_FLAG => self.next(id),
            MENTION => self.candidates(),
            OPTIONS => self.enable(
                ACCEPT,
                !self.saved && self.selected_index(OPTIONS).is_some(),
            ),
            CONFIRM if !self.saved => {
                self.review.confirmed = self.checked(CONFIRM) && self.review.ready();
                self.review_status();
            }
            SAVE if !self.saved && self.review.can_save() && self.checked(CONFIRM) => {
                let path =
                    conversation::save(&self.review, self.directory.as_deref(), Export::Transcript)
                        .map_err(|e| e.to_string())?;
                self.saved = true;
                self.detail();
                self.review_status();
                let title = ui.choose("Текст сохранён:", "Reviewed text saved:");
                self.message(&format!("{title}\n{}", path.display()), MB_OK);
            }
            INCLUDE => {
                if let Some(i) = self
                    .current
                    .filter(|&i| self.review.lines[i].report_allowed())
                {
                    self.review.lines[i].include = Some(self.checked(INCLUDE));
                    self.report_saved = false;
                }
            }
            REPORT => self.preview_report()?,
            ACCEPT | KEEP | EDIT | REDACT | RESET | ACK if !self.saved => {
                let Some(i) = self.current else { return Ok(()) };
                let line = &self.review.lines[i];
                let pending = line.pending();
                let flagged = usize::from(line.needs_review());
                match id {
                    ACK if pending == 0 && line.needs_review() => {
                        self.review.lines[i].flags_reviewed = true
                    }
                    ACCEPT | KEEP if !line.redacted && line.edited.is_none() => {
                        let Some(j) = self
                            .selected_index(MENTION)
                            .filter(|&j| j < line.checks.len())
                        else {
                            return Ok(());
                        };
                        let choice = if id == KEEP {
                            Decision::Original
                        } else {
                            let choices = &line.checks[j].candidates;
                            let Some(&candidate) = self.selected(OPTIONS, choices) else {
                                return Ok(());
                            };
                            Decision::Use(candidate)
                        };
                        self.review.lines[i].checks[j].decision = choice;
                    }
                    REDACT => self.review.lines[i].redacted = !line.redacted,
                    EDIT if pending == 0 && !line.redacted => {
                        if !self.editing {
                            self.edit_mode(true);
                            return Ok(());
                        }
                        let text = self.read(PREVIEW);
                        if text.trim().is_empty() || text.contains(['\r', '\n']) {
                            return Err(self.string(339));
                        }
                        self.review.lines[i].edited = Some(text.trim().to_string());
                        self.edit_mode(false);
                    }
                    RESET if self.editing => self.edit_mode(false),
                    RESET => self.review.lines[i].reset(),
                    _ => return Ok(()),
                }
                if !matches!(id, ACK | RESET) {
                    self.review.lines[i].refresh(self.directory.as_deref());
                }
                self.report_saved = false;
                self.review.confirmed = false;
                self.send(CONFIRM, BM_SETCHECK, 0, 0);
                let line = &self.review.lines[i];
                self.pending = self.pending - pending + line.pending();
                self.flags = self.flags - flagged + usize::from(line.needs_review());
                if self.read(FILTER).is_empty() {
                    let text = wide(&row(line, &line.rendered(self.directory.as_deref())));
                    self.send(LINES, LB_DELETESTRING, i, 0);
                    self.send(LINES, LB_INSERTSTRING, i, text.as_ptr() as isize);
                    self.select(LINES, Some(i));
                    self.detail();
                } else {
                    self.refresh_lines();
                }
                self.review_status();
            }
            _ => {}
        }
        Ok(())
    }
}

impl Workspace {
    pub fn tray_status(&self) -> (*const u16, &'static str) {
        let ui = self.ui;
        match self.phase {
            Phase::Prepare | Phase::Loading | Phase::Review | Phase::Report => (
                IDI_APPLICATION,
                ui.choose("Беседа с врачом", "Private HCP conversation"),
            ),
            Phase::Paused => (
                IDI_INFORMATION,
                ui.choose("Пауза", "Private transcription paused"),
            ),
            _ => (
                IDI_WARNING,
                ui.choose("Расшифровка беседы", "Private transcription active"),
            ),
        }
    }

    unsafe fn prepare(&mut self, id: i32, app: &App) -> Result<(), String> {
        let ui = self.ui;
        let submit = |request| {
            app.jobs
                .try_send(Job::Private(request))
                .map_err(|_| ui.text().recognition_error.to_string())
        };
        match id {
            101 => {
                if let Some(path) = pick_file(self.hwnd, true)? {
                    submit(Request::Directory(path))?;
                    self.phase = Phase::Loading;
                    self.set(100, &self.string(341));
                    for id in [101, 102, SEARCH, 106, 107, START] {
                        self.enable(id, false);
                    }
                }
            }
            102 => self.demo()?,
            SEARCH => self.search(),
            MATCHES | 106 => {
                if let Some(&entry) = self.selected(MATCHES, &self.matches) {
                    self.selected.push(entry);
                    self.search();
                }
            }
            SHORTLIST | 107 => {
                if let Some(i) = self
                    .selected_index(SHORTLIST)
                    .filter(|&i| i < self.selected.len())
                {
                    self.selected.remove(i);
                    self.search();
                }
            }
            SOURCE => {
                self.send(CONSENT, BM_SETCHECK, 0, 0);
                self.source_info();
            }
            CONSENT => self.source_info(),
            START if self.checked(CONSENT) => {
                let source = match self.selected(SOURCE, &SOURCES) {
                    Some((Some(mode), _, _)) => Source::Live(*mode),
                    Some((None, _, _)) => {
                        let Some(path) = pick_file(self.hwnd, false)? else {
                            return Ok(());
                        };
                        Source::Wav(path)
                    }
                    _ => return Err(self.string(337)),
                };
                let (tx, control) = mpsc::channel();
                self.imported = matches!(source, Source::Wav(_));
                submit(Request::Capture {
                    source,
                    lang: app.cfg.lang.clone(),
                    microphone: app.cfg.microphone.clone(),
                    catalog: self.directory.clone(),
                    selected: self.selected.clone(),
                    control,
                })?;
                self.control = Some(tx);
                self.phase = Phase::Starting;
                self.page(2);
                self.labels(900, &[IDCANCEL, 10, 11, 12]);
                self.set(203, &self.read(114));
                self.set(PAUSE, ui.choose("Пауза", "Pause"));
                for id in [PAUSE, STOP, MARK] {
                    self.enable(id, false);
                }
                self.tick();
            }
            _ => {}
        }
        Ok(())
    }

    unsafe fn live(&mut self, id: i32) -> Result<(), String> {
        let ui = self.ui;
        let command = match id {
            MARK => {
                if let Some(line) = self.review.lines.last_mut() {
                    line.marked = !line.marked;
                    if line.marked {
                        self.bookmarks += 1;
                    } else {
                        self.bookmarks -= 1;
                    }
                    let label = ui.choose("Отметок", "Bookmarks");
                    self.set(203, &format!("{label}: {}", self.bookmarks));
                }
                return Ok(());
            }
            PAUSE if self.imported => return Ok(()),
            PAUSE if self.phase == Phase::Live => Control::Pause,
            PAUSE => Control::Resume,
            STOP => Control::Stop,
            _ => return Ok(()),
        };
        self.control
            .as_ref()
            .and_then(|c| c.send(command).ok())
            .ok_or(ui.text().recognition_error)?;
        self.enable(PAUSE, false);
        self.enable(STOP, false);
        if id == STOP {
            self.phase = Phase::Stopping;
            self.set(11, ui.choose("02   /   ЗАВЕРШЕНИЕ", "02   /   FINISHING"));
            self.enable(MARK, false);
        } else {
            self.phase = Phase::Changing;
            self.set(11, ui.choose("02   /   ПЕРЕКЛЮЧЕНИЕ", "02   /   SWITCHING"));
        }
        Ok(())
    }

    pub unsafe fn tick(&self) {
        if !matches!(self.phase, Phase::Live | Phase::Paused | Phase::Starting) {
            return;
        }
        let seconds = (self.elapsed + self.clock.map_or(Duration::ZERO, |t| t.elapsed())).as_secs();
        let count = self.review.lines.len();
        let previous = self.displayed.replace(Some((seconds, count)));
        if previous == Some((seconds, count)) {
            return;
        }
        let time = if self.imported {
            "WAV".into()
        } else {
            timestamp(seconds * 1000)
        };
        let lines = self.ui.choose("фраз", "lines");
        self.set(200, &format!("{time}   /   {count} {lines}"));
        if previous.map(|(_, n)| n) != Some(count) {
            let checks = self.ui.choose("проверок", "name checks");
            self.set(201, &format!("{} {checks}", self.pending));
        }
    }

    unsafe fn update(&mut self, update: Update) -> bool {
        if self.phase == Phase::Discarding {
            return matches!(update, Update::Finished(_) | Update::Directory(_));
        }
        let ui = self.ui;
        match update {
            Update::Directory(result) => {
                self.phase = Phase::Prepare;
                self.selected.clear();
                self.directory = None;
                self.set(SEARCH, "");
                self.send(CONSENT, BM_SETCHECK, 0, 0);
                match result {
                    Ok(catalog) => {
                        let aliases: usize = catalog.entries.iter().map(|e| e.aliases.len()).sum();
                        let count = catalog.entries.len();
                        let names = ui.choose("записей", "names");
                        let memory = ui.choose("вариантов в памяти", "aliases in memory");
                        self.set(100, &format!("{count} {names}  /  {aliases} {memory}"));
                        self.directory = Some(catalog);
                    }
                    Err(e) => {
                        self.labels(0, &[100]);
                        self.alert(&e);
                    }
                }
                self.enable(101, true);
                self.enable(102, true);
                self.source_info();
                self.search();
            }
            Update::Started | Update::Paused(_) if self.phase != Phase::Stopping => {
                let status = if matches!(update, Update::Paused(true)) {
                    if let Some(start) = self.clock.take() {
                        self.elapsed += start.elapsed();
                    }
                    self.phase = Phase::Paused;
                    self.set(PAUSE, ui.choose("Продолжить", "Resume"));
                    ui.choose("02   /   ПАУЗА", "02   /   PAUSED")
                } else {
                    self.clock = (!self.imported).then(Instant::now);
                    self.phase = Phase::Live;
                    self.set(PAUSE, ui.choose("Пауза", "Pause"));
                    ui.choose("02   /   ЗАПИСЬ", "02   /   LISTENING")
                };
                self.set(
                    11,
                    if self.imported {
                        "02   /   WAV"
                    } else {
                        status
                    },
                );
                self.enable(PAUSE, !self.imported);
                self.enable(STOP, !self.imported);
            }
            Update::Progress(p) => self.set(11, &format!("02   /   WAV   {p}%")),
            Update::Line(line) => {
                let time = timestamp(line.millis);
                let text = format!("[{time}]   {}   {}\r\n\r\n", line.source, line.original);
                let end = self.send(LIVE, WM_GETTEXTLENGTH, 0, 0);
                self.send(LIVE, EM_SETSEL, end as usize, end);
                self.send(LIVE, EM_REPLACESEL, 0, wide(&text).as_ptr() as isize);
                self.send(LIVE, EM_SCROLLCARET, 0, 0);
                self.pending += line.pending();
                self.bookmarks += usize::from(line.marked);
                self.review.lines.push(line);
                if self.review.lines.len() == 1 && self.phase != Phase::Stopping {
                    self.enable(MARK, true);
                }
            }
            Update::Finished(result) => {
                self.control = None;
                if let Err(e) = &result {
                    self.review.incomplete = true;
                    let reason = ui.choose("Расшифровка прервана.", "Transcription interrupted.");
                    self.alert(&format!("{reason} {e}"));
                }
                if self.review.lines.is_empty() {
                    if result.is_ok() {
                        self.alert(ui.text().no_speech);
                    }
                    self.phase = Phase::Prepare;
                    self.review = Review::default();
                    self.elapsed = Duration::ZERO;
                    self.clock = None;
                    self.displayed.set(None);
                    self.send(CONSENT, BM_SETCHECK, 0, 0);
                    self.page(1);
                    self.labels(0, &[10, 11]);
                    self.set(12, &self.string(342));
                    self.source_info();
                } else {
                    self.show_review();
                }
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

    #[test]
    fn localized_import_and_consent_notices_survive_resource_loading() {
        unsafe {
            for (ui, import, consent, warning) in [
                (UiLanguage::English, "Import local", "consent", "ALL apps"),
                (
                    UiLanguage::Russian,
                    "Загрузить",
                    "согласие",
                    "Все приложения",
                ),
            ] {
                let w = Workspace::new(null_mut(), ui, "en", "").unwrap();
                assert!(w.read(101).contains(&format!("{import} CSV / SQLite")));
                assert!(w.read(CONSENT).contains(consent));
                w.select(SOURCE, Some(4));
                w.source_info();
                assert!(w.read(114).contains(warning));
                for (index, mode) in [(1, Mode::TeamsOnly), (2, Mode::TeamsWithMic)] {
                    w.select(SOURCE, Some(index));
                    w.source_info();
                    assert_eq!(w.selected(SOURCE, &SOURCES).unwrap().0, Some(mode));
                    assert!(w.read(114).contains("Teams"));
                    assert!(!w.read(114).contains(warning));
                }
            }
        }
    }

    #[test]
    fn demo_review_requires_decisions_and_invalidates_confirmation_on_edit() {
        unsafe {
            let mut w = Workspace::new(null_mut(), UiLanguage::English, "en", "").unwrap();
            assert_eq!(IsWindowEnabled(GetDlgItem(w.hwnd, START)), 0);
            w.send(CONSENT, BM_SETCHECK, 1, 0);
            w.source_info();
            assert_ne!(IsWindowEnabled(GetDlgItem(w.hwnd, START)), 0);
            w.demo().unwrap();
            assert_eq!(w.review.pending(), 3);
            assert!(w.read(306).contains("Mairo Landel"));
            assert_eq!(w.read(PREVIEW), w.read(306));
            assert_eq!(w.selected_index(OPTIONS), None);
            assert_eq!(IsWindowEnabled(GetDlgItem(w.hwnd, ACCEPT)), 0);
            w.review_action(ACCEPT).unwrap();
            assert_eq!(w.review.pending(), 3);
            assert_eq!(IsWindowEnabled(GetDlgItem(w.hwnd, CONFIRM)), 0);
            for _ in 0..3 {
                w.next(303);
                w.select(OPTIONS, Some(0));
                w.review_action(ACCEPT).unwrap();
            }
            assert_eq!(w.review.pending(), 0);
            assert_eq!(w.flags, 1);
            assert_eq!(IsWindowEnabled(GetDlgItem(w.hwnd, REPORT)), 0);
            assert_eq!(IsWindowEnabled(GetDlgItem(w.hwnd, CONFIRM)), 0);
            w.next(NEXT_FLAG);
            assert!(w.read(306).contains("dizziness"));
            assert!(w.read(12).contains("reaction"));
            w.review_action(ACK).unwrap();
            assert_eq!(w.flags, 0);
            w.review_action(REPORT).unwrap();
            assert!(w.read(REPORT_TEXT).contains("FICTIONAL DEMO"));
            assert!(w.read(REPORT_TEXT).contains("[00:00:07] Mic [bookmark]"));
            for heading in [
                "Possible reactions",
                "Follow-ups and requests",
                "Questions",
                "Access and coverage",
            ] {
                assert!(w.read(REPORT_TEXT).contains(heading), "missing {heading}");
            }
            assert!(w.read(REPORT_TEXT).contains("Velunexa"));
            assert!(!w.read(REPORT_TEXT).contains("Valenix"));
            assert!(!w.checked(APPROVE));
            assert_eq!(IsWindowEnabled(GetDlgItem(w.hwnd, SAVE_REPORT)), 0);
            w.send(APPROVE, BM_SETCHECK, 1, 0);
            w.report_action(APPROVE).unwrap();
            assert_ne!(IsWindowEnabled(GetDlgItem(w.hwnd, SAVE_REPORT)), 0);
            assert!(!w.review.can_save());
            w.report_action(BACK).unwrap();
            assert!(w.read(REPORT_TEXT).is_empty());
            w.send(INCLUDE, BM_SETCHECK, 0, 0);
            w.review_action(INCLUDE).unwrap();
            w.review_action(REPORT).unwrap();
            assert!(!w.read(REPORT_TEXT).contains("dizziness"));
            assert!(!w.checked(APPROVE));
            w.report_action(BACK).unwrap();
            w.send(CONFIRM, BM_SETCHECK, 1, 0);
            w.review_action(CONFIRM).unwrap();
            assert!(w.review.can_save());
            w.next(304);
            assert!(w.read(PREVIEW).contains("Friday"));
            w.review_action(REDACT).unwrap();
            assert!(!w.checked(CONFIRM));
            assert!(!w.review.can_save());
            assert!(!w.read(306).contains("Friday"));
            w.review_action(RESET).unwrap();
            w.review_action(EDIT).unwrap();
            w.set(PREVIEW, "Follow up on missed.");
            w.send(PREVIEW, EM_SETSEL, 13, 19);
            w.set(LOOKUP, "Velun");
            w.review_action(LOOKUP).unwrap();
            w.review_action(ACCEPT).unwrap();
            w.review_action(EDIT).unwrap();
            assert_eq!(w.read(PREVIEW), "Follow up on Velunexa.");
            assert!(w.read(306).contains("Friday"));
        }
    }

    #[test]
    fn live_lines_are_ordered_at_review_and_never_applied_without_approval() {
        unsafe {
            let mut w = Workspace::new(null_mut(), UiLanguage::English, "en", "").unwrap();
            w.update(Update::Directory(Ok(Arc::new(
                Catalog::parse(DEMO).unwrap(),
            ))));
            w.set(SEARCH, "Mira");
            w.search();
            assert!(!w.matches.is_empty());
            w.phase = Phase::Starting;
            w.update(Update::Started);
            w.update(Update::Line(Line::new(
                2200,
                "Mic",
                "Later line".into(),
                None,
                &[],
            )));
            w.update(Update::Line(Line::new(
                900,
                "Playback",
                "ori vanta".into(),
                w.directory.as_deref(),
                &[],
            )));
            assert!(w.read(LIVE).contains("Later line"));
            assert!(w.read(LIVE).contains("ori vanta"));
            w.tick();
            assert!(w.read(200).ends_with("2 lines"));
            assert_eq!(w.read(201), "1 name checks");
            w.live(MARK).unwrap();
            assert_eq!(w.read(203), "Bookmarks: 1");
            w.live(MARK).unwrap();
            assert_eq!(w.read(203), "Bookmarks: 0");
            w.update(Update::Paused(true));
            assert!(w.clock.is_none());
            w.update(Update::Finished(Ok(())));
            assert!(w.read(LIVE).is_empty());
            assert_eq!(w.review.lines[0].source, "Playback");
            assert_eq!(w.read(PREVIEW), "ori vanta");
            w.review_action(KEEP).unwrap();
            assert_eq!(w.review.pending(), 0);
            assert!(w.read(11).ends_with("0 checks left"));
            assert_eq!(w.read(PREVIEW), "ori vanta");
        }
    }

    #[test]
    fn discard_ignores_late_events_until_the_worker_is_done() {
        unsafe {
            let mut w = Workspace::new(null_mut(), UiLanguage::English, "en", "").unwrap();
            w.phase = Phase::Discarding;
            assert!(!w.update(Update::Started));
            assert!(!w.update(Update::Line(Line::new(
                100,
                "Mic",
                "Late text".into(),
                None,
                &[]
            ))));
            assert!(w.review.lines.is_empty());
            assert!(w.read(LIVE).is_empty());
            assert!(w.update(Update::Finished(Ok(()))));
        }
    }
}
