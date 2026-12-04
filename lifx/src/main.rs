//! LIFX: bulbs, strips and panels over the LIFX LAN protocol (UDP). Lights are found by broadcast;
//! addresses can also be added by hand in the settings page. No account or cloud.

mod lan;

use lan::{Hsbk, Light, LightState};
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const ALL: &str = "__all__";
const POLL: Duration = Duration::from_secs(3);
/// The white range LIFX lights accept (a light clamps to its own range).
const K_MIN: f64 = 1500.0;
const K_MAX: f64 = 9000.0;

/// Known lights with their labels. Filled by discovery plus setup's addresses.
static LIGHTS: Mutex<Vec<(Light, String)>> = Mutex::new(Vec::new());

fn configured() -> Vec<String> {
    plugin_kit::global("addresses").split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Re-scan, once at a time: callers that wait for a scan in progress use its result.
fn refresh() -> Vec<(Light, String)> {
    static SCAN: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = SCAN.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
        return LIGHTS.lock().unwrap().clone();
    }
    let found: Vec<(Light, String)> = lan::discover(&configured(), Duration::from_millis(1200))
        .into_iter()
        .map(|l| {
            let label = lan::get(&l).map(|s| s.label).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| l.addr.ip().to_string());
            (l, label)
        })
        .collect();
    *LIGHTS.lock().unwrap() = found.clone();
    *last = Some(Instant::now());
    found
}

fn known(rescan: bool) -> Vec<Light> {
    let cached = LIGHTS.lock().unwrap().clone();
    if rescan || cached.is_empty() { refresh() } else { cached }.into_iter().map(|(l, _)| l).collect()
}

fn targets(inputs: &Value) -> Result<Vec<Light>> {
    let pick = inputs["light"].as_str().unwrap_or(ALL);
    let mut all = known(false);
    if !(pick.is_empty() || pick == ALL) {
        if !all.iter().any(|l| l.id() == pick) {
            all = known(true); // it may have a new address
        }
        all.retain(|l| l.id() == pick);
    }
    if all.is_empty() {
        return Err(Error::msg(if pick.is_empty() || pick == ALL {
            "No LIFX light found: make sure it is on and on the same network, or add its address in the settings page".to_string()
        } else {
            format!("LIFX light {pick} not found (is it on?)")
        }));
    }
    Ok(all)
}

fn first(inputs: &Value) -> Result<LightState> {
    lan::get(&targets(inputs)?[0])
}

/// Change each targeted light's color from its own current one (so a hue dial keeps each light's
/// brightness), turning it on.
fn change(inputs: &Value, f: impl Fn(&mut Hsbk)) -> Result<()> {
    for l in targets(inputs)? {
        let s = lan::get(&l)?;
        let mut c = s.color;
        f(&mut c);
        lan::set_color(&l, &c, 0)?;
        if !s.on {
            lan::set_power(&l, true, 0)?;
        }
    }
    Ok(())
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

/// A white light has no saturation; it shows the white temperature.
fn is_white(c: &Hsbk) -> bool {
    c.saturation == 0
}

fn power() -> Act {
    Act::default()
        .press(|s| {
            let on = !first(s)?.on;
            for l in targets(s)? {
                lan::set_power(&l, on, 0)?;
            }
            Ok(())
        })
        .show(POLL, |s| Ok(Show::state(first(s)?.on)))
}

fn set_brightness(s: &Value, percent: f64) -> Result {
    change(s, |c| c.brightness = lan::pct_to_u16(percent))
}

fn set_white(s: &Value, kelvin: f64) -> Result {
    change(s, |c| {
        c.saturation = 0;
        c.kelvin = kelvin.round() as u16;
    })
}

fn brightness_dial() -> Act {
    Act::default()
        .turn(|s, ticks| set_brightness(s, (first(s)?.color.bri_pct() + step(s, 5.0) * ticks as f64).round().clamp(1.0, 100.0)))
        .show(POLL, |s| Ok(Show::percent(first(s)?.color.bri_pct())))
}

fn temperature_dial() -> Act {
    Act::default()
        .turn(|s, ticks| set_white(s, (first(s)?.color.kelvin as f64 + step(s, 100.0) * ticks as f64).clamp(K_MIN, K_MAX)))
        .show(POLL, |s| {
            let c = first(s)?.color;
            Ok(if is_white(&c) {
                Show { level: Some((c.kelvin as f64 - K_MIN) / (K_MAX - K_MIN) * 100.0), ..Show::value(format!("{}K", c.kelvin)) }
            } else {
                Show::value("Color")
            })
        })
}

fn hue_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            // The hue wraps around.
            let target = (first(s)?.color.hue_deg() + step(s, 10.0) * ticks as f64).round().rem_euclid(360.0);
            change(s, |c| {
                c.hue = lan::deg_to_u16(target);
                if c.saturation == 0 {
                    c.saturation = 65535; // from white, turning the hue means full color
                }
            })
        })
        .show(POLL, |s| {
            let c = first(s)?.color;
            Ok(if is_white(&c) { Show::value("White") } else { Show { level: Some(c.hue_deg() / 3.59), ..Show::value(format!("{:.0}°", c.hue_deg())) } })
        })
}

fn saturation_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let target = (first(s)?.color.sat_pct() + step(s, 5.0) * ticks as f64).round().clamp(0.0, 100.0);
            change(s, |c| c.saturation = lan::pct_to_u16(target))
        })
        .show(POLL, |s| Ok(Show::percent(first(s)?.color.sat_pct())))
}

fn set_color(s: &Value) -> Result {
    let Some(want) = lan::hex_to_hsbk(s["color"].as_str().unwrap_or(""), 3500) else {
        return Err(Error::msg("Color must look like #FF8800"));
    };
    if want.brightness == 0 {
        return Err(Error::msg("Black would only dim the light: use Power to turn it off"));
    }
    let ms = (number(s, "duration").unwrap_or(0.0).clamp(0.0, 3600.0) * 1000.0) as u32;
    for l in targets(s)? {
        let now = lan::get(&l)?;
        lan::set_color(&l, &Hsbk { kelvin: now.color.kelvin, ..want }, ms)?;
        if !now.on {
            lan::set_power(&l, true, 0)?;
        }
    }
    Ok(())
}

fn main() -> Result {
    std::thread::spawn(refresh); // warm the list so the first press doesn't wait for discovery
    Plugin::new("com.nervedeck.lifx", include_str!("../defaults.json"))
        .action("power", power())
        .action("brightness-dial", brightness_dial())
        .action(
            "set-brightness",
            Act::default().press(|s| match number(s, "value").filter(|v| (1.0..=100.0).contains(v)) {
                Some(v) => set_brightness(s, v),
                None => Err(Error::msg("Brightness must be 1–100")),
            }),
        )
        .action("temperature-dial", temperature_dial())
        .action(
            "set-temperature",
            Act::default().press(|s| match number(s, "value").filter(|k| (K_MIN..=K_MAX).contains(k)) {
                Some(k) => set_white(s, k),
                None => Err(Error::msg("Temperature must be 1500–9000 K")),
            }),
        )
        .action("hue-dial", hue_dial())
        .action("saturation-dial", saturation_dial())
        .action("set-color", Act::default().press(set_color))
        .list("lights", |_| {
            let mut list = vec![(ALL.to_string(), "All lights".to_string())];
            list.extend(refresh().into_iter().map(|(l, n)| (l.id(), format!("{n} ({})", l.addr.ip()))));
            Ok(list)
        })
        .run()
}
