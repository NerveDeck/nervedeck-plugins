//! OpenRGB: profiles, color and brightness of the RGB devices OpenRGB controls, through OpenRGB's
//! SDK server (TCP 6742).

mod sdk;

use nervedeck_sdk::stream_deck;
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use sdk::{Client, Controller, Rgb};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

const ALL: &str = "__all__";
const POLL: Duration = Duration::from_secs(3);

/// The settings page's value, else the environment's (the tests point it at a stand-in server).
fn setting(key: &str, env: &str) -> String {
    Some(plugin_kit::global(key)).filter(|v| !v.is_empty()).or_else(|| std::env::var(env).ok()).unwrap_or_default().trim().to_string()
}

fn host() -> String {
    Some(setting("host", "OPENRGB_HOST")).filter(|h| !h.is_empty()).unwrap_or_else(|| "127.0.0.1".into())
}

fn port() -> u16 {
    setting("port", "OPENRGB_PORT").parse().unwrap_or(sdk::DEFAULT_PORT)
}

/// The shared connection, with the address it was made to.
static CLIENT: Mutex<Option<(String, u16, Client)>> = Mutex::new(None);

/// Run `f` on the shared connection; a dropped connection is opened again once.
fn with<T>(mut f: impl FnMut(&mut Client) -> std::result::Result<T, String>) -> Result<T> {
    let (host, port) = (host(), port());
    let mut slot = CLIENT.lock().unwrap();
    if let Some((h, p, c)) = slot.as_mut() {
        if *h == host && *p == port {
            if let Ok(v) = f(c) {
                return Ok(v);
            }
        }
        *slot = None; // the address changed, or OpenRGB restarted: reconnect below
    }
    let mut c = Client::connect(&host, port).map_err(Error::msg)?;
    let out = f(&mut c).map_err(Error::msg);
    *slot = Some((host, port, c));
    out
}

/// A device input value: `<index>:<name>`. Indexes move when devices come and go, so the name
/// decides when they disagree.
fn device_value(i: usize, c: &Controller) -> String {
    format!("{i}:{}", c.name)
}

fn resolve(pick: &str, list: &[Controller]) -> Result<Vec<usize>> {
    if list.is_empty() {
        return Err(Error::msg("OpenRGB has no devices"));
    }
    if pick.is_empty() || pick == ALL {
        return Ok((0..list.len()).collect());
    }
    let (idx, name) = pick.split_once(':').unwrap_or(("", pick));
    if let Ok(i) = idx.parse::<usize>() {
        if list.get(i).is_some_and(|c| c.name == name) {
            return Ok(vec![i]);
        }
    }
    list.iter().position(|c| c.name == name).map(|i| vec![i]).ok_or_else(|| Error::msg(format!("OpenRGB has no device \"{name}\" now")))
}

/// Brightness the plugin applied per device (by device value), with the colours it scales, for
/// devices whose mode has no brightness of its own.
struct Dimmed {
    base: Vec<Rgb>,
    pct: f64,
}
static DIMMED: Mutex<Option<HashMap<String, Dimmed>>> = Mutex::new(None);

fn dimmed<T>(f: impl FnOnce(&mut HashMap<String, Dimmed>) -> T) -> T {
    f(DIMMED.lock().unwrap().get_or_insert_with(HashMap::new))
}

/// The colours a device shows now: its LEDs in a per-LED mode, the mode's colours otherwise.
fn current_colors(c: &Controller) -> Vec<Rgb> {
    match c.mode() {
        Some(m) if m.color_mode == sdk::COLOR_MODE_MODE_SPECIFIC => m.colors.clone(),
        _ => c.colors.clone(),
    }
}

/// Show `colors` (one per LED, or a single colour for all) on device `i`.
fn paint(cl: &mut Client, i: usize, colors: &[Rgb]) -> std::result::Result<(), String> {
    let mut c = cl.controller(i as u32)?;
    if c.mode().map(|m| m.color_mode) != Some(sdk::COLOR_MODE_PER_LED) && c.mode().map(|m| m.color_mode) != Some(sdk::COLOR_MODE_MODE_SPECIFIC) {
        // Effect modes take no colour: switch to the device's Direct / Custom / Static mode.
        cl.set_custom_mode(i as u32)?;
        c = cl.controller(i as u32)?;
    }
    let pick = |n: usize| -> Vec<Rgb> { (0..n).map(|k| colors.get(k).or(colors.last()).copied().unwrap_or([0, 0, 0])).collect() };
    let Some(m) = c.mode().cloned() else { return Err(format!("{} has no modes", c.name)) };
    match m.color_mode {
        sdk::COLOR_MODE_PER_LED if c.leds > 0 => cl.update_leds(i as u32, &pick(c.leds)),
        sdk::COLOR_MODE_MODE_SPECIFIC => {
            let n = m.colors.len().max(m.colors_min as usize).max(1);
            let mut m = m;
            m.colors = pick(n);
            cl.update_mode(i as u32, c.active_mode, &m)
        }
        _ => Err(format!("{} can't take a colour in its \"{}\" mode", c.name, m.name)),
    }
}

/// Mode brightness range, if the active mode has one.
fn mode_brightness(c: &Controller) -> Option<(u32, u32, u32)> {
    let m = c.mode()?;
    (m.flags & sdk::MODE_FLAG_HAS_BRIGHTNESS != 0 && m.brightness_max != m.brightness_min).then_some((m.brightness_min, m.brightness_max, m.brightness))
}

fn pct_of(min: u32, max: u32, v: u32) -> f64 {
    let (lo, hi) = (min.min(max) as f64, min.max(max) as f64);
    let p = (v as f64 - lo) / (hi - lo) * 100.0;
    if max < min {
        100.0 - p
    } else {
        p
    }
    .clamp(0.0, 100.0)
}

fn value_of(min: u32, max: u32, pct: f64) -> u32 {
    (min as f64 + (max as f64 - min as f64) * pct / 100.0).round() as u32
}

/// The brightness a device is at, in %.
fn brightness_of(i: usize, c: &Controller) -> f64 {
    if let Some((min, max, v)) = mode_brightness(c) {
        return pct_of(min, max, v);
    }
    dimmed(|d| d.get(&device_value(i, c)).map(|x| x.pct)).unwrap_or(100.0)
}

fn set_brightness(cl: &mut Client, i: usize, pct: f64) -> std::result::Result<(), String> {
    let c = cl.controller(i as u32)?;
    if let Some((min, max, _)) = mode_brightness(&c) {
        let mut m = c.mode().cloned().unwrap();
        m.brightness = value_of(min, max, pct);
        return cl.update_mode(i as u32, c.active_mode, &m);
    }
    // No brightness in this mode: scale the colours the device had at 100 %.
    let key = device_value(i, &c);
    let now = current_colors(&c);
    let base = dimmed(|d| match d.get(&key) {
        Some(x) if now == x.base.iter().map(|b| sdk::scale(*b, x.pct)).collect::<Vec<_>>() => x.base.clone(),
        // First time, or the colours changed since (OpenRGB, a profile): they are the 100 % base.
        _ => now.clone(),
    });
    if base.iter().all(|c| *c == [0, 0, 0]) {
        return Err(format!("{} is black: set a colour first", c.name));
    }
    let scaled: Vec<Rgb> = base.iter().map(|b| sdk::scale(*b, pct)).collect();
    paint(cl, i, &scaled)?;
    dimmed(|d| d.insert(key, Dimmed { base, pct }));
    Ok(())
}

fn controllers() -> Result<Vec<Controller>> {
    with(|c| c.controllers())
}

fn targets(inputs: &Value) -> Result<Vec<usize>> {
    resolve(inputs["device"].as_str().unwrap_or(ALL), &controllers()?)
}

fn load_profile(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Error::msg("Choose a profile"));
    }
    with(|c| c.load_profile(name))?;
    dimmed(|d| d.clear());
    Ok(())
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

/// Do `f` on every targeted device; one that can't take it doesn't stop the rest, all failing does.
fn each(ids: &[usize], mut f: impl FnMut(&mut Client, usize) -> std::result::Result<(), String>) -> Result {
    let mut failed = vec![];
    with(|cl| {
        failed.clear();
        for &i in ids {
            if let Err(e) = f(cl, i) {
                failed.push(e);
            }
        }
        if failed.len() == ids.len() {
            return Err(failed.join("; "));
        }
        Ok(())
    })?;
    for e in failed {
        stream_deck::logger().warn(&e);
    }
    Ok(())
}

fn set_color(s: &Value) -> Result {
    let Some(rgb) = sdk::hex(s["color"].as_str().unwrap_or("")) else {
        return Err(Error::msg("Color must look like #FF8800"));
    };
    each(&targets(s)?, |cl, i| {
        paint(cl, i, &[rgb])?;
        if let Ok(c) = cl.controller(i as u32) {
            dimmed(|d| d.remove(&device_value(i, &c)));
        }
        Ok(())
    })
}

fn brightness_dial() -> Act {
    let now = |s: &Value| -> Result<(Vec<usize>, f64)> {
        let list = controllers()?;
        let ids = resolve(s["device"].as_str().unwrap_or(ALL), &list)?;
        let at = brightness_of(ids[0], &list[ids[0]]);
        Ok((ids, at))
    };
    Act::default()
        .turn(move |s, ticks| {
            let (ids, at) = now(s)?;
            let target = (at + step(s, 5.0) * ticks as f64).round().clamp(0.0, 100.0);
            each(&ids, |cl, i| set_brightness(cl, i, target))
        })
        .show(POLL, move |s| Ok(Show::percent(now(s)?.1.round())))
}

fn main() -> Result {
    Plugin::new("com.nervedeck.openrgb", include_str!("../defaults.json"))
        .action("profile", Act::default().press(|s| load_profile(s["profile"].as_str().unwrap_or(""))))
        .action("set-color", Act::default().press(set_color))
        .action("brightness-dial", brightness_dial())
        .list("devices", |_| {
            let mut list = vec![(ALL.to_string(), "All devices".to_string())];
            list.extend(controllers()?.iter().enumerate().map(|(i, c)| (device_value(i, c), c.name.clone())));
            Ok(list)
        })
        .list("profiles", |_| Ok(with(|c| c.profiles())?.into_iter().map(|p| (p.clone(), p)).collect()))
        .run()
}

#[cfg(test)]
mod mock;
#[cfg(test)]
mod mock_server;
