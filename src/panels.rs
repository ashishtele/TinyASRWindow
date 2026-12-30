use crate::{key_name, speech, wide, App, UiLanguage, KEY};
use std::{ops::Deref, path::Path, ptr::null, sync::atomic::Ordering::Relaxed};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{DeleteObject, HFONT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};

pub const ACTION: u32 = WM_APP + 8;
const MICROPHONE: i32 = 12;
const CHECK: i32 = 13;
const EDIT: i32 = 15;
const PRACTICE: i32 = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Setup = 201,
    Vocabulary = 202,
    Correction = 203,
}

#[derive(Default)]
pub struct Dialog {
    pub hwnd: HWND,
    pub ui: UiLanguage,
    pub title_font: HFONT,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
            if !self.title_font.is_null() {
                DeleteObject(self.title_font);
            }
        }
    }
}

impl Dialog {
    pub unsafe fn new(
        owner: HWND,
        id: usize,
        proc: DLGPROC,
        ui: UiLanguage,
    ) -> Result<Self, String> {
        let module = GetModuleHandleW(null());
        let hwnd = CreateDialogParamW(module, id as _, owner, proc, 0);
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Self {
            hwnd,
            ui,
            title_font: std::ptr::null_mut(),
        })
    }

    pub unsafe fn show(&self) {
        ShowWindow(self.hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(self.hwnd);
    }

    pub unsafe fn string(&self, id: u32) -> String {
        let key = self.ui.choose(id, id + 1000);
        let mut buf = [0; 512];
        let n = LoadStringW(GetModuleHandleW(null()), key, buf.as_mut_ptr(), 512);
        String::from_utf16_lossy(&buf[..n as usize])
    }

    pub unsafe fn labels(&self, offset: u32, ids: &[i32]) {
        for &id in ids {
            self.set(id, &self.string(offset + id as u32));
        }
    }

    pub unsafe fn set(&self, id: i32, value: &str) {
        SetDlgItemTextW(self.hwnd, id, wide(value).as_ptr());
    }

    pub unsafe fn send(&self, id: i32, msg: u32, w: usize, l: isize) -> isize {
        SendDlgItemMessageW(self.hwnd, id, msg, w, l)
    }

    pub unsafe fn checked(&self, id: i32) -> bool {
        self.send(id, BM_GETCHECK, 0, 0) == 1
    }

    pub unsafe fn enable(&self, id: i32, yes: bool) {
        EnableWindow(GetDlgItem(self.hwnd, id), yes as i32);
    }

    pub unsafe fn message(&self, text: &str, flags: u32) -> i32 {
        let title = windows_sys::w!("TinyASR");
        MessageBoxW(self.hwnd, wide(text).as_ptr(), title, flags)
    }

    pub unsafe fn alert(&self, text: &str) {
        self.message(text, MB_ICONWARNING);
    }
}

pub struct Panel {
    dialog: Dialog,
    pub page: Page,
    devices: Vec<String>,
}

impl Deref for Panel {
    type Target = Dialog;
    fn deref(&self) -> &Dialog {
        &self.dialog
    }
}

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> isize {
    let id = match msg {
        WM_INITDIALOG => return 1,
        WM_CLOSE => IDCANCEL,
        WM_COMMAND if w >> 16 == 0 => (w & 0xffff) as i32,
        _ => return 0,
    };
    if matches!(id, IDOK | IDCANCEL | PRACTICE) {
        let owner = GetWindow(hwnd, GW_OWNER);
        PostMessageW(owner, ACTION, id as usize, hwnd as isize);
        return 1;
    }
    0
}

impl Panel {
    unsafe fn from_resource(owner: HWND, page: Page) -> Result<Self, String> {
        Ok(Self {
            dialog: Dialog::new(owner, page as usize, Some(dialog), UiLanguage::default())?,
            page,
            devices: Vec::new(),
        })
    }

    unsafe fn create(owner: HWND, page: Page, app: &App) -> Result<Self, String> {
        let mut p = Self::from_resource(owner, page)?;
        let ui = app.cfg.ui;
        p.dialog.ui = ui;
        p.labels(0, &[IDOK, IDCANCEL]);
        let title = match page {
            Page::Setup => {
                p.labels(400, &[11, CHECK, 14, 17]);
                let hold = ui.choose("Для диктовки зажмите", "To dictate, hold");
                let tip = p.string(346);
                p.set(10, &format!("{hold} {}. {tip}", key_name(app.cfg.key, ui)));
                let names = speech::microphones().unwrap_or_else(|e| {
                    p.alert(&e);
                    Vec::new()
                });
                p.fill_devices(names, &app.cfg.microphone, ui)?;
                p.send(CHECK, BM_SETCHECK, app.cfg.learning as usize, 0);
                p.practice_state(ui, false, false);
                ui.choose("Настройка и микрофон", "Setup and microphone")
            }
            Page::Vocabulary => {
                let vocab = app.vocabulary.as_ref().map_err(Clone::clone)?;
                p.labels(500, &[10, 11, CHECK]);
                let (manual, learned) = vocab.editor_text();
                p.set(EDIT, &manual);
                p.set(18, &learned);
                ui.choose("Личный словарь", "Personal vocabulary")
            }
            Page::Correction => {
                p.labels(600, &[10]);
                p.set(EDIT, &app.last);
                ui.choose("Исправить диктовку", "Correct last dictation")
            }
        };
        SetWindowTextW(p.hwnd, wide(&format!("TinyASR - {title}")).as_ptr());
        Ok(p)
    }

    unsafe fn fill_devices(
        &mut self,
        names: Vec<String>,
        selected: &str,
        ui: UiLanguage,
    ) -> Result<(), String> {
        self.dialog.ui = ui;
        self.devices.push(String::new());
        self.devices.extend(names);
        let index = self.devices.iter().position(|name| name == selected);
        if index.is_none() {
            self.devices.push(selected.into());
        }
        for (i, device) in self.devices.iter().enumerate() {
            let label = match i {
                0 => wide(&self.string(343)),
                _ if index.is_none() && device == selected => {
                    let missing = ui.choose("Недоступен", "Unavailable");
                    wide(&format!("{missing}: {device}"))
                }
                _ => wide(device),
            };
            if self.send(MICROPHONE, CB_ADDSTRING, 0, label.as_ptr() as isize) < 0 {
                return Err(ui.text().mic_error.into());
            }
        }
        let i = index.unwrap_or(self.devices.len() - 1);
        self.send(MICROPHONE, CB_SETCURSEL, i, 0);
        Ok(())
    }

    unsafe fn text(&self) -> Result<String, String> {
        let control = GetDlgItem(self.hwnd, EDIT);
        let len = GetWindowTextLengthW(control);
        let mut buf = vec![0u16; len as usize + 1];
        let actual = GetWindowTextW(control, buf.as_mut_ptr(), len + 1);
        if actual != len {
            return Err(std::io::Error::last_os_error().to_string());
        }
        String::from_utf16(&buf[..len as usize]).map_err(|e| e.to_string())
    }

    pub unsafe fn selected_mic(&self) -> Option<&str> {
        let i = self.send(MICROPHONE, CB_GETCURSEL, 0, 0);
        self.devices.get(i as usize).map(String::as_str)
    }

    pub unsafe fn practice_state(&self, ui: UiLanguage, recording: bool, processing: bool) {
        let label = if recording {
            ui.choose("Остановить", "Stop practice")
        } else {
            ui.choose("Попробовать", "Start practice")
        };
        self.set(PRACTICE, label);
        for id in [MICROPHONE, CHECK, IDOK] {
            self.enable(id, !recording && !processing);
        }
        self.enable(PRACTICE, !processing);
    }

    pub unsafe fn practice_result(&self, value: &str) {
        self.set(EDIT, value);
    }
}

pub fn vocabulary_path(config: &Path) -> std::path::PathBuf {
    config.with_file_name("vocabulary.txt")
}

impl App {
    pub unsafe fn open_panel(&mut self, owner: HWND, page: Page) {
        match Panel::create(owner, page, self) {
            Ok(panel) => {
                if page != Page::Setup {
                    KEY.store(0, Relaxed);
                }
                panel.show();
                self.panel = Some(panel);
                if page == Page::Setup && !self.cfg.setup_seen {
                    self.cfg.setup_seen = true;
                    self.save(owner);
                }
            }
            Err(e) => self.note(owner, &e),
        }
    }

    unsafe fn save_panel(&mut self) -> Result<(), String> {
        let Some(p) = &self.panel else { return Ok(()) };
        let ui = self.cfg.ui;
        let checked = p.checked(CHECK);
        if p.page == Page::Setup {
            let mut cfg = self.cfg.clone();
            cfg.microphone = p.selected_mic().ok_or(ui.text().mic_error)?.to_owned();
            cfg.learning = checked;
            cfg.save(&self.path).map_err(|e| e.to_string())?;
            self.cfg = cfg;
            return Ok(());
        }
        let mut vocab = self.vocabulary.clone()?;
        let text = p.text()?;
        if p.page == Page::Vocabulary {
            vocab
                .edit(&text, checked)
                .map_err(|i| format!("{} {i}", p.string(345)))?;
        } else if !self.cfg.learning || self.corrected || !vocab.learn(&self.last, &text) {
            return Err(p.string(344));
        }
        vocab
            .save(&vocabulary_path(&self.path))
            .map_err(|e| e.to_string())?;
        self.vocabulary = Ok(vocab);
        if p.page == Page::Correction {
            self.corrected = true;
            self.last = text;
        }
        Ok(())
    }

    pub unsafe fn panel_action(&mut self, owner: HWND, id: i32, hwnd: HWND) {
        let Some(p) = self.panel.as_ref().filter(|p| p.hwnd == hwnd) else {
            return;
        };
        if self.processing {
            return;
        }
        match id {
            PRACTICE if p.page == Page::Setup && self.active.is_some() => {
                return self.end(owner, false)
            }
            PRACTICE if p.page == Page::Setup => return self.begin(owner, hwnd, true),
            IDOK if self.active.is_none() => {
                if let Err(e) = self.save_panel() {
                    if let Some(p) = &self.panel {
                        p.alert(&e);
                    }
                    return;
                }
            }
            IDCANCEL if self.active.is_some() => self.cancel_recording(owner),
            IDCANCEL => {}
            _ => return,
        }
        self.panel = None;
        KEY.store(self.cfg.key, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{overlay::Overlay, vocabulary::Vocabulary};
    use std::{fs, ptr::null_mut};

    #[test]
    fn setup_uses_selected_microphone_and_routes_practice_to_its_own_control() {
        unsafe {
            let owner = Panel::from_resource(null_mut(), Page::Setup).unwrap();
            let mut p = Panel::from_resource(owner.hwnd, Page::Setup).unwrap();
            SendDlgItemMessageW(p.hwnd, PRACTICE, BM_CLICK, 0, 0);
            let mut action = MSG::default();
            assert_ne!(
                PeekMessageW(&mut action, owner.hwnd, ACTION, ACTION, PM_REMOVE),
                0
            );
            assert_eq!(action.wParam, PRACTICE as usize);
            assert_eq!(action.lParam, p.hwnd as isize);
            p.fill_devices(vec!["USB".into()], "USB", UiLanguage::English)
                .unwrap();
            assert_eq!(p.selected_mic(), Some("USB"));
            SendDlgItemMessageW(p.hwnd, MICROPHONE, CB_SETCURSEL, 0, 0);
            assert_eq!(p.selected_mic(), Some(""));
            p.practice_result("Test practice");
            assert_eq!(p.text().unwrap(), "Test practice");
            let mut missing = Panel::from_resource(null_mut(), Page::Setup).unwrap();
            missing
                .fill_devices(Vec::new(), "Headset", UiLanguage::English)
                .unwrap();
            assert_eq!(missing.selected_mic(), Some("Headset"));
        }
    }

    #[test]
    fn correcting_the_same_dictation_twice_does_not_teach_a_rule() {
        let dir = std::env::temp_dir().join(format!("tinyasr-panel-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.ini");
        unsafe {
            let owner = Panel::from_resource(null_mut(), Page::Setup).unwrap();
            let mut app = App::new(Overlay::create(owner.hwnd).unwrap(), path.clone());
            app.cfg.learning = true;
            app.last = "Open get hub.".into();
            let panel = Panel::create(owner.hwnd, Page::Correction, &app).unwrap();
            assert_eq!(panel.text().unwrap(), app.last);
            panel.set(EDIT, "Open GitHub.");
            app.panel = Some(panel);
            app.save_panel().unwrap();
            app.panel.as_ref().unwrap().set(EDIT, "Open GitLab.");
            assert!(app.save_panel().is_err());
            let vocab = Vocabulary::load(&vocabulary_path(&path)).unwrap();
            assert_eq!(vocab.apply("get hub", true), "get hub");
            let editor = Panel::create(owner.hwnd, Page::Vocabulary, &app).unwrap();
            editor.set(EDIT, "ASR = TinyASR");
            app.panel = Some(editor);
            app.save_panel().unwrap();
            assert_eq!(
                app.vocabulary.as_ref().unwrap().apply("ASR", false),
                "TinyASR"
            );
        }
        fs::remove_file(vocabulary_path(&path)).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
