//! sd-devices for NerveDeck: a device plugin for one vendor's decks, every model. No actions: it
//! brings the hardware (keys, display strips, dials), speaks USB to it, and turns what NerveDeck
//! shows into pictures. The models are a table (`spec.rs`); the logic is the same for all.
mod device;
mod manager;
mod model;
mod preview;
mod session;
mod spec;
mod usb;

use std::sync::Arc;

use nervedeck_sdk::{device_plugin, stream_deck};

use manager::{Bus, Manager, NoBus};
use session::SdkHost;

/// The plugin's UUID, as in its Stream Deck `manifest.json`.
const UUID: &str = "com.nervedeck.sd-devices";

/// The title font: DejaVu Sans (free licence, see assets/DejaVuSans-LICENSE.txt).
static FONT: &[u8] = include_bytes!("../assets/DejaVuSans.ttf");

/// The plugin's `manifest.json` (Stream Deck format, no actions): the layouts of every model come from the
/// table in `spec.rs`, so the file is generated, never edited (a test holds it to this).
/// `sd-devices --manifest` prints it.
fn manifest() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://schemas.elgato.com/streamdeck/plugins/manifest.json",
        "UUID": UUID,
        "Name": "sd-devices",
        "Version": format!("{}.0", env!("CARGO_PKG_VERSION")),
        "Author": "NerveDeck",
        "Description": "Use this vendor's deck devices: their keys, display strips and dials.",
        "Icon": "icons/app-icon",
        "SDKVersion": 2,
        "CodePath": "bin/sd-devices.exe",
        "CodePathWin": "bin/sd-devices.exe",
        "CodePathMac": "bin/sd-devices-mac",
        "CodePathLinux": "bin/sd-devices-linux",
        "OS": [
            { "Platform": "linux", "MinimumVersion": "1" },
            { "Platform": "mac", "MinimumVersion": "13" },
            { "Platform": "windows", "MinimumVersion": "10" }
        ],
        "Software": { "MinimumVersion": "6.4" },
        "Actions": [],
        "Devices": { "Layouts": spec::layouts() },
    })
}

/// Scan the HID bus for as long as the plugin runs. Attaching a device needs the host, so this
/// starts once the plugin is registered.
fn scan(manager: Arc<Manager>) {
    std::thread::spawn(move || {
        // A machine without HID support finds nothing.
        let mut bus: Box<dyn Bus> = match usb::UsbBus::new() {
            Ok(b) => Box::new(b),
            Err(e) => {
                stream_deck::logger().warn(format!("usb: {e}"));
                Box::new(NoBus)
            }
        };
        loop {
            let m = manager.clone();
            for dev in bus.scan(&|id| m.is_known(id)) {
                manager.add(dev, Arc::new(SdkHost), nervedeck_sdk::render::FontRef::try_from_slice(FONT).ok());
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });
}

fn main() -> nervedeck_sdk::Result {
    if std::env::args().any(|a| a == "--manifest") {
        println!("{}", serde_json::to_string_pretty(&manifest()).unwrap());
        return Ok(());
    }
    let manager = Arc::new(Manager::default());
    let events = manager.clone();
    device_plugin::on_event(move |ev| events.on_event(&ev, &SdkHost));
    stream_deck::connect()?;
    scan(manager.clone());
    stream_deck::wait();
    manager.show_logos();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_is_a_stream_deck_manifest_with_every_models_layout_and_no_actions() {
        let m = manifest();
        let parsed = nervedeck_sdk::contract::manifest::Manifest::parse(&m.to_string()).unwrap();
        assert_eq!(parsed.uuid, UUID);
        assert!(parsed.is_headless());
        assert!(parsed.runs_on("linux") && parsed.runs_on("mac") && parsed.runs_on("windows"));
        let ids: Vec<_> = m["Devices"]["Layouts"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(ids, spec::layouts().iter().map(|l| l.id.clone()).collect::<Vec<_>>());
        // Only the contract's kinds: keys (and what the host lays out), dials in the slots.
        let text = m["Devices"].to_string();
        for old in ["button", "toggle", "hold", "slider", "dynamic_wheel"] {
            assert!(!text.contains(&format!("\"{old}\"")), "{old}");
        }
    }

    /// The committed file the package is made from: write it again with `sd-devices --manifest`.
    #[test]
    fn the_committed_manifest_is_the_generated_one() {
        let file: serde_json::Value = serde_json::from_str(include_str!("../manifest.json")).unwrap();
        assert_eq!(file, manifest());
    }

    #[test]
    fn the_font_loads() {
        assert!(nervedeck_sdk::render::FontRef::try_from_slice(FONT).is_ok());
    }
}
