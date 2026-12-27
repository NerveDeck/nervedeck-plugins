//! Linux: Wayland lets no app place its own window or read the pointer, and tiling compositors tile every
//! new one. So the page runs through XWayland, in an **override-redirect** window: no window manager
//! looks after it, so it appears exactly where it is put, has no frame and no taskbar entry, and never
//! gets the focus. The pointer reaches it like any other.
//!
//! **Hyprland** gives such a window neither the pointer's place nor, reliably, its movement and clicks. There
//! the page is a Wayland layer-shell surface over the whole display instead ([`layer`]): over everything,
//! never focused, with the pointer like any other surface, and Hyprland says where the pointer is.
//!
//! A game that has captured the mouse keeps it for as long as its window has the focus. Over a full-screen
//! app a second, invisible window therefore takes the focus ([`take_focus`]); hiding that one hands it back.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use nervedeck_sdk::os::{pointer as os_pointer, window as os_window};
use tauri::{AppHandle, Manager, Wry, WebviewWindow, WebviewWindowBuilder};

use super::{on_main, Area};

#[path = "layer.rs"]
mod layer;
use crate::session::{Msg, Place};

/// WebKitGTK gives memory back only when the system runs short of it: its process grew from 150 to 250 MB
/// in 180 openings.
pub const GROWS: bool = true;

#[derive(Default)]
pub struct Side {
    /// The invisible window has the focus of the app below.
    took: Arc<AtomicBool>,
}

/// Called first thing in `main`: GTK and WebKit read these once, and they may only be set while there is
/// one thread. The plugin starts no programs, so nothing else inherits them.
pub fn prepare_environment() {
    let set = |name: &str, value: &str| {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::set_var(name, value) }
    };
    let unset = |name: &str| std::env::var_os(name).is_none();
    if layer::prepare() {
        set("GDK_BACKEND", "wayland");
    } else if unset("DISPLAY") {
        eprintln!("The Radial Menu needs X11 or XWayland: DISPLAY is not set");
        std::process::exit(1);
    } else {
        set("GDK_BACKEND", "x11");
    }
    // glibc gives every thread memory of its own and keeps what it frees. The page's process has 25 threads
    // and grew by 4 MB per opening, by 1.5 MB with two of these.
    if unset("MALLOC_ARENA_MAX") {
        set("MALLOC_ARENA_MAX", "2");
    }
    // WebKit hands over its frames in GPU buffers, which fails on NVIDIA's driver under XWayland (a black
    // window). Without that renderer it drops parts of a transparent page as it repaints. So there, and
    // only there, frames go through shared memory: that copies each one through the CPU.
    let nvidia = ["/sys/module/nvidia", "/proc/driver/nvidia/version"].iter().any(|p| std::path::Path::new(p).exists());
    if nvidia && unset("WEBKIT_DMABUF_RENDERER_FORCE_SHM") && unset("WEBKIT_DISABLE_DMABUF_RENDERER") {
        set("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "1");
    }
}

pub fn builder<'a>(b: WebviewWindowBuilder<'a, Wry, AppHandle>, _: &AppHandle) -> WebviewWindowBuilder<'a, Wry, AppHandle> {
    b
}

pub fn made(win: &WebviewWindow, side: &mut Side, messages: Sender<Msg>) {
    let (w, app, took) = (win.clone(), win.app_handle().clone(), side.took.clone());
    if layer::active() {
        on_main(&app, move || {
            if let Ok(g) = w.gtk_window() {
                layer::make(g.upcast_ref());
            }
        });
        return;
    }
    on_main(&app, move || {
        make_catcher(took, messages);
        let Ok(g) = w.gtk_window() else { return };
        g.set_type_hint(gtk::gdk::WindowTypeHint::PopupMenu);
        g.set_accept_focus(false);
        g.set_focus_on_map(false);
        g.set_skip_pager_hint(true);
        // Its X window has to exist for this, and not be shown yet.
        g.realize();
        if let Some(x) = g.window() {
            x.set_override_redirect(true);
        }
    });
}

/// Destroying the window leaves its page's process behind (Tauri still holds the view), so that ends first.
pub fn destroy(win: &WebviewWindow) {
    let w = win.clone();
    let asked = win.with_webview(move |view| {
        use webkit2gtk::WebViewExt;
        view.inner().terminate_web_process();
        let _ = w.destroy();
    });
    if asked.is_err() {
        let _ = win.destroy();
    }
}

pub fn place(win: &WebviewWindow, side: &mut Side) -> Place {
    let app = win.app_handle();
    if layer::active() {
        let (at, w) = (pointer_now(), win.clone());
        let found = on_main(app, move || w.gtk_window().ok().and_then(|g| layer::place(g.upcast_ref(), at))).flatten();
        return found.map_or(Place { at: super::MIDDLE, known: false, stale: None }, |area| match at {
            Some(at) => area.place(at),
            None => Place { at: super::MIDDLE, known: false, stale: None },
        });
    }
    // Both ask the compositor, which takes a moment.
    let (front, mut at) = std::thread::scope(|s| {
        let front = s.spawn(os_window::foreground);
        let at = pointer_now();
        (front.join().ok().flatten(), at)
    });
    // X only knows it while it is over an X window, and otherwise says where it last was over one.
    let in_x = || app.cursor_position().ok().map(|p| (p.x, p.y));
    if front.is_some_and(|f| f.state.fullscreen) && take_focus(app, side, at.or_else(in_x).unwrap_or_default()) {
        // A game puts the pointer somewhere else as it lets go of it: the menu opens where it ends up.
        at = pointer_now();
    }
    let x = in_x();
    let guess = at.or(x).unwrap_or_default();
    let area = work_area(app, guess);
    let _ = win.set_size(tauri::PhysicalSize::new(area.w as u32, area.h as u32));
    let _ = win.set_position(tauri::PhysicalPosition::new(area.x as i32, area.y as i32));
    let place = area.place(guess);
    Place { known: place.known && at.is_some(), stale: x.filter(|x| at != Some(*x)).and_then(|x| area.within(x)), ..place }
}

/// Whether clicks and the pointer are the menu's, or go through to what is below.
pub fn clicks(win: &WebviewWindow, take: bool) {
    if !layer::active() {
        let _ = win.set_ignore_cursor_events(!take);
        return;
    }
    let w = win.clone();
    let _ = win.run_on_main_thread(move || {
        if let Ok(g) = w.gtk_window() {
            layer::clicks(g.upcast_ref(), take);
        }
    });
}

pub fn show(win: &WebviewWindow, _: &mut Side, _: bool) {
    let _ = win.show();
    if layer::active() {
        return;
    }
    let w = win.clone();
    let _ = win.run_on_main_thread(move || {
        // Nobody else raises a window like this one.
        if let Some(x) = w.gtk_window().ok().and_then(|g| g.window()) {
            x.raise();
        }
    });
}

pub fn hide(win: &WebviewWindow, side: &mut Side, _refocus: bool) {
    // First: the page's window never had the focus, and what was chosen waits for it.
    if side.took.swap(false, Ordering::SeqCst) {
        on_main(win.app_handle(), || {
            with_catcher(|w| w.hide());
            flush();
        });
    }
    let _ = win.hide();
}

/// Asking the compositor takes longer than the page's own events do.
pub fn pointer(_: &Side) -> Option<(f64, f64)> {
    None
}

/// The pointer, in pixels of the X screen, if the desktop says where it is.
fn pointer_now() -> Option<(f64, f64)> {
    os_pointer::position().ok()
}

fn work_area(app: &AppHandle, (x, y): (f64, f64)) -> Area {
    let found = app.monitor_from_point(x, y).ok().flatten().or_else(|| app.primary_monitor().ok().flatten()).or_else(|| app.available_monitors().ok()?.into_iter().next());
    let Some(m) = found else { return Area { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 } };
    let (work, position, size) = (m.work_area(), m.position(), m.size());
    // Some desktops say nothing of one.
    if work.size.width == 0 || work.size.height == 0 {
        return Area { x: position.x.into(), y: position.y.into(), w: size.width.into(), h: size.height.into() };
    }
    Area { x: work.position.x.into(), y: work.position.y.into(), w: work.size.width.into(), h: work.size.height.into() }
}

// ── The invisible window that takes the focus ───────────────────────────────

thread_local! {
    /// On the main thread only.
    static CATCHER: RefCell<Option<gtk::Window>> = const { RefCell::new(None) };
}

fn with_catcher<T>(f: impl FnOnce(&gtk::Window) -> T) -> Option<T> {
    CATCHER.with(|c| c.borrow().as_ref().map(f))
}

fn flush() {
    if let Some(d) = gtk::gdk::Display::default() {
        d.flush();
    }
}

fn make_catcher(took: Arc<AtomicBool>, messages: Sender<Msg>) {
    CATCHER.with(|c| {
        c.borrow_mut().get_or_insert_with(|| {
            let w = gtk::Window::new(gtk::WindowType::Toplevel);
            w.set_title("NerveDeck");
            w.set_decorated(false);
            w.set_resizable(false);
            // KWin doesn't activate a lone utility window, and tiling ones let a dialog float.
            w.set_type_hint(gtk::gdk::WindowTypeHint::Dialog);
            w.set_skip_taskbar_hint(true);
            w.set_skip_pager_hint(true);
            w.set_keep_above(true);
            // Nothing is painted. KWin ignores the opacity by itself (a grey square stayed).
            if let Some(visual) = WidgetExt::screen(&w).and_then(|s| s.rgba_visual()) {
                w.set_visual(Some(&visual));
            }
            w.set_app_paintable(true);
            w.connect_draw(|_, _| gtk::glib::Propagation::Stop);
            w.set_opacity(0.0);
            // An empty GTK window is 200 x 200 otherwise.
            w.set_default_size(1, 1);
            w.set_size_request(1, 1);
            w.resize(1, 1);
            w.connect_focus_out_event(move |_, _| {
                // Not when the menu gave it back itself.
                if took.load(Ordering::SeqCst) {
                    let _ = messages.send(Msg::FocusLost);
                }
                gtk::glib::Propagation::Proceed
            });
            w.realize();
            w
        });
    });
}

/// Take the focus from the full-screen app below, and wait until it has let go of the pointer.
fn take_focus(app: &AppHandle, side: &Side, (x, y): (f64, f64)) -> bool {
    /// A desktop that refused it this often is not waited for again.
    const REFUSALS: u32 = 3;
    static REFUSED: AtomicU32 = AtomicU32::new(0);

    side.took.store(true, Ordering::SeqCst);
    on_main(app, move || {
        with_catcher(|w| w.move_(x as i32, y as i32));
        ask_for_focus();
        // What the app below receives after our time was read makes this request the older one: ask again.
        let tries = std::cell::Cell::new(0);
        gtk::glib::timeout_add_local(Duration::from_millis(40), move || {
            tries.set(tries.get() + 1);
            if tries.get() > 5 || with_catcher(|w| !w.is_visible() || w.is_active()).unwrap_or(true) {
                return gtk::glib::ControlFlow::Break;
            }
            ask_for_focus();
            gtk::glib::ControlFlow::Continue
        });
    });
    if REFUSED.load(Ordering::Relaxed) >= REFUSALS {
        return true;
    }
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        if on_main(app, || with_catcher(|w| w.is_active())).flatten() == Some(true) {
            REFUSED.store(0, Ordering::Relaxed);
            // The app lets go with its next frame.
            std::thread::sleep(Duration::from_millis(50));
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    REFUSED.fetch_add(1, Ordering::Relaxed);
    crate::log("the window manager did not give the menu the focus");
    true
}

/// The window manager refuses a request that is older than the user's last input in the app that has the
/// focus, and GTK gives none a time when it first shows the window.
fn ask_for_focus() {
    with_catcher(|w| {
        let Some(x) = w.window().and_then(|x| x.downcast::<gdkx11::X11Window>().ok()) else { return };
        let now = gdkx11::functions::x11_get_server_time(&x);
        x.set_user_time(now);
        w.present_with_time(now);
        flush();
    });
}
