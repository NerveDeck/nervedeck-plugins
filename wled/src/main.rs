//! WLED: LED strips and matrices running WLED, over the device's JSON API. Devices are found by
//! mDNS; addresses can also be added by hand in the settings page.

mod wled;

use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wled::SegTarget;

const ALL: &str = "__all__";
const POLL: Duration = Duration::from_secs(3);

/// Known devices: (address, name). Filled from setup's list plus discovery.
static DEVICES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn configured() -> Vec<String> {
    plugin_kit::global("addresses").split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Re-scan: configured addresses plus whatever answers mDNS now. Once at a time: callers that
/// wait for a scan in progress use its result.
fn refresh() -> Vec<(String, String)> {
    static SCAN: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = SCAN.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
        return DEVICES.lock().unwrap().clone();
    }
    let mut addrs = configured();
    for a in wled::discover(Duration::from_millis(1500)) {
        if !addrs.contains(&a) {
            addrs.push(a);
        }
    }
    let found: Vec<(String, String)> = addrs.into_iter().filter_map(|a| wled::name(&a).ok().map(|n| (a, n))).collect();
    *DEVICES.lock().unwrap() = found.clone();
    *last = Some(Instant::now());
    found
}

fn known() -> Vec<(String, String)> {
    let cached = DEVICES.lock().unwrap().clone();
    if cached.is_empty() {
        refresh()
    } else {
        cached
    }
}

/// The addresses an action targets: one device, or every known device.
fn targets(inputs: &Value) -> Result<Vec<String>> {
    let pick = inputs["device"].as_str().unwrap_or(ALL);
    let list: Vec<String> = if pick.is_empty() || pick == ALL { known().into_iter().map(|(a, _)| a).collect() } else { vec![pick.to_string()] };
    if list.is_empty() {
        return Err(Error::msg("No WLED device found: make sure it is on and on the same network, or add its address in the settings page"));
    }
    Ok(list)
}

fn first(inputs: &Value) -> Result<String> {
    Ok(targets(inputs)?.remove(0))
}

fn first_state(inputs: &Value) -> Result<Value> {
    wled::state(&first(inputs)?)
}

fn seg_target(inputs: &Value) -> SegTarget {
    SegTarget::parse(inputs["segment"].as_str().unwrap_or(""))
}

/// The segment a key shows (of the first targeted device).
fn shown(inputs: &Value) -> Result<Value> {
    Ok(wled::shown_segment(&first_state(inputs)?, seg_target(inputs)))
}

fn set_all(inputs: &Value, patch: Value) -> Result<()> {
    for a in targets(inputs)? {
        wled::set(&a, patch.clone())?;
    }
    Ok(())
}

/// Change `fields` on the targeted segments of every targeted device.
fn set_segments(inputs: &Value, fields: Value) -> Result<()> {
    let target = seg_target(inputs);
    for a in targets(inputs)? {
        let st = if target == SegTarget::All { Some(wled::state(&a)?) } else { None };
        wled::set(&a, json!({"seg": wled::seg_patch(target, &fields, st.as_ref())}))?;
    }
    Ok(())
}

/// Effect names per device, read once (they change only with a firmware update).
fn effects(addr: &str) -> Result<Vec<String>> {
    static CACHE: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());
    if let Some((_, list)) = CACHE.lock().unwrap().iter().find(|(a, _)| a == addr) {
        return Ok(list.clone());
    }
    let list = wled::effects(addr)?;
    CACHE.lock().unwrap().push((addr.to_string(), list.clone()));
    Ok(list)
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

/// A key whose picture says whether what it sets is what shows now.
fn marked(active: bool, on: &str, off: &str) -> Show {
    Show { image: Some(format!("icons/keys/{}", if active { on } else { off })), ..Default::default() }
}

fn power() -> Act {
    Act::default()
        .press(|s| {
            let on = first_state(s)?["on"] != true;
            set_all(s, json!({"on": on}))
        })
        .show(POLL, |s| Ok(Show::state(first_state(s)?["on"] == true)))
}

fn brightness_now(s: &Value) -> Result<f64> {
    let state = first_state(s)?;
    Ok(if state["on"] == true { wled::to_pct(state["bri"].as_f64().unwrap_or(0.0)) } else { 0.0 })
}

fn brightness_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let target = (brightness_now(s)? + step(s, 5.0) * ticks as f64).round().clamp(0.0, 100.0);
            let patch = if target <= 0.0 { json!({"on": false}) } else { json!({"on": true, "bri": wled::from_pct(target).max(1)}) };
            set_all(s, patch)
        })
        .show(POLL, |s| Ok(Show::percent(brightness_now(s)?)))
}

/// A 0–255 segment value (`sx` speed, `ix` intensity), shown in %.
fn level_dial(field: &'static str) -> Act {
    let now = move |s: &Value| -> Result<f64> { Ok(wled::to_pct(shown(s)?[field].as_f64().unwrap_or(128.0))) };
    Act::default()
        .turn(move |s, ticks| {
            let target = (now(s)? + step(s, 5.0) * ticks as f64).round().clamp(0.0, 100.0);
            set_segments(s, json!({ field: wled::from_pct(target) }))
        })
        .show(POLL, move |s| Ok(Show::percent(now(s)?)))
}

fn preset() -> Act {
    Act::default()
        .press(|s| {
            let Some(id) = text(s, "preset").parse::<i64>().ok().filter(|id| *id > 0) else {
                return Err(Error::msg("Choose a preset"));
            };
            set_all(s, json!({"ps": id}))
        })
        .show(POLL, |s| {
            let active = first_state(s)?["ps"].as_i64().map(|p| p.to_string()).as_deref() == Some(text(s, "preset"));
            Ok(marked(active, "bookmark-check", "bookmark"))
        })
}

/// A key that sets one field of the targeted segments to a chosen number.
fn choose(setting: &'static str, field: &'static str, missing: &'static str, on: &'static str, off: &'static str) -> Act {
    Act::default()
        .press(move |s| {
            let Ok(value) = text(s, setting).parse::<i64>() else {
                return Err(Error::msg(missing));
            };
            set_segments(s, json!({ field: value }))
        })
        .show(POLL, move |s| {
            let active = shown(s)?[field].as_i64().map(|v| v.to_string()).as_deref() == Some(text(s, setting));
            Ok(marked(active, on, off))
        })
}

fn effect_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let a = first(s)?;
            let last = effects(&a)?.len().saturating_sub(1) as i64;
            let now = wled::shown_segment(&wled::state(&a)?, seg_target(s))["fx"].as_i64().unwrap_or(0);
            set_segments(s, json!({"fx": (now + ticks.signum()).clamp(0, last)}))
        })
        .show(POLL, |s| {
            let a = first(s)?;
            let fx = wled::shown_segment(&wled::state(&a)?, seg_target(s))["fx"].as_i64().unwrap_or(0);
            Ok(Show::value(effects(&a)?.get(fx as usize).cloned().unwrap_or_else(|| format!("Effect {fx}"))))
        })
}

fn set_color(s: &Value) -> Result {
    let Some(rgb) = wled::hex(text(s, "color")) else {
        return Err(Error::msg("Color must look like #FF8800"));
    };
    // `col` takes up to three colors; `[]` leaves a slot as it is.
    let mut col = vec![json!([]), json!([]), json!([])];
    let slot = text(s, "slot").parse::<usize>().unwrap_or(0).min(2);
    col[slot] = json!(rgb);
    col.truncate(slot + 1);
    set_segments(s, json!({"col": col}))?;
    if slot == 0 {
        set_all(s, json!({"on": true}))?;
    }
    Ok(())
}

fn select_segment() -> Act {
    Act::default()
        .press(|s| {
            let SegTarget::One(id) = seg_target(s) else {
                return Err(Error::msg("Choose one segment"));
            };
            // Only this segment stays selected, so "Selected segments" keys act on it.
            for a in targets(s)? {
                let ids = wled::segment_ids(&wled::state(&a)?);
                let seg: Vec<Value> = ids.into_iter().map(|i| json!({"id": i, "sel": i == id})).collect();
                wled::set(&a, json!({"seg": seg}))?;
            }
            Ok(())
        })
        .show(POLL, |s| {
            let SegTarget::One(id) = seg_target(s) else { return Ok(Show::default()) };
            let state = first_state(s)?;
            let selected = state["seg"].as_array().into_iter().flatten().any(|g| g["id"].as_i64() == Some(id) && g["sel"] == true);
            Ok(marked(selected, "layers", "square-dashed"))
        })
}

/// Effect or palette names as choices: the value is the number WLED knows it by.
fn numbered(list: Vec<String>) -> Vec<(String, String)> {
    list.into_iter().enumerate().filter(|(_, n)| !n.is_empty() && n != "-" && n != "RSVD").map(|(i, n)| (i.to_string(), n)).collect()
}

fn segments(s: &Value) -> Result<Vec<(String, String)>> {
    let state = first_state(s)?;
    let mut list = vec![("selected".to_string(), "Selected segments".to_string()), ("all".to_string(), "All segments".to_string())];
    for g in state["seg"].as_array().into_iter().flatten() {
        let Some(id) = g["id"].as_i64() else { continue };
        let name = g["n"].as_str().filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| format!("Segment {id}"));
        list.push((id.to_string(), name));
    }
    Ok(list)
}

fn main() -> Result {
    std::thread::spawn(refresh); // warm the list so the first press doesn't wait for discovery
    Plugin::new("com.nervedeck.wled", include_str!("../defaults.json"))
        .action("power", power())
        .action("brightness-dial", brightness_dial())
        .action(
            "set-brightness",
            Act::default().press(|s| match number(s, "value").filter(|v| (1.0..=100.0).contains(v)) {
                Some(v) => set_all(s, json!({"on": true, "bri": wled::from_pct(v).max(1)})),
                None => Err(Error::msg("Brightness must be 1–100")),
            }),
        )
        .action("preset", preset())
        .action("effect", choose("effect", "fx", "Choose an effect", "sparkles", "sparkle"))
        .action("effect-index-dial", effect_dial())
        .action("speed-dial", level_dial("sx"))
        .action("intensity-dial", level_dial("ix"))
        .action("palette", choose("palette", "pal", "Choose a palette", "palette", "swatch-book"))
        .action("set-color", Act::default().press(set_color))
        .action("select-segment", select_segment())
        .list("devices", |_| {
            let mut list = vec![(ALL.to_string(), "All devices".to_string())];
            list.extend(refresh().into_iter().map(|(a, n)| (a.clone(), format!("{n} ({a})"))));
            Ok(list)
        })
        .list("segments", segments)
        .list("effects", |s| Ok(numbered(effects(&first(s)?)?)))
        .list("palettes", |s| Ok(numbered(wled::palettes(&first(s)?)?)))
        .list("presets", |s| Ok(wled::presets(&first(s)?)?.into_iter().map(|(id, n)| (id.to_string(), n)).collect()))
        .run()
}
