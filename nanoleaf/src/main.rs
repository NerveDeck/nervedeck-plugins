//! Nanoleaf: power, brightness, color temperature, color and effects for Nanoleaf panels and
//! lightstrips, over the device's local OpenAPI. Devices are paired from the settings page.

mod leaf;

use nervedeck_sdk::stream_deck::{self, ui};
use leaf::Device;
use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(3);
const ALL: &str = "__all__";

/// The addresses paired so far, kept in the plugin's data folder.
fn paired_addresses() -> Vec<String> {
    std::fs::read_to_string(nervedeck_sdk::data_file("paired.json")).ok().and_then(|t| plugin_kit::serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Paired devices (a token per address in the credential store).
fn paired() -> Vec<Device> {
    paired_addresses().into_iter().filter_map(|addr| nervedeck_sdk::secrets::get(&leaf::token_key(&addr)).map(|token| Device { addr, token })).collect()
}

fn targets(inputs: &Value) -> Result<Vec<Device>> {
    let all = paired();
    if all.is_empty() {
        return Err(Error::msg("Pair a Nanoleaf device in the settings page"));
    }
    let pick = inputs["device"].as_str().unwrap_or(ALL);
    if pick.is_empty() || pick == ALL {
        return Ok(all);
    }
    let one: Vec<Device> = all.into_iter().filter(|d| d.addr == pick).collect();
    if one.is_empty() {
        return Err(Error::msg(format!("{pick} isn't paired: pair it again")));
    }
    Ok(one)
}

/// Effects of the first targeted device.
fn effects(inputs: &Value) -> Result<Vec<String>> {
    targets(inputs)?[0].effects()
}

fn first(inputs: &Value) -> Result<Value> {
    targets(inputs)?[0].info()
}

fn set_all(inputs: &Value, state: Value) -> Result<()> {
    for d in targets(inputs)? {
        d.set(state.clone())?;
    }
    Ok(())
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

/// Tell the settings page (and the log) how pairing goes.
fn status(text: &str) {
    stream_deck::logger().info(text);
    ui::send_to_property_inspector(json!({"event": "status", "text": text}));
}

/// Find the devices (mDNS plus typed addresses) and pair with each one in pairing mode.
fn pair() -> Result {
    let mut all: Vec<String> = plugin_kit::global("addresses").split([',', ' ', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    for a in leaf::discover(Duration::from_secs(3)) {
        if !all.contains(&a) {
            all.push(a);
        }
    }
    if all.is_empty() {
        return Err(Error::msg("No Nanoleaf device found. Make sure it is on and on the same network as this computer, or type its address (Nanoleaf app ▸ device ▸ Settings ▸ Device Info)."));
    }
    status(&format!("Found {}. Hold the power button of each device for 5–7 seconds, until its lights flash.", all.join(", ")));
    // Devices paired before keep their tokens; a device paired now replaces its own.
    let mut paired = paired_addresses();
    let mut new = vec![];
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end && new.len() < all.len() {
        for a in &all {
            if new.contains(a) {
                continue;
            }
            match leaf::pair(a) {
                Ok(token) => {
                    nervedeck_sdk::secrets::set(&leaf::token_key(a), &token)?;
                    status(&format!("Paired with {a}"));
                    new.push(a.clone());
                    if !paired.contains(a) {
                        paired.push(a.clone());
                    }
                }
                Err(e) if e.message() == leaf::NOT_PAIRING => {}
                Err(e) => status(&format!("{a}: {}", e.message())),
            }
        }
        // Once one device paired, stop 15 seconds into the window instead of waiting a whole minute
        // for devices the user doesn't mean to pair.
        if !new.is_empty() && Instant::now() + Duration::from_secs(45) > end {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    if new.is_empty() {
        return Err(Error::msg("No device was put in pairing mode within a minute. Hold the device's power button for 5–7 seconds until its lights flash, then pair again."));
    }
    nervedeck_sdk::write_private("paired.json", &json!(paired).to_string())?;
    status(&format!("Paired: {}", paired.join(", ")));
    plugin_kit::refresh();
    Ok(())
}

/// One pairing at a time, away from the event thread.
fn start_pairing() {
    static PAIRING: AtomicBool = AtomicBool::new(false);
    if PAIRING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(e) = pair() {
            status(e.message());
        }
        PAIRING.store(false, Ordering::SeqCst);
    });
}

fn brightness_dial() -> Act {
    let now = |s: &Value| -> Result<f64> { Ok(first(s)?["state"]["brightness"]["value"].as_f64().unwrap_or(0.0)) };
    Act::default()
        .turn(move |s, ticks| {
            let target = (now(s)? + step(s, 5.0) * ticks as f64).round().clamp(0.0, 100.0);
            set_all(s, json!({"on": {"value": target > 0.0}, "brightness": {"value": target as i64, "duration": 0}}))
        })
        .show(POLL, move |s| Ok(Show::percent(now(s)?)))
}

fn temperature_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let ct = first(s)?["state"]["ct"].clone();
            let (lo, hi) = (ct["min"].as_f64().unwrap_or(1200.0), ct["max"].as_f64().unwrap_or(6500.0));
            let target = (ct["value"].as_f64().unwrap_or(4000.0) + step(s, 100.0) * ticks as f64).round().clamp(lo, hi);
            set_all(s, json!({"ct": {"value": target as i64}}))
        })
        .show(POLL, |s| {
            let kelvin = first(s)?["state"]["ct"]["value"].as_i64().unwrap_or(4000);
            Ok(Show { level: Some((kelvin as f64 - 1200.0) / 53.0), ..Show::value(format!("{kelvin}K")) })
        })
}

fn effect() -> Act {
    Act::default()
        .press(|s| {
            let name = s["effect"].as_str().unwrap_or("");
            if name.is_empty() {
                return Err(Error::msg("Choose an effect"));
            }
            for d in targets(s)? {
                d.select_effect(name)?;
            }
            Ok(())
        })
        .show(POLL, |s| {
            let current = first(s)?["effects"]["select"].as_str().unwrap_or("").to_string();
            let icon = if current == s["effect"].as_str().unwrap_or("") { "sparkles" } else { "sparkle" };
            Ok(Show { image: Some(format!("icons/keys/{icon}")), ..Default::default() })
        })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.nanoleaf", include_str!("../defaults.json"))
        .action(
            "power",
            Act::default()
                .press(|s| {
                    let on = first(s)?["state"]["on"]["value"] != true;
                    set_all(s, json!({"on": {"value": on}}))
                })
                .show(POLL, |s| Ok(Show::state(first(s)?["state"]["on"]["value"] == true))),
        )
        .action("brightness-dial", brightness_dial())
        .action("temperature-dial", temperature_dial())
        .action(
            "set-color",
            Act::default().press(|s| {
                let Some((h, sat, b)) = leaf::hex_to_hsb(s["color"].as_str().unwrap_or("")) else {
                    return Err(Error::msg("Color must look like #FF8800"));
                };
                set_all(s, json!({"on": {"value": true}, "hue": {"value": h as i64}, "sat": {"value": sat as i64}, "brightness": {"value": b.max(1.0) as i64}}))
            }),
        )
        .action("effect", effect())
        .list("devices", |_| {
            let mut list = vec![(ALL.to_string(), "All devices".to_string())];
            for d in paired() {
                let name = d.info().ok().and_then(|i| i["name"].as_str().map(String::from)).unwrap_or_else(|| d.addr.clone());
                list.push((d.addr.clone(), format!("{name} ({})", d.addr)));
            }
            Ok(list)
        })
        .list("effects", |s| Ok(effects(s)?.into_iter().map(|e| (e.clone(), e)).collect()))
        .message(|m| match m["event"].as_str() {
            Some("pair") => start_pairing(),
            Some("status") => {
                let paired = paired_addresses();
                status(&if paired.is_empty() { "Not paired yet".to_string() } else { format!("Paired: {}", paired.join(", ")) });
            }
            _ => {}
        })
        .run()
}
