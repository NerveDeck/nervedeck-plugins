//! Govee: lights and light strips over Govee's LAN API, or over Govee's cloud API (the user's own
//! key) for models without LAN Control. Scenes need the cloud API.

mod cloud;
mod lan;

use cloud::CloudDevice;
use lan::{Lan, LanDevice};
use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(3);
/// Cloud devices are read at most this often (the key allows 10,000 requests a day).
const CLOUD_TTL: Duration = Duration::from_secs(60);
const ALL: &str = "__all__";

#[derive(Clone, Debug)]
enum Device {
    Lan(LanDevice),
    Cloud(CloudDevice),
}

impl Device {
    fn id(&self) -> &str {
        match self {
            Device::Lan(d) => &d.id,
            Device::Cloud(d) => &d.id,
        }
    }
}

/// Normalised state.
#[derive(Clone, Copy, Debug, Default)]
struct St {
    on: bool,
    brightness: f64,
    kelvin: Option<f64>,
}

static CLOUD_LIST: Mutex<Option<(Instant, Vec<CloudDevice>)>> = Mutex::new(None);
static CLOUD_STATE: Mutex<Option<HashMap<String, (Instant, St)>>> = Mutex::new(None);

fn key() -> String {
    nervedeck_sdk::secrets::get("GOVEE_API_KEY").unwrap_or_default()
}

fn extra_addresses() -> Vec<String> {
    plugin_kit::global("addresses").split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

fn cloud_devices() -> Vec<CloudDevice> {
    let key = key();
    if key.is_empty() {
        return vec![];
    }
    let mut g = CLOUD_LIST.lock().unwrap();
    if let Some((at, list)) = g.as_ref() {
        if at.elapsed() < Duration::from_secs(600) {
            return list.clone();
        }
    }
    let list = cloud::devices(&key).unwrap_or_default();
    *g = Some((Instant::now(), list.clone()));
    list
}

/// Every device: LAN first (faster, no quota), then cloud devices not seen on the LAN.
fn devices(rescan: bool) -> Vec<(Device, String)> {
    let mut out = vec![];
    let cloud = cloud_devices();
    let name_of = |id: &str, fallback: &str| cloud.iter().find(|c| c.id == id).map(|c| c.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| fallback.to_string());
    if let Ok(l) = Lan::get() {
        let list = if rescan || l.known().is_empty() { l.scan(&extra_addresses(), Duration::from_millis(1500)) } else { l.known() };
        for d in list {
            let name = name_of(&d.id, &format!("{} ({})", d.sku, d.ip));
            out.push((Device::Lan(d), name));
        }
    }
    for c in &cloud {
        if !out.iter().any(|(d, _)| d.id() == c.id) {
            out.push((Device::Cloud(c.clone()), format!("{} (cloud)", if c.name.is_empty() { &c.sku } else { &c.name })));
        }
    }
    out
}

fn targets(inputs: &Value) -> Result<Vec<Device>> {
    let pick = inputs["device"].as_str().unwrap_or(ALL);
    let mut all: Vec<Device> = devices(false).into_iter().map(|(d, _)| d).collect();
    if !(pick.is_empty() || pick == ALL) {
        if !all.iter().any(|d| d.id() == pick) {
            all = devices(true).into_iter().map(|(d, _)| d).collect(); // it may have a new address
        }
        all.retain(|d| d.id() == pick);
    }
    if all.is_empty() {
        return Err(Error::msg(if pick.is_empty() || pick == ALL {
            "No Govee device found. Turn on LAN Control in the Govee Home app (device ▸ settings), or add your Govee API key in the settings page".to_string()
        } else {
            format!("Govee device {pick} not found (is it on, with LAN Control on?)")
        }));
    }
    Ok(all)
}

fn read(d: &Device) -> Result<St> {
    match d {
        Device::Lan(l) => {
            let v = Lan::get()?.status(&l.ip)?;
            let k = v["colorTemInKelvin"].as_f64().filter(|k| *k > 0.0);
            Ok(St { on: v["onOff"] == 1, brightness: v["brightness"].as_f64().unwrap_or(0.0), kelvin: k })
        }
        Device::Cloud(c) => {
            if let Some((at, st)) = CLOUD_STATE.lock().unwrap().as_ref().and_then(|m| m.get(&c.id)).copied() {
                if at.elapsed() < CLOUD_TTL {
                    return Ok(st);
                }
            }
            let v = cloud::state(&key(), c)?;
            let st = St { on: v["powerSwitch"] == 1, brightness: v["brightness"].as_f64().unwrap_or(0.0), kelvin: v["colorTemperatureK"].as_f64().filter(|k| *k > 0.0) };
            remember(c, st);
            Ok(st)
        }
    }
}

fn remember(c: &CloudDevice, st: St) {
    CLOUD_STATE.lock().unwrap().get_or_insert_with(HashMap::new).insert(c.id.clone(), (Instant::now(), st));
}

/// Update a cloud device's cached state after a change, so keys follow without another read.
fn patch(d: &Device, f: impl FnOnce(&mut St)) {
    if let Device::Cloud(c) = d {
        let mut st = CLOUD_STATE.lock().unwrap().as_ref().and_then(|m| m.get(&c.id)).map(|(_, s)| *s).unwrap_or_default();
        f(&mut st);
        remember(c, st);
    }
}

fn power(d: &Device, on: bool) -> Result<()> {
    match d {
        Device::Lan(l) => Lan::get()?.send(&l.ip, "turn", json!({"value": on as u8})),
        Device::Cloud(c) => cloud::control(&key(), c, "devices.capabilities.on_off", "powerSwitch", json!(on as u8)),
    }?;
    patch(d, |s| s.on = on);
    Ok(())
}

fn brightness(d: &Device, v: f64) -> Result<()> {
    let v = v.round().clamp(1.0, 100.0) as i64;
    match d {
        Device::Lan(l) => Lan::get()?.send(&l.ip, "brightness", json!({"value": v})),
        Device::Cloud(c) => cloud::control(&key(), c, "devices.capabilities.range", "brightness", json!(v)),
    }?;
    patch(d, |s| s.brightness = v as f64);
    Ok(())
}

fn color(d: &Device, (r, g, b): (u8, u8, u8)) -> Result<()> {
    match d {
        Device::Lan(l) => Lan::get()?.send(&l.ip, "colorwc", json!({"color": {"r": r, "g": g, "b": b}, "colorTemInKelvin": 0})),
        Device::Cloud(c) => cloud::control(&key(), c, "devices.capabilities.color_setting", "colorRgb", json!(cloud::rgb_int(r, g, b))),
    }?;
    patch(d, |s| s.kelvin = None);
    Ok(())
}

fn kelvin(d: &Device, k: f64) -> Result<()> {
    let k = k.round().clamp(2000.0, 9000.0) as i64;
    match d {
        Device::Lan(l) => Lan::get()?.send(&l.ip, "colorwc", json!({"color": {"r": 0, "g": 0, "b": 0}, "colorTemInKelvin": k})),
        Device::Cloud(c) => cloud::control(&key(), c, "devices.capabilities.color_setting", "colorTemperatureK", json!(k)),
    }?;
    patch(d, |s| s.kelvin = Some(k as f64));
    Ok(())
}

fn each(inputs: &Value, f: impl Fn(&Device) -> Result<()>) -> Result<()> {
    for d in targets(inputs)? {
        f(&d)?;
    }
    Ok(())
}

fn first(inputs: &Value) -> Result<St> {
    read(&targets(inputs)?[0])
}

pub fn hex(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((c(0)?, c(2)?, c(4)?))
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

/// The cloud device a scene action targets (scenes exist only in the cloud API).
fn scene_device(inputs: &Value) -> Result<CloudDevice> {
    if key().is_empty() {
        return Err(Error::msg("Scenes need your Govee API key: add it in the settings page"));
    }
    let id = inputs["device"].as_str().unwrap_or("");
    cloud_devices().into_iter().find(|c| c.id == id).ok_or_else(|| Error::msg("Choose a device from your Govee account"))
}

fn brightness_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let target = (first(s)?.brightness + step(s, 5.0) * ticks as f64).round().clamp(1.0, 100.0);
            each(s, |d| brightness(d, target))
        })
        .show(POLL, |s| Ok(Show::percent(first(s)?.brightness)))
}

fn temperature_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let target = (first(s)?.kelvin.unwrap_or(4000.0) + step(s, 200.0) * ticks as f64).clamp(2000.0, 9000.0);
            each(s, |d| kelvin(d, target))
        })
        .show(POLL, |s| {
            Ok(match first(s)?.kelvin {
                Some(k) => Show { level: Some((k - 2000.0) / 70.0), ..Show::value(format!("{k:.0}K")) },
                None => Show::value("Color"),
            })
        })
}

fn run_scene(s: &Value) -> Result {
    let d = scene_device(s)?;
    let name = s["scene"].as_str().unwrap_or("");
    let value = cloud::scenes(&key(), &d)?.into_iter().find(|(n, _)| n == name).map(|(_, v)| v).ok_or_else(|| Error::msg(format!("Scene {name} not found on this device")))?;
    cloud::control(&key(), &d, "devices.capabilities.dynamic_scene", "lightScene", value)
}

fn main() -> Result {
    std::thread::spawn(|| devices(true)); // warm the list so the first press doesn't wait
    Plugin::new("com.nervedeck.govee", include_str!("../defaults.json"))
        .secret("api_key", "GOVEE_API_KEY")
        .action(
            "power",
            Act::default()
                .press(|s| {
                    let on = !first(s)?.on;
                    each(s, |d| power(d, on))
                })
                .show(POLL, |s| Ok(Show::state(first(s)?.on))),
        )
        .action("brightness-dial", brightness_dial())
        .action("temperature-dial", temperature_dial())
        .action(
            "set-color",
            Act::default().press(|s| {
                let Some(rgb) = hex(s["color"].as_str().unwrap_or("")) else {
                    return Err(Error::msg("Color must look like #FF8800"));
                };
                each(s, |d| color(d, rgb))
            }),
        )
        .action(
            "set-brightness",
            Act::default().press(|s| match number(s, "value").filter(|v| (1.0..=100.0).contains(v)) {
                Some(v) => each(s, |d| brightness(d, v)),
                None => Err(Error::msg("Brightness must be 1–100")),
            }),
        )
        .action("scene", Act::default().press(run_scene))
        .list("devices", |_| {
            let mut list = vec![(ALL.to_string(), "All devices".to_string())];
            list.extend(devices(true).into_iter().map(|(d, name)| (d.id().to_string(), name)));
            Ok(list)
        })
        .list("cloud-devices", |_| {
            if key().is_empty() {
                return Err(Error::msg("Add your Govee API key to use scenes"));
            }
            Ok(cloud_devices().into_iter().map(|c| (c.id, if c.name.is_empty() { c.sku } else { c.name })).collect())
        })
        .list("scenes", |s| Ok(cloud::scenes(&key(), &scene_device(s)?)?.into_iter().map(|(n, _)| (n.clone(), n)).collect()))
        .run()
}

#[cfg(test)]
mod tests {
    #[test]
    fn colors() {
        assert_eq!(super::hex("#FF8800"), Some((255, 136, 0)));
        assert_eq!(super::hex("ff8800"), Some((255, 136, 0)));
        assert_eq!(super::hex("#F80"), None);
    }
}
