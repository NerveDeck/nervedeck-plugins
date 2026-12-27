//! Windows: the page's window is never hidden, only made 1 x 1 and moved away. A hidden WebView2 window
//! can come back empty, most often at login.
//!
//! It takes the focus each time and gives it back: a game that has captured the mouse only lets go of it
//! that way. NerveDeck allows it to (`AllowSetForegroundWindow`) with each summon.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use tauri::{AppHandle, Manager, Wry, WebviewWindow, WebviewWindowBuilder};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, SetForegroundWindow, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW,
};

use super::Area;
use crate::session::{Msg, Place};

pub const GROWS: bool = false;

#[derive(Default)]
pub struct Side {
    area: Option<Area>,
    /// The window that had the focus, while the menu has it (0: it does not).
    below: Arc<AtomicIsize>,
}

pub fn prepare_environment() {}

pub fn builder<'a>(b: WebviewWindowBuilder<'a, Wry, AppHandle>, app: &AppHandle) -> WebviewWindowBuilder<'a, Wry, AppHandle> {
    // WebView2 slows down and stops pages it thinks nobody sees, and this one is behind everything most of
    // the time. These replace Tauri's own, so its three are here again.
    let b = b.additional_browser_args(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion \
         --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-renderer-backgrounding",
    );
    match app.path().app_local_data_dir() {
        Ok(dir) => b.data_directory(dir),
        Err(_) => b,
    }
}

pub fn made(win: &WebviewWindow, side: &mut Side, messages: Sender<Msg>) {
    let Some(hwnd) = handle(win) else { return };
    // Windows fades every new window in, which looks like a slow menu.
    let off: i32 = 1;
    unsafe { DwmSetWindowAttribute(hwnd as HWND, DWMWA_TRANSITIONS_FORCEDISABLED as u32, (&raw const off).cast(), size_of::<i32>() as u32) };
    let below = side.below.clone();
    win.on_window_event(move |event| {
        // The page inside takes it from the window around it: that is no loss.
        if matches!(event, tauri::WindowEvent::Focused(false)) && below.load(Ordering::SeqCst) != 0 && front() != hwnd {
            let _ = messages.send(Msg::FocusLost);
        }
    });
}

pub fn destroy(win: &WebviewWindow) {
    let _ = win.destroy();
}

pub fn place(win: &WebviewWindow, side: &mut Side) -> Place {
    let at = cursor();
    let area = work_area(at);
    side.area = Some(area);
    if let Some(hwnd) = handle(win) {
        put(hwnd, area);
    }
    area.place(at)
}

pub fn clicks(win: &WebviewWindow, take: bool) {
    let _ = win.set_ignore_cursor_events(!take);
}

pub fn show(win: &WebviewWindow, side: &mut Side, focus: bool) {
    if !focus {
        let _ = win.show();
        return;
    }
    let Some(hwnd) = handle(win) else { return };
    let below = front();
    if below != hwnd {
        side.below.store(below, Ordering::SeqCst);
    }
    let _ = win.set_focusable(true);
    take_focus(hwnd, below);
    // Windows can still be between two windows here, so ask a little later whether it worked.
    let open = side.below.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if open.load(Ordering::SeqCst) != 0 && front() != hwnd {
            crate::log("Windows did not give the menu the focus: a game may keep the mouse");
        }
    });
}

pub fn hide(win: &WebviewWindow, side: &mut Side, refocus: bool) {
    let Some(hwnd) = handle(win) else { return };
    let below = side.below.swap(0, Ordering::SeqCst);
    if refocus && below != 0 && front() == hwnd {
        unsafe { SetForegroundWindow(below as HWND) };
    }
    let _ = win.set_focusable(false);
    side.area = None;
    put(hwnd, Area { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
}

pub fn pointer(side: &Side) -> Option<(f64, f64)> {
    side.area.map(|a| a.fraction(cursor()))
}

fn handle(win: &WebviewWindow) -> Option<isize> {
    win.hwnd().ok().map(|h| h.0 as isize)
}

fn front() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

/// Not `set_focus`: that presses Alt to get past Windows' rules, and NerveDeck keeps such keys from
/// everyone while a menu is open.
fn take_focus(hwnd: isize, below: isize) {
    unsafe {
        if SetForegroundWindow(hwnd as HWND) != 0 && front() == hwnd {
            return;
        }
        // Refused: a thread that shares its input with the one in front may.
        let (me, other) = (GetCurrentThreadId(), GetWindowThreadProcessId(below as HWND, std::ptr::null_mut()));
        if other != 0 && AttachThreadInput(me, other, 1) != 0 {
            BringWindowToTop(hwnd as HWND);
            SetForegroundWindow(hwnd as HWND);
            AttachThreadInput(me, other, 0);
        }
    }
}

/// Moving to a display with another scale makes Windows resize the window on the way: then once more.
fn put(hwnd: isize, area: Area) {
    let (x, y, w, h) = (area.x as i32, area.y as i32, area.w as i32, area.h as i32);
    for _ in 0..2 {
        let mut now = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe {
            SetWindowPos(hwnd as HWND, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            GetWindowRect(hwnd as HWND, &mut now);
        }
        if (now.left, now.top, now.right - now.left, now.bottom - now.top) == (x, y, w, h) {
            return;
        }
    }
}

/// In physical pixels, like everything here.
fn cursor() -> (f64, f64) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x.into(), p.y.into())
}

fn work_area((x, y): (f64, f64)) -> Area {
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    unsafe { GetMonitorInfoW(MonitorFromPoint(POINT { x: x as i32, y: y as i32 }, MONITOR_DEFAULTTONEAREST), &mut info) };
    let r = info.rcWork;
    Area { x: r.left.into(), y: r.top.into(), w: (r.right - r.left).max(1).into(), h: (r.bottom - r.top).max(1).into() }
}
