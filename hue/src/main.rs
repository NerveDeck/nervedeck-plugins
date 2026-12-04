//! Philips Hue: lights, rooms and zones on a Hue Bridge: power, brightness, color temperature, color
//! and scenes, over the bridge's local API. The bridge is paired from the settings page.

mod hue;

use nervedeck_sdk::stream_deck::{self, ui};
use hue::{Bridge, Target};
use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(3);

static BRIDGE: Mutex<Option<Arc<Bridge>>> = Mutex::new(None);

fn bridge() -> Result<Arc<Bridge>> {
    let mut kept = BRIDGE.lock().unwrap();
    if let Some(b) = kept.as_ref() {
        return Ok(b.clone());
    }
    let (Some((addr, id)), Some(user)) = (hue::saved(), nervedeck_sdk::secrets::get("HUE_USER")) else {
        return Err(Error::msg("Pair your Hue Bridge in the settings page"));
    };
    let b = Arc::new(Bridge { addr: Mutex::new(addr), user, id });
    *kept = Some(b.clone());
    Ok(b)
}

fn target_of(inputs: &Value) -> Result<Target> {
    let raw = inputs["target"].as_str().unwrap_or("");
    Target::parse(raw).ok_or_else(|| Error::msg("Choose a light, room or zone"))
}

fn read(inputs: &Value) -> Result<Value> {
    hue::state(&*bridge()?, &target_of(inputs)?)
}

fn write(inputs: &Value, body: Value) -> Result<()> {
    hue::set(&*bridge()?, &target_of(inputs)?, &body)
}

fn named(map: &Value) -> Vec<(String, Value)> {
    let mut v: Vec<(String, Value)> = map.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    v.sort_by_key(|(_, x)| x["name"].as_str().unwrap_or("").to_lowercase());
    v
}

/// Scenes of one room/zone (or every scene), newest name order, as (id, name, group).
fn scenes(b: &Bridge, group: Option<&str>) -> Result<Vec<(String, String, String)>> {
    Ok(named(&hue::cached(b, "scenes")?)
        .into_iter()
        .filter(|(_, s)| s["recycle"] != true) // scenes apps create for themselves
        .map(|(id, s)| (id, s["name"].as_str().unwrap_or("").to_string(), s["group"].as_str().unwrap_or("").to_string()))
        .filter(|(_, _, g)| group.is_none_or(|want| want == "0" || want == g))
        .collect())
}

fn recall_scene(b: &Bridge, scene: &str) -> Result<()> {
    // A room/zone scene is recalled on its group; a light scene on group 0 (every light).
    let group = hue::cached(b, "scenes")?[scene]["group"].as_str().unwrap_or("0").to_string();
    b.put(&format!("groups/{group}/action"), &json!({"scene": scene}))?;
    hue::invalidate();
    Ok(())
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

fn set_brightness(s: &Value, percent: f64) -> Result {
    write(s, if percent == 0.0 { json!({"on": false}) } else { json!({"on": true, "bri": hue::pct_to_bri(percent)}) })
}

fn brightness_now(s: &Value) -> Result<f64> {
    let state = read(s)?;
    Ok(if state["on"] == true { hue::bri_to_pct(state["bri"].as_f64().unwrap_or(254.0)) } else { 0.0 })
}

fn brightness_dial() -> Act {
    Act::default()
        .turn(|s, ticks| set_brightness(s, (brightness_now(s)? + step(s, 5.0) * ticks as f64).round().clamp(0.0, 100.0)))
        .show(POLL, |s| Ok(Show::percent(brightness_now(s)?)))
}

fn temperature_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let now = hue::mired_to_kelvin(read(s)?["ct"].as_i64().unwrap_or(366)) as f64;
            write(s, json!({"on": true, "ct": hue::kelvin_to_mired((now + step(s, 100.0) * ticks as f64).clamp(2000.0, 6500.0))}))
        })
        .show(POLL, |s| {
            Ok(match read(s)?["ct"].as_i64() {
                Some(mired) => {
                    let kelvin = hue::mired_to_kelvin(mired);
                    Show { level: Some((kelvin as f64 - 2000.0) / 45.0), ..Show::value(format!("{kelvin}K")) }
                }
                None => Show::value("No temperature"),
            })
        })
}

/// Tell the settings page (and the log) how pairing goes.
fn status(text: &str) {
    stream_deck::logger().info(text);
    ui::send_to_property_inspector(json!({"event": "status", "text": text}));
}

/// Find the bridge and pair with it (the user presses its link button).
fn pair() -> Result {
    let typed = plugin_kit::global("bridge");
    let candidates = if typed.is_empty() { hue::discover(Duration::from_secs(3)) } else { vec![typed.clone()] };
    let found = candidates.into_iter().filter_map(|a| hue::public_config(&a).ok().map(|c| (a, c))).find(|(_, c)| c["bridgeid"].is_string());
    let Some((addr, config)) = found else {
        return Err(Error::msg(if typed.is_empty() {
            "No Hue Bridge found. Make sure it is on and on the same network as this computer, or type its address (shown in the Hue app ▸ Settings ▸ My Hue system ▸ Bridge).".to_string()
        } else {
            format!("{typed} is not a Hue Bridge or did not answer.")
        }));
    };
    let id = config["bridgeid"].as_str().unwrap_or("").to_string();
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| std::fs::read_to_string("/etc/hostname").map(|h| h.trim().to_string()))
        .unwrap_or_else(|_| "computer".into());
    status("Press the round link button on your Hue Bridge.");
    // The user may press the button just after: keep asking for 30 seconds.
    let end = Instant::now() + Duration::from_secs(30);
    let user = loop {
        match hue::pair(&addr, &host) {
            Ok(u) => break u,
            Err(e) if e.message() == hue::LINK_BUTTON && Instant::now() < end => std::thread::sleep(Duration::from_secs(1)),
            Err(e) => return Err(e),
        }
    };
    // The bridge username is its API key: it goes to the OS credential store.
    nervedeck_sdk::secrets::set("HUE_USER", &user)?;
    hue::save(&addr, &id)?;
    *BRIDGE.lock().unwrap() = None;
    hue::invalidate();
    status(&format!("Paired with {} ({addr})", config["name"].as_str().unwrap_or("Hue Bridge")));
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

fn targets() -> Result<Vec<(String, String)>> {
    let b = bridge()?;
    let mut list = vec![("group:0".to_string(), "All lights".to_string())];
    for (id, g) in named(&hue::cached(&b, "groups")?) {
        let kind = g["type"].as_str().unwrap_or("");
        if matches!(kind, "Room" | "Zone" | "LightGroup") {
            list.push((format!("group:{id}"), format!("{} · {}", g["name"].as_str().unwrap_or(""), if kind == "LightGroup" { "Group" } else { kind })));
        }
    }
    for (id, l) in named(&hue::cached(&b, "lights")?) {
        list.push((format!("light:{id}"), format!("{} · Light", l["name"].as_str().unwrap_or(""))));
    }
    Ok(list)
}

fn scene_list() -> Result<Vec<(String, String)>> {
    let b = bridge()?;
    let groups = hue::cached(&b, "groups")?;
    Ok(scenes(&b, None)?
        .into_iter()
        .map(|(id, name, g)| {
            let room = groups[&g]["name"].as_str().unwrap_or("");
            (id, if room.is_empty() { name } else { format!("{name} · {room}") })
        })
        .collect())
}

fn main() -> Result {
    Plugin::new("com.nervedeck.hue", include_str!("../defaults.json"))
        .action(
            "power",
            Act::default()
                .press(|s| {
                    let on = read(s)?["on"] != true;
                    write(s, json!({"on": on}))
                })
                .show(POLL, |s| Ok(Show::state(read(s)?["on"] == true))),
        )
        .action("brightness-dial", brightness_dial())
        .action(
            "set-brightness",
            Act::default().press(|s| match number(s, "value").filter(|v| (0.0..=100.0).contains(v)) {
                Some(v) => set_brightness(s, v),
                None => Err(Error::msg("Brightness must be 0–100")),
            }),
        )
        .action("temperature-dial", temperature_dial())
        .action(
            "set-color",
            Act::default().press(|s| {
                let Some(xy) = hue::hex_to_xy(s["color"].as_str().unwrap_or("")) else {
                    return Err(Error::msg("Color must look like #FF8800"));
                };
                write(s, json!({"on": true, "xy": xy}))
            }),
        )
        .action(
            "scene",
            Act::default().press(|s| {
                let scene = s["scene"].as_str().unwrap_or("");
                if scene.is_empty() {
                    return Err(Error::msg("Choose a scene"));
                }
                recall_scene(&*bridge()?, scene)
            }),
        )
        .list("targets", |_| targets())
        .list("scenes", |_| scene_list())
        .message(|m| match m["event"].as_str() {
            Some("pair") => start_pairing(),
            Some("status") => status(&hue::saved().map_or("Not paired yet".to_string(), |(addr, _)| format!("Paired with the bridge at {addr}"))),
            _ => {}
        })
        .run()
}
