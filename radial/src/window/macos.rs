//! macOS: the menu must not activate itself, or the app the user is in loses the focus and what is typed
//! lands nowhere. A plain window activates its app when it is clicked, so this one becomes a
//! **non-activating panel**, as launchers do: its class is swapped for a panel's that never becomes key or
//! main, above the Dock and full-screen apps, on every Space.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use nervedeck_sdk::os::pointer as os_pointer;
use objc2::ffi::object_setClass;
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSScreen};
use serde_json::json;
use tauri::{AppHandle, Emitter, EventTarget, Manager, Wry, WebviewWindow, WebviewWindowBuilder};

use super::{on_main, Area, EVENT, LABEL};
use crate::session::{Msg, Place};

pub const GROWS: bool = false;

const NONACTIVATING_PANEL: usize = 1 << 7;
/// NSPopUpMenuWindowLevel: above the Dock and the menu bar.
const LEVEL: isize = 101;
const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const STATIONARY: usize = 1 << 4;
const IGNORES_CYCLE: usize = 1 << 6;
const FULL_SCREEN_AUXILIARY: usize = 1 << 8;
const NO_ANIMATION: isize = 2;

#[derive(Default)]
pub struct Side {
    area: Option<Area>,
    /// Which showing the pointer is followed for.
    showing: Arc<AtomicU64>,
}

pub fn prepare_environment() {}

pub fn builder<'a>(b: WebviewWindowBuilder<'a, Wry, AppHandle>, _: &AppHandle) -> WebviewWindowBuilder<'a, Wry, AppHandle> {
    // Every click is a first one for a window that is never key, and a web view swallows those.
    b.visible_on_all_workspaces(true).accept_first_mouse(true)
}

extern "C-unwind" fn no(_: &AnyObject, _: Sel) -> Bool {
    Bool::NO
}

fn panel_class() -> &'static AnyClass {
    static CLASS: OnceLock<usize> = OnceLock::new();
    let class = *CLASS.get_or_init(|| {
        let mut b = ClassBuilder::new(c"NerveDeckRadialPanel", class!(NSPanel)).expect("made once");
        unsafe {
            b.add_method(sel!(canBecomeKeyWindow), no as extern "C-unwind" fn(_, _) -> _);
            b.add_method(sel!(canBecomeMainWindow), no as extern "C-unwind" fn(_, _) -> _);
        }
        b.register() as *const AnyClass as usize
    });
    unsafe { &*(class as *const AnyClass) }
}

fn handle(win: &WebviewWindow) -> Option<usize> {
    win.ns_window().ok().map(|p| p as usize)
}

pub fn made(win: &WebviewWindow, _: &mut Side, _: Sender<Msg>) {
    let Some(ptr) = handle(win) else { return };
    on_main(win.app_handle(), move || unsafe {
        let w = ptr as *mut AnyObject;
        object_setClass(w, panel_class());
        let mask: usize = msg_send![w, styleMask];
        let _: () = msg_send![w, setStyleMask: mask | NONACTIVATING_PANEL];
        // The style alone isn't always noticed after the window was made; this tells the window server.
        if msg_send![w, respondsToSelector: sel!(_setPreventsActivation:)] {
            let _: () = msg_send![w, _setPreventsActivation: Bool::YES];
        }
        let _: () = msg_send![w, setFloatingPanel: Bool::YES];
        // Panels hide while their app is not the active one, which this never is.
        let _: () = msg_send![w, setHidesOnDeactivate: Bool::NO];
        let _: () = msg_send![w, setWorksWhenModal: Bool::YES];
        let _: () = msg_send![w, setAcceptsMouseMovedEvents: Bool::YES];
        let _: () = msg_send![w, setLevel: LEVEL];
        let _: () = msg_send![w, setCollectionBehavior: CAN_JOIN_ALL_SPACES | STATIONARY | IGNORES_CYCLE | FULL_SCREEN_AUXILIARY];
        let _: () = msg_send![w, setAnimationBehavior: NO_ANIMATION];
        let _: () = msg_send![w, setHasShadow: Bool::NO];
    });
}

pub fn destroy(win: &WebviewWindow) {
    let _ = win.destroy();
}

pub fn place(win: &WebviewWindow, side: &mut Side) -> Place {
    let (area, at) = on_main(win.app_handle(), screen_under_pointer).flatten().unwrap_or((Area { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 }, (720.0, 450.0)));
    side.area = Some(area);
    // The size first: a window grows from its bottom left corner here.
    let _ = win.set_size(tauri::LogicalSize::new(area.w, area.h));
    let _ = win.set_position(tauri::LogicalPosition::new(area.x, area.y));
    area.place(at)
}

pub fn clicks(win: &WebviewWindow, take: bool) {
    let _ = win.set_ignore_cursor_events(!take);
}

pub fn show(win: &WebviewWindow, side: &mut Side, follow: bool) {
    if let Some(ptr) = handle(win) {
        on_main(win.app_handle(), move || unsafe {
            let _: () = msg_send![ptr as *mut AnyObject, orderFrontRegardless];
        });
    }
    if let Some(area) = side.area.filter(|_| follow) {
        follow_pointer(win.app_handle().clone(), side.showing.clone(), area);
    }
}

pub fn hide(win: &WebviewWindow, side: &mut Side, _refocus: bool) {
    side.showing.fetch_add(1, Ordering::SeqCst);
    side.area = None;
    let _ = win.hide();
}

pub fn pointer(side: &Side) -> Option<(f64, f64)> {
    Some(side.area?.fraction(os_pointer::position().ok()?))
}

/// WebKit hears of no mouse movement in a window that isn't key: tell the page while the menu is open.
fn follow_pointer(app: AppHandle, showing: Arc<AtomicU64>, area: Area) {
    let this = showing.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let mut last = None;
        while showing.load(Ordering::SeqCst) == this {
            let at = os_pointer::position().ok();
            if let Some(p) = at.filter(|_| at != last) {
                last = at;
                let _ = app.emit_to(EventTarget::webview_window(LABEL), EVENT, json!({ "do": "pointer", "at": area.fraction(p) }));
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    });
}

/// The visible part of the display under the pointer (without the menu bar and the Dock), and the pointer:
/// in points from the top left of the first display, as Tauri has them. AppKit counts from the bottom.
fn screen_under_pointer() -> Option<(Area, (f64, f64))> {
    let mtm = MainThreadMarker::new()?;
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    let top = screens.iter().next()?.frame().size.height;
    let under = screens.iter().find(|s| {
        let f = s.frame();
        (f.origin.x..f.origin.x + f.size.width).contains(&mouse.x) && (f.origin.y..=f.origin.y + f.size.height).contains(&mouse.y)
    });
    let v = under.or_else(|| NSScreen::mainScreen(mtm))?.visibleFrame();
    let area = Area { x: v.origin.x, y: top - (v.origin.y + v.size.height), w: v.size.width, h: v.size.height };
    Some((area, (mouse.x, top - mouse.y)))
}
