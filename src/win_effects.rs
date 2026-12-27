use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, SetProcessWorkingSetSize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowLongW,
    GetWindowThreadProcessId, PostMessageW, SetForegroundWindow, SetWindowLongW, ShowWindow,
    ASFW_ANY, GWL_EXSTYLE, SW_SHOW, WM_NULL, WS_EX_TRANSPARENT,
};

#[derive(Default)]
pub struct WakeHandle {
    ctx: Mutex<Option<eframe::egui::Context>>,
    hwnd: AtomicIsize,
}

impl WakeHandle {
    pub fn register(&self, ctx: eframe::egui::Context, hwnd: Option<HWND>) {
        if let Ok(mut g) = self.ctx.lock() {
            *g = Some(ctx);
        }
        if let Some(h) = hwnd {
            self.hwnd.store(h.0 as isize, Ordering::SeqCst);
        }
    }

    pub fn wake(&self) {
        let raw_hwnd = self.hwnd.load(Ordering::SeqCst);
        if raw_hwnd != 0 {
            unsafe {
                let hwnd = HWND(raw_hwnd as *mut _);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = InvalidateRect(hwnd, None, false);
                let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
        if let Ok(g) = self.ctx.lock() {
            if let Some(ctx) = g.as_ref() {
                ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
                ctx.request_repaint();
            }
        }
    }
}

pub fn hwnd_from_frame(frame: &eframe::Frame) -> Option<HWND> {
    let handle = frame.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

pub fn apply_window_effects(hwnd: HWND, blur_enabled: bool) {
    unsafe {
        // Ensure mouse events are never passed through
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TRANSPARENT.0) != 0 {
            let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_TRANSPARENT.0) as i32);
        }

        // Native Windows 11 rounded corners (8px radius) — clips DWM Acrylic blur cleanly
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );

        let no_border: u32 = 0xFFFFFFFE; // DWMWA_COLOR_NONE
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const _,
            std::mem::size_of_val(&no_border) as u32,
        );

        let backdrop = if blur_enabled {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_NONE
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const _,
            std::mem::size_of_val(&backdrop) as u32,
        );
    }
}

/// Returns (x, y) logical-ish screen position for centering a window of `width`
/// in the upper third of whichever monitor currently holds the mouse cursor.
pub fn active_monitor_bar_pos(width: f32, pixels_per_point: f32) -> (f32, f32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let work = info.rcWork;
            let ppp = pixels_per_point.max(1.0);
            let mon_x = work.left as f32 / ppp;
            let mon_y = work.top as f32 / ppp;
            let mon_w = (work.right - work.left) as f32 / ppp;
            let mon_h = (work.bottom - work.top) as f32 / ppp;

            let x = mon_x + (mon_w - width) * 0.5;
            let y = mon_y + mon_h * 0.24;
            return (x, y);
        }
    }
    (400.0, 220.0)
}

pub fn primary_monitor_top_right_pos(width: f32, pixels_per_point: f32) -> (f32, f32) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let work = info.rcWork;
            let ppp = pixels_per_point.max(1.0);
            let mon_right = work.right as f32 / ppp;
            let mon_top = work.top as f32 / ppp;
            return (mon_right - width - 16.0, mon_top + 16.0);
        }
    }
    (1100.0, 24.0)
}

pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

pub fn force_foreground(hwnd: HWND) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let cur_tid = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != cur_tid {
            let _ = AttachThreadInput(fg_tid, cur_tid, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(fg_tid, cur_tid, false);
        } else {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }

        // If Windows still withheld foreground lock, nudge with a harmless Alt key-up + retry
        if GetForegroundWindow() != hwnd {
            let alt_up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        wScan: 0,
                        dwFlags: KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let _ = SendInput(&[alt_up], std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
