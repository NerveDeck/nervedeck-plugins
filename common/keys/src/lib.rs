//! Pressing a keyboard shortcut from a plugin, for the few things with no other way (pasting).
//! The key codes are the ones NerveDeck itself uses. Not part of the SDK.
//!
//! Keystrokes are the last resort: use the app's or the OS's own interface first.

use nervedeck_sdk::{Error, Result};

/// Marks the input as injected, so NerveDeck never takes it for the user's own and re-fires a
/// trigger (Windows `dwExtraInfo`, macOS event source data; on Linux the device's name does it).
#[cfg_attr(target_os = "linux", allow(dead_code))]
const INJECTED_TAG: usize = 0x4B4E_4F42;
/// The Linux virtual keyboard's name.
#[cfg(target_os = "linux")]
const DEVICE: &str = "NerveDeck Plugin Keyboard";

#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // each OS reads its own column
struct Key {
    linux: u16,
    windows: u16,
    mac: u16,
}

#[cfg(target_os = "linux")]
macro_rules! code {
    ($name:ident) => {
        evdev::KeyCode::$name.0
    };
}
#[cfg(not(target_os = "linux"))]
macro_rules! code {
    ($name:ident) => {
        0
    };
}

const KEYS: &[(&[&str], Key)] = &[
    (&["ctrl", "control"], Key { linux: code!(KEY_LEFTCTRL), windows: 0x11, mac: 0x3b }),
    (&["alt", "opt", "option"], Key { linux: code!(KEY_LEFTALT), windows: 0x12, mac: 0x3a }),
    (&["shift"], Key { linux: code!(KEY_LEFTSHIFT), windows: 0x10, mac: 0x38 }),
    (&["win", "meta", "cmd", "command", "super"], Key { linux: code!(KEY_LEFTMETA), windows: 0x5b, mac: 0x37 }),
    (&["enter", "return"], Key { linux: code!(KEY_ENTER), windows: 0x0d, mac: 0x24 }),
    (&["esc", "escape"], Key { linux: code!(KEY_ESC), windows: 0x1b, mac: 0x35 }),
    (&["space"], Key { linux: code!(KEY_SPACE), windows: 0x20, mac: 0x31 }),
    (&["tab"], Key { linux: code!(KEY_TAB), windows: 0x09, mac: 0x30 }),
    (&["backspace"], Key { linux: code!(KEY_BACKSPACE), windows: 0x08, mac: 0x33 }),
    (&["del", "delete"], Key { linux: code!(KEY_DELETE), windows: 0x2e, mac: 0x75 }),
    (&["home"], Key { linux: code!(KEY_HOME), windows: 0x24, mac: 0x73 }),
    (&["end"], Key { linux: code!(KEY_END), windows: 0x23, mac: 0x77 }),
    (&["pgup", "pageup"], Key { linux: code!(KEY_PAGEUP), windows: 0x21, mac: 0x74 }),
    (&["pgdn", "pagedown"], Key { linux: code!(KEY_PAGEDOWN), windows: 0x22, mac: 0x79 }),
    (&["left"], Key { linux: code!(KEY_LEFT), windows: 0x25, mac: 0x7b }),
    (&["up"], Key { linux: code!(KEY_UP), windows: 0x26, mac: 0x7e }),
    (&["right"], Key { linux: code!(KEY_RIGHT), windows: 0x27, mac: 0x7c }),
    (&["down"], Key { linux: code!(KEY_DOWN), windows: 0x28, mac: 0x7d }),
    (&[".", "period"], Key { linux: code!(KEY_DOT), windows: 0xbe, mac: 0x2f }),
    (&[",", "comma"], Key { linux: code!(KEY_COMMA), windows: 0xbc, mac: 0x2b }),
    (&[";", "semicolon"], Key { linux: code!(KEY_SEMICOLON), windows: 0xba, mac: 0x29 }),
    (&["/", "slash"], Key { linux: code!(KEY_SLASH), windows: 0xbf, mac: 0x2c }),
    (&["`", "backtick", "grave"], Key { linux: code!(KEY_GRAVE), windows: 0xc0, mac: 0x32 }),
    (&["[", "lbracket"], Key { linux: code!(KEY_LEFTBRACE), windows: 0xdb, mac: 0x21 }),
    (&["]", "rbracket"], Key { linux: code!(KEY_RIGHTBRACE), windows: 0xdd, mac: 0x1e }),
    (&["-", "minus"], Key { linux: code!(KEY_MINUS), windows: 0xbd, mac: 0x1b }),
    (&["=", "equals"], Key { linux: code!(KEY_EQUAL), windows: 0xbb, mac: 0x18 }),
    (&["a"], Key { linux: code!(KEY_A), windows: 0x41, mac: 0x00 }),
    (&["b"], Key { linux: code!(KEY_B), windows: 0x42, mac: 0x0b }),
    (&["c"], Key { linux: code!(KEY_C), windows: 0x43, mac: 0x08 }),
    (&["d"], Key { linux: code!(KEY_D), windows: 0x44, mac: 0x02 }),
    (&["e"], Key { linux: code!(KEY_E), windows: 0x45, mac: 0x0e }),
    (&["f"], Key { linux: code!(KEY_F), windows: 0x46, mac: 0x03 }),
    (&["g"], Key { linux: code!(KEY_G), windows: 0x47, mac: 0x05 }),
    (&["h"], Key { linux: code!(KEY_H), windows: 0x48, mac: 0x04 }),
    (&["i"], Key { linux: code!(KEY_I), windows: 0x49, mac: 0x22 }),
    (&["j"], Key { linux: code!(KEY_J), windows: 0x4a, mac: 0x26 }),
    (&["k"], Key { linux: code!(KEY_K), windows: 0x4b, mac: 0x28 }),
    (&["l"], Key { linux: code!(KEY_L), windows: 0x4c, mac: 0x25 }),
    (&["m"], Key { linux: code!(KEY_M), windows: 0x4d, mac: 0x2e }),
    (&["n"], Key { linux: code!(KEY_N), windows: 0x4e, mac: 0x2d }),
    (&["o"], Key { linux: code!(KEY_O), windows: 0x4f, mac: 0x1f }),
    (&["p"], Key { linux: code!(KEY_P), windows: 0x50, mac: 0x23 }),
    (&["q"], Key { linux: code!(KEY_Q), windows: 0x51, mac: 0x0c }),
    (&["r"], Key { linux: code!(KEY_R), windows: 0x52, mac: 0x0f }),
    (&["s"], Key { linux: code!(KEY_S), windows: 0x53, mac: 0x01 }),
    (&["t"], Key { linux: code!(KEY_T), windows: 0x54, mac: 0x11 }),
    (&["u"], Key { linux: code!(KEY_U), windows: 0x55, mac: 0x20 }),
    (&["v"], Key { linux: code!(KEY_V), windows: 0x56, mac: 0x09 }),
    (&["w"], Key { linux: code!(KEY_W), windows: 0x57, mac: 0x0d }),
    (&["x"], Key { linux: code!(KEY_X), windows: 0x58, mac: 0x07 }),
    (&["y"], Key { linux: code!(KEY_Y), windows: 0x59, mac: 0x10 }),
    (&["z"], Key { linux: code!(KEY_Z), windows: 0x5a, mac: 0x06 }),
    (&["0"], Key { linux: code!(KEY_0), windows: 0x30, mac: 0x1d }),
    (&["1"], Key { linux: code!(KEY_1), windows: 0x31, mac: 0x12 }),
    (&["2"], Key { linux: code!(KEY_2), windows: 0x32, mac: 0x13 }),
    (&["3"], Key { linux: code!(KEY_3), windows: 0x33, mac: 0x14 }),
    (&["4"], Key { linux: code!(KEY_4), windows: 0x34, mac: 0x15 }),
    (&["5"], Key { linux: code!(KEY_5), windows: 0x35, mac: 0x17 }),
    (&["6"], Key { linux: code!(KEY_6), windows: 0x36, mac: 0x16 }),
    (&["7"], Key { linux: code!(KEY_7), windows: 0x37, mac: 0x1a }),
    (&["8"], Key { linux: code!(KEY_8), windows: 0x38, mac: 0x1c }),
    (&["9"], Key { linux: code!(KEY_9), windows: 0x39, mac: 0x19 }),
    (&["f1"], Key { linux: code!(KEY_F1), windows: 0x70, mac: 0x7a }),
    (&["f2"], Key { linux: code!(KEY_F2), windows: 0x71, mac: 0x78 }),
    (&["f3"], Key { linux: code!(KEY_F3), windows: 0x72, mac: 0x63 }),
    (&["f4"], Key { linux: code!(KEY_F4), windows: 0x73, mac: 0x76 }),
    (&["f5"], Key { linux: code!(KEY_F5), windows: 0x74, mac: 0x60 }),
    (&["f6"], Key { linux: code!(KEY_F6), windows: 0x75, mac: 0x61 }),
    (&["f7"], Key { linux: code!(KEY_F7), windows: 0x76, mac: 0x62 }),
    (&["f8"], Key { linux: code!(KEY_F8), windows: 0x77, mac: 0x64 }),
    (&["f9"], Key { linux: code!(KEY_F9), windows: 0x78, mac: 0x65 }),
    (&["f10"], Key { linux: code!(KEY_F10), windows: 0x79, mac: 0x6d }),
    (&["f11"], Key { linux: code!(KEY_F11), windows: 0x7a, mac: 0x67 }),
    (&["f12"], Key { linux: code!(KEY_F12), windows: 0x7b, mac: 0x6f }),
];

/// `"ctrl shift t"` → its keys. `mod` is Command on macOS and Ctrl elsewhere. One unknown name
/// fails the whole chord, so a typo never sends half of it.
fn chord(keys: &str) -> Result<Vec<Key>> {
    let found: Result<Vec<Key>> = keys
        .split_whitespace()
        .map(|token| {
            let mut name = token.to_ascii_lowercase();
            if name == "mod" {
                name = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }.into();
            }
            KEYS.iter().find(|(names, _)| names.contains(&name.as_str())).map(|(_, k)| *k).ok_or_else(|| Error::msg(format!("Unknown key {token}")))
        })
        .collect();
    match found? {
        keys if keys.is_empty() => Err(Error::msg("No keys to send")),
        keys => Ok(keys),
    }
}

/// Press the keys in order and release them in reverse.
pub fn send(keys: &str) -> Result {
    os::press(&chord(keys)?)
}

#[cfg(target_os = "linux")]
mod os {
    use super::{Key, DEVICE, KEYS};
    use nervedeck_sdk::{Error, Result};
    use std::sync::Mutex;
    use std::time::Duration;

    static KEYBOARD: Mutex<Option<evdev::uinput::VirtualDevice>> = Mutex::new(None);

    fn create() -> std::io::Result<evdev::uinput::VirtualDevice> {
        let mut keys = evdev::AttributeSet::<evdev::KeyCode>::new();
        for (_, key) in KEYS {
            keys.insert(evdev::KeyCode::new(key.linux));
        }
        let device = evdev::uinput::VirtualDevice::builder()?.name(DEVICE).with_keys(&keys)?.build()?;
        // The desktop picks up a new input device a moment later; keys sent before that are lost.
        std::thread::sleep(Duration::from_millis(250));
        Ok(device)
    }

    pub fn press(keys: &[Key]) -> Result {
        let mut slot = KEYBOARD.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(create().map_err(|e| Error::msg(format!("Can't create a virtual keyboard ({e}): it needs write access to /dev/uinput")))?);
        }
        let device = slot.as_mut().unwrap();
        let mut emit = |code: u16, value: i32| -> Result {
            device.emit(&[evdev::InputEvent::new(evdev::EventType::KEY.0, code, value)]).map_err(|e| Error::msg(e.to_string()))?;
            std::thread::sleep(Duration::from_millis(4));
            Ok(())
        };
        for key in keys {
            emit(key.linux, 1)?;
        }
        for key in keys.iter().rev() {
            emit(key.linux, 0)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod os {
    use super::{Key, INJECTED_TAG};
    use nervedeck_sdk::{Error, Result};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP};

    pub fn press(keys: &[Key]) -> Result {
        let event = |vk: u16, up: bool| -> INPUT {
            let mut input: INPUT = unsafe { std::mem::zeroed() };
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki = KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { 0 }, time: 0, dwExtraInfo: INJECTED_TAG };
            input
        };
        let events: Vec<INPUT> = keys.iter().map(|k| event(k.windows, false)).chain(keys.iter().rev().map(|k| event(k.windows, true))).collect();
        let sent = unsafe { SendInput(events.len() as u32, events.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != events.len() {
            return Err(Error::msg("Windows didn't take the keys (an administrator window in front blocks them)"));
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::{Key, INJECTED_TAG};
    use nervedeck_sdk::{Error, Result};
    use std::ffi::c_void;

    type Event = *mut c_void;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventCreateKeyboardEvent(source: *const c_void, keycode: u16, down: bool) -> Event;
        fn CGEventSetFlags(event: Event, flags: u64);
        fn CGEventSetIntegerValueField(event: Event, field: u32, value: i64);
        fn CGEventPost(tap: u32, event: Event);
        fn AXIsProcessTrusted() -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    const FIELD_SOURCE_USER_DATA: u32 = 42;

    /// Shift, Control, Option, Command.
    fn modifier(windows: u16) -> u64 {
        match windows {
            0x10 => 0x0002_0000,
            0x11 => 0x0004_0000,
            0x12 => 0x0008_0000,
            0x5B => 0x0010_0000,
            _ => 0,
        }
    }

    /// The flags a real keyboard sets on arrows (NumericPad + Fn) and on F-keys, Home, End and Page
    /// Up / Down (Fn); system shortcuts are matched against them.
    fn implicit(windows: u16) -> u64 {
        match windows {
            0x25..=0x28 => 0x00A0_0000,
            0x21..=0x24 | 0x70..=0x7B => 0x0080_0000,
            _ => 0,
        }
    }

    fn post(code: u16, down: bool, flags: u64) {
        unsafe {
            let event = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
            if event.is_null() {
                return;
            }
            CGEventSetFlags(event, flags);
            CGEventSetIntegerValueField(event, FIELD_SOURCE_USER_DATA, INJECTED_TAG as i64);
            CGEventPost(0, event);
            CFRelease(event);
        }
    }

    pub fn press(keys: &[Key]) -> Result {
        if !unsafe { AXIsProcessTrusted() } {
            return Err(Error::msg("Sending keys needs the Accessibility permission (System Settings ▸ Privacy & Security ▸ Accessibility)"));
        }
        let mut flags = 0;
        for key in keys {
            flags |= modifier(key.windows);
            post(key.mac, true, flags | implicit(key.windows));
        }
        for key in keys.iter().rev() {
            post(key.mac, false, flags | implicit(key.windows));
            flags &= !modifier(key.windows);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords() {
        let paste = chord("ctrl v").unwrap();
        assert_eq!(paste.iter().map(|k| k.windows).collect::<Vec<_>>(), vec![0x11, 0x56]);
        assert_eq!(chord("Ctrl Shift T").unwrap().len(), 3);
        assert!(chord("ctrl nope").is_err());
        assert!(chord("  ").is_err());
        assert_eq!(chord("mod v").unwrap().len(), 2);
    }
}
