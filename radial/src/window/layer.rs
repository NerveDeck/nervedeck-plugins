//! The page as a `wlr-layer-shell` surface, through the gtk-layer-shell library.
//!
//! The library has to be loaded before libwayland is, which GTK brings in as the program starts. So
//! [`prepare`] starts the program again with it preloaded. Without the library the menu is the XWayland
//! window it is elsewhere.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::OnceLock;

use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;

use super::Area;

const LIBRARY: &str = "libgtk-layer-shell.so.0";
/// Set for the program that was started again, so it happens once.
const AGAIN: &str = "NERVEDECK_RADIAL_LAYER";

const OVERLAY: c_int = 3;
const EDGES: [c_int; 4] = [0, 1, 2, 3];
const NO_KEYBOARD: c_int = 0;

type Window = *mut gtk::ffi::GtkWindow;

struct Api {
    is_supported: unsafe extern "C" fn() -> c_int,
    init: unsafe extern "C" fn(Window),
    set_namespace: unsafe extern "C" fn(Window, *const c_char),
    set_layer: unsafe extern "C" fn(Window, c_int),
    set_anchor: unsafe extern "C" fn(Window, c_int, c_int),
    set_exclusive_zone: unsafe extern "C" fn(Window, c_int),
    set_keyboard_mode: unsafe extern "C" fn(Window, c_int),
    set_monitor: unsafe extern "C" fn(Window, *mut gtk::gdk::ffi::GdkMonitor),
}

static API: OnceLock<Api> = OnceLock::new();

fn load() -> Option<Api> {
    let name = CString::new(LIBRARY).ok()?;
    // SAFETY: a preloaded library, found by its name; it is never closed, and the signatures are those of
    // its header.
    unsafe {
        let handle = libc::dlopen(name.as_ptr(), libc::RTLD_NOW);
        if handle.is_null() {
            return None;
        }
        let find = |symbol: &CStr| -> Option<*mut c_void> {
            let found = libc::dlsym(handle, symbol.as_ptr());
            (!found.is_null()).then_some(found)
        };
        macro_rules! get {
            ($symbol:literal) => {
                std::mem::transmute(find($symbol)?)
            };
        }
        Some(Api {
            is_supported: get!(c"gtk_layer_is_supported"),
            init: get!(c"gtk_layer_init_for_window"),
            set_namespace: get!(c"gtk_layer_set_namespace"),
            set_layer: get!(c"gtk_layer_set_layer"),
            set_anchor: get!(c"gtk_layer_set_anchor"),
            set_exclusive_zone: get!(c"gtk_layer_set_exclusive_zone"),
            set_keyboard_mode: get!(c"gtk_layer_set_keyboard_mode"),
            set_monitor: get!(c"gtk_layer_set_monitor"),
        })
    }
}

/// The system's library, else one that was put beside the program.
fn library() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(LIBRARY)));
    ["/usr/lib", "/usr/lib64", "/usr/lib/x86_64-linux-gnu"].iter().map(|d| PathBuf::from(d).join(LIBRARY)).chain(beside).find(|p| p.exists())
}

/// Called while there is one thread. True: this program has the library and draws on a layer.
pub fn prepare() -> bool {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() || std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }
    if let Some(before) = std::env::var_os(AGAIN) {
        // What was preloaded is ours alone: the web page's processes don't get it.
        // SAFETY: nothing else runs yet.
        unsafe {
            match before.as_bytes() {
                [] => std::env::remove_var("LD_PRELOAD"),
                _ => std::env::set_var("LD_PRELOAD", &before),
            }
            std::env::remove_var(AGAIN);
        }
        return load().map(|api| API.set(api).is_ok()).unwrap_or(false);
    }
    let Some(library) = library() else {
        eprintln!("The Radial Menu on Hyprland needs gtk-layer-shell ({LIBRARY}); without it the menu takes no input");
        return false;
    };
    let before = std::env::var_os("LD_PRELOAD").unwrap_or_default();
    let mut preload = library.into_os_string();
    if !before.is_empty() {
        preload.push(":");
        preload.push(&before);
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let failed = std::process::Command::new(exe).args(std::env::args_os().skip(1)).env("LD_PRELOAD", preload).env(AGAIN, before).exec();
    eprintln!("The Radial Menu could not start again with {LIBRARY}: {failed}");
    false
}

pub fn active() -> bool {
    API.get().is_some()
}

/// Make `window` a layer over the whole of a display, which takes no keyboard.
pub fn make(window: &gtk::Window) {
    let Some(api) = API.get() else { return };
    // It may only become one before it has a surface.
    window.unrealize();
    let w: Window = window.to_glib_none().0;
    // SAFETY: a live window, on the main thread.
    unsafe {
        if (api.is_supported)() == 0 {
            crate::log("this compositor has no layer shell");
        }
        (api.init)(w);
        (api.set_namespace)(w, c"nervedeck-radial".as_ptr());
        (api.set_layer)(w, OVERLAY);
        for edge in EDGES {
            (api.set_anchor)(w, edge, 1);
        }
        // Over the panels too, not between them.
        (api.set_exclusive_zone)(w, -1);
        (api.set_keyboard_mode)(w, NO_KEYBOARD);
    }
    // One that can't be resized keeps the size of the first display it was on.
    window.set_resizable(true);
    window.realize();
}

/// Put it on the display the pointer is on; returns that display.
pub fn place(window: &gtk::Window, at: Option<(f64, f64)>) -> Option<Area> {
    let api = API.get()?;
    let display = gtk::gdk::Display::default()?;
    let monitor = at.and_then(|(x, y)| display.monitor_at_point(x as i32, y as i32)).or_else(|| display.monitor(0))?;
    // SAFETY: a live window and monitor, on the main thread.
    unsafe { (api.set_monitor)(window.to_glib_none().0, monitor.to_glib_none().0) };
    let g = monitor.geometry();
    // The page is as large as this display from its first frame on.
    window.set_size_request(g.width(), g.height());
    window.resize(g.width(), g.height());
    Some(Area { x: g.x().into(), y: g.y().into(), w: g.width().into(), h: g.height().into() })
}

/// Tauri's own switch doesn't undo itself on Wayland, so the surface's input region is set here.
pub fn clicks(window: &gtk::Window, take: bool) {
    let nothing = gtk::cairo::Region::create();
    window.input_shape_combine_region((!take).then_some(&nothing));
    // Wayland takes the new region with the next frame.
    window.queue_draw();
}
