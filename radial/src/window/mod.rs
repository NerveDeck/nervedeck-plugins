//! The menu's window: one web page without a background, over the work area of the display the pointer
//! is on. It is made once and kept, so opening is only placing and showing it.
//!
//! What differs per OS (placing it, keeping the focus where it was, finding the pointer) is in one file
//! each, with the same functions.

use std::sync::mpsc::Sender;
use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, Emitter, EventTarget, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::session::{Msg, Place, Screen};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows.rs"]
mod sys;

pub use sys::prepare_environment;

/// The window, and the only listener of the page's event.
pub const LABEL: &str = "ring";
const EVENT: &str = "menu";

/// A rectangle, in the units the OS places windows in.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Area {
    /// Where `at` is in it (0 to 1), if it is.
    fn within(&self, (x, y): (f64, f64)) -> Option<(f64, f64)> {
        let (fx, fy) = ((x - self.x) / self.w, (y - self.y) / self.h);
        ((0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy)).then_some((fx, fy))
    }

    /// The same; a pointer that is outside (on a panel) counts as the middle.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    fn fraction(&self, at: (f64, f64)) -> (f64, f64) {
        self.within(at).unwrap_or(MIDDLE)
    }

    /// The menu opens at the pointer, which is at `at`.
    fn place(&self, at: (f64, f64)) -> Place {
        let within = self.within(at);
        Place { at: within.unwrap_or(MIDDLE), known: within.is_some(), stale: None }
    }
}

const MIDDLE: (f64, f64) = (0.5, 0.5);

pub struct Overlay {
    app: AppHandle,
    sys: sys::Side,
    messages: Sender<Msg>,
}

impl Overlay {
    pub fn new(app: AppHandle, messages: Sender<Msg>) -> Overlay {
        Overlay { app, sys: Default::default(), messages }
    }

    fn window(&self) -> Option<WebviewWindow> {
        self.app.get_webview_window(LABEL)
    }
}

/// Run `f` on the main thread, where windows live, and wait for it (not for ever: it may hang).
#[cfg(not(windows))]
fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, wait) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = done.send(f());
    })
    .ok()?;
    wait.recv_timeout(Duration::from_millis(500)).ok()
}

impl Screen for Overlay {
    const GROWS: bool = sys::GROWS;

    fn build(&mut self) -> Result<(), String> {
        if let Some(old) = self.window() {
            sys::destroy(&old);
            // It goes in its own time, and two can't have the same name.
            for _ in 0..100 {
                if self.window().is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let builder = WebviewWindowBuilder::new(&self.app, LABEL, WebviewUrl::App("index.html".into()))
            .title("NerveDeck Radial Menu")
            .transparent(true)
            .decorations(false)
            .shadow(false)
            .resizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            // Never in front of the app below by itself.
            .focused(false)
            .focusable(false)
            .visible(false)
            // It keeps nothing: no cache, no cookies, no storage.
            .incognito(true)
            .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
            .inner_size(600.0, 600.0)
            .position(-20000.0, -20000.0);
        let win = sys::builder(builder, &self.app).build().map_err(|e| e.to_string())?;
        sys::made(&win, &mut self.sys, self.messages.clone());
        let _ = win.set_ignore_cursor_events(true);
        // On the screen, but far off it, until the page is ready: it then draws its first ring as fast as
        // the later ones.
        sys::show(&win, &mut self.sys, false);
        Ok(())
    }

    fn place(&mut self) -> Place {
        self.window().map_or(Place { at: MIDDLE, known: false, stale: None }, |win| sys::place(&win, &mut self.sys))
    }

    fn show(&mut self) {
        if let Some(win) = self.window() {
            sys::show(&win, &mut self.sys, true);
        }
    }

    fn take_clicks(&mut self) {
        if let Some(win) = self.window() {
            let _ = win.set_ignore_cursor_events(false);
        }
    }

    fn pointer(&self) -> Option<(f64, f64)> {
        sys::pointer(&self.sys)
    }

    fn hide(&mut self, refocus: bool) {
        if let Some(win) = self.window() {
            let _ = win.set_ignore_cursor_events(true);
            sys::hide(&win, &mut self.sys, refocus);
        }
    }

    fn tell(&self, what: Value) {
        let _ = self.app.emit_to(EventTarget::webview_window(LABEL), EVENT, what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_a_part_of_the_display_it_is_on() {
        let second = Area { x: 2560.0, y: 360.0, w: 1920.0, h: 1040.0 };
        assert_eq!(second.fraction((2560.0 + 480.0, 360.0 + 520.0)), (0.25, 0.5));
        assert_eq!(second.fraction((100.0, 400.0)), MIDDLE);
        assert_eq!(second.place((2560.0, 360.0)), Place { at: (0.0, 0.0), known: true, stale: None });
        assert_eq!(second.place((100.0, 400.0)), Place { at: MIDDLE, known: false, stale: None });
    }
}
