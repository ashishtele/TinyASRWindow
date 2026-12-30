use crate::panels::Dialog;
use std::{cell::Cell, mem::size_of, ptr::null};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

const WIDTH: i32 = 144;
const HEIGHT: i32 = 40;
const BARS: usize = 19;

#[derive(Clone, Copy, Default)]
struct Frame {
    levels: [i32; BARS],
    dots: Option<usize>,
}

thread_local! { static FRAME: Cell<Frame> = Cell::new(Frame::default()); }

pub struct Overlay(Dialog);

impl Overlay {
    pub unsafe fn create(owner: HWND) -> Result<Self, String> {
        let window = Dialog::new(owner, 205, Some(paint), Default::default())?;
        let region = CreateRoundRectRgn(0, 0, WIDTH + 1, HEIGHT + 1, HEIGHT, HEIGHT);
        if SetWindowRgn(window.hwnd, region, 0) == 0 {
            DeleteObject(region);
        }
        Ok(Self(window))
    }

    pub unsafe fn update(&self, level: Option<f32>, processing: bool) {
        let hwnd = self.0.hwnd;
        let visible = IsWindowVisible(hwnd) != 0;
        if level.is_none() && !processing {
            if visible {
                ShowWindow(hwnd, SW_HIDE);
            }
            return;
        }
        if !visible {
            FRAME.set(Frame::default());
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return;
            }
            let work = info.rcWork;
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                (work.left + work.right - WIDTH) / 2,
                work.top + 18,
                WIDTH,
                HEIGHT,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        let previous = FRAME.get();
        let mut frame = previous;
        if let Some(peak) = level {
            frame.dots = None;
            frame.levels.rotate_left(1);
            frame.levels[BARS - 1] = (peak.sqrt() * 22.0).min(12.0) as i32;
        } else {
            frame.dots = Some((frame.dots.unwrap_or(0) + 1) % 6);
        }
        FRAME.set(frame);
        if !visible || previous.levels != frame.levels || previous.dot() != frame.dot() {
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

impl Frame {
    fn dot(self) -> Option<usize> {
        self.dots.map(|phase| phase / 2)
    }
}

unsafe extern "system" fn paint(hwnd: HWND, msg: u32, _: WPARAM, _: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            SetWindowLongPtrW(hwnd, DWLP_MSGRESULT as i32, HTTRANSPARENT as isize);
        }
        WM_ERASEBKGND => {}
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let old_brush = SelectObject(dc, GetStockObject(DC_BRUSH));
            let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
            SetDCBrushColor(dc, 0x00291d17);
            FillRect(dc, &ps.rcPaint, GetStockObject(DC_BRUSH));
            let frame = FRAME.get();
            if let Some(active) = frame.dot() {
                SetDCBrushColor(dc, 0x00ffdec0);
                for i in 0..3 {
                    let x = WIDTH / 2 + (i as i32 - 1) * 17;
                    let r = if active == i { 6 } else { 3 };
                    Ellipse(dc, x - r, 20 - r, x + r, 20 + r);
                }
            } else {
                SetDCBrushColor(dc, 0x00baf556);
                for (i, peak) in frame.levels.into_iter().enumerate() {
                    let x = 16 + 6 * i as i32;
                    RoundRect(dc, x, 18 - peak, x + 4, 22 + peak, 4, 4);
                }
            }
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            EndPaint(hwnd, &ps);
        }
        _ => return 0,
    }
    1
}
