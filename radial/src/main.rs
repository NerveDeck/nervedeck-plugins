//! The Radial Menu for NerveDeck: a ring of eight at the pointer. A device plugin without a device: it has
//! no actions, NerveDeck summons it with the user's shortcut and says what is on the ring, this draws it
//! and says what the user did.
//!
//! The main thread belongs to the window ([`window`]), the menu's logic has one of its own ([`session`]),
//! and the page (`web/`) only draws and follows the pointer.

mod session;
mod window;

use std::sync::mpsc::{channel, Sender};

use nervedeck_sdk::protocol::device::DeviceAttach;
use nervedeck_sdk::{device_plugin, stream_deck};
use serde_json::{json, Value};

use session::{Host, Msg, Said, Session};

/// The plugin's UUID, as in its Stream Deck `manifest.json`.
const UUID: &str = "com.nervedeck.radial";
/// There is one menu, and NerveDeck keeps its settings under this. The profiles of the old built-in
/// overlay wait for exactly this one.
const DEVICE: &str = "radial";
const NAME: &str = "Radial Menu";
/// NerveDeck's own profile type.
const LAYOUT: &str = "radial";

/// The plugin's `manifest.json` (Stream Deck format). The file is generated, never edited (a test holds it
/// to this): `radial --manifest` prints it.
fn manifest() -> Value {
    json!({
        "$schema": "https://schemas.elgato.com/streamdeck/plugins/manifest.json",
        "UUID": UUID,
        "Name": NAME,
        "Version": format!("{}.0", env!("CARGO_PKG_VERSION")),
        "Author": "NerveDeck",
        "Description": "A ring of actions at your mouse pointer, opened with a shortcut.",
        "Icon": "icons/app-icon",
        "SDKVersion": 2,
        "CodePath": "bin/radial.exe",
        "CodePathWin": "bin/radial.exe",
        "CodePathMac": "bin/radial-mac",
        "CodePathLinux": "bin/radial-linux",
        "OS": [
            { "Platform": "linux", "MinimumVersion": "1" },
            { "Platform": "mac", "MinimumVersion": "13" },
            { "Platform": "windows", "MinimumVersion": "10" }
        ],
        "Software": { "MinimumVersion": "7.1" },
        "Actions": [],
        "Devices": { "HostLayouts": [LAYOUT], "OnDemand": true },
    })
}

pub(crate) fn log(text: &str) {
    stream_deck::logger().info(text);
}

struct SdkHost;

impl Host for SdkHost {
    fn attach(&self) -> Result<(), String> {
        if !device_plugin::is_on_demand_supported() {
            return Err("it is too old for menus".into());
        }
        let menu = DeviceAttach { device_id: DEVICE.into(), layout: LAYOUT.into(), label: Some(NAME.into()), model: None };
        device_plugin::attach(&menu).map_err(|e| e.to_string())
    }

    fn command(&self, cmd: &str, params: Value) -> Result<Value, String> {
        device_plugin::command(DEVICE, cmd, params).map_err(|e| e.to_string())
    }

    fn log(&self, text: &str) {
        log(text);
    }
}

/// What the page says (`web/main.js`).
#[tauri::command]
fn say(what: Said, messages: tauri::State<'_, Sender<Msg>>) {
    let _ = messages.send(Msg::Page(what));
}

fn main() -> nervedeck_sdk::Result {
    if std::env::args().any(|a| a == "--manifest") {
        println!("{}", serde_json::to_string_pretty(&manifest()).unwrap());
        return Ok(());
    }
    window::prepare_environment();
    let (messages, inbox) = channel();
    let heard = messages.clone();
    device_plugin::on_event(move |event| {
        let _ = heard.send(Msg::Host(event));
    });
    stream_deck::connect()?;
    std::thread::spawn(|| {
        stream_deck::wait();
        std::process::exit(0);
    });
    let app = tauri::Builder::default()
        .manage(messages.clone())
        .invoke_handler(tauri::generate_handler![say])
        .setup(move |app| {
            // No Dock icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let window = window::Overlay::new(app.handle().clone(), messages);
            std::thread::spawn(move || {
                let session::Broken(why) = Session::new(SdkHost, window).run(inbox);
                stream_deck::logger().error(why);
                // Its log goes out on another thread.
                std::thread::sleep(std::time::Duration::from_millis(100));
                std::process::exit(1);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|e| nervedeck_sdk::Error::msg(format!("the menu can't start: {e}")))?;
    app.run(|_, event| {
        // The window is made anew now and then: having none is not the end.
        if let tauri::RunEvent::ExitRequested { api, code: None, .. } = event {
            api.prevent_exit();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_is_a_headless_plugins_with_a_menu() {
        let m = manifest();
        let parsed = nervedeck_sdk::contract::manifest::Manifest::parse(&m.to_string()).unwrap();
        assert_eq!(parsed.uuid, UUID);
        assert!(parsed.is_headless());
        assert!(parsed.runs_on("linux") && parsed.runs_on("mac") && parsed.runs_on("windows"));
    }

    /// The committed file the package is made from: write it again with `radial --manifest`.
    #[test]
    fn the_committed_manifest_is_the_generated_one() {
        let file: Value = serde_json::from_str(include_str!("../manifest.json")).unwrap();
        assert_eq!(file, manifest());
    }
}
