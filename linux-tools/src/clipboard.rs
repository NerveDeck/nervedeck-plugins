//! Setting the clipboard through the desktop's own clipboard owner (Klipper on Plasma, the
//! NerveDeck extension on GNOME) and pasting it.

use nervedeck_sdk::{json, Result};
use linux_desktop::{bus, desktop, Desktop};

const KLIPPER: (&str, &str, &str) = ("org.kde.klipper", "/klipper", "org.kde.klipper.klipper");

pub fn set_text(text: &str) -> Result {
    match desktop() {
        Desktop::Kde => Ok(bus::call0(&bus::session()?, KLIPPER.0, KLIPPER.1, KLIPPER.2, "setClipboardContents", &(text,))?),
        Desktop::Gnome => Ok(linux_desktop::gnome::call("clipboard-set", &json!({ "text": text })).map(|_| ())?),
        Desktop::Other => Err(linux_desktop::unsupported()),
    }
}

/// Paste into the focused app. Linux has no app-independent paste request (Wayland lets no
/// client act on another's text field), so this presses Ctrl+V, the paste chord GTK, Qt,
/// Electron and browser apps share. Terminals paste with Ctrl+Shift+V instead.
pub fn paste() -> Result {
    // Give the clipboard owner a moment to announce the new selection before the app reads it.
    std::thread::sleep(std::time::Duration::from_millis(60));
    plugin_keys::send("ctrl v")
}
