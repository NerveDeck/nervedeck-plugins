//! Elgato Lights: Key Light, Key Light Air/Mini, Ring Light and Light Strip over their local HTTP
//! API. Lights are found by mDNS; addresses can also be added by hand in the settings page.

mod lights;

use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::Duration;

const ALL: &str = "__all__";
const POLL: Duration = Duration::from_secs(3);

/// Known lights: (address, name). Filled from setup's list plus discovery.
static LIGHTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn configured() -> Vec<String> {
    plugin_kit::global("addresses").split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Re-scan: configured addresses plus whatever answers mDNS now.
fn refresh_lights() -> Vec<(String, String)> {
    let mut addrs = configured();
    for a in lights::discover(Duration::from_millis(1500)) {
        if !addrs.contains(&a) {
            addrs.push(a);
        }
    }
    let found: Vec<(String, String)> = addrs.into_iter().filter_map(|a| lights::name(&a).ok().map(|n| (a, n))).collect();
    *LIGHTS.lock().unwrap() = found.clone();
    found
}

fn known() -> Vec<(String, String)> {
    let cached = LIGHTS.lock().unwrap().clone();
    if cached.is_empty() {
        refresh_lights()
    } else {
        cached
    }
}

/// The addresses an action targets: one light, or every known light.
fn targets(inputs: &Value) -> Result<Vec<String>> {
    let pick = inputs["light"].as_str().unwrap_or(ALL);
    let list: Vec<String> = if pick.is_empty() || pick == ALL { known().into_iter().map(|(a, _)| a).collect() } else { vec![pick.to_string()] };
    if list.is_empty() {
        return Err(Error::msg("No Elgato light found — make sure it is on and on the same network, or add its address in the settings page"));
    }
    Ok(list)
}

/// State of the first targeted light.
fn first_state(inputs: &Value) -> Result<Value> {
    lights::state(&targets(inputs)?[0])
}

fn set_all(inputs: &Value, fields: Value) -> Result<Value> {
    let mut last = Value::Null;
    for a in targets(inputs)? {
        last = lights::set(&a, fields.clone())?;
    }
    Ok(last)
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn step_of(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

fn set_brightness(s: &Value, percent: f64) -> Result {
    set_all(s, json!({"on": 1, "brightness": percent.round().max(3.0) as i64})).map(|_| ())
}

fn set_temperature(s: &Value, kelvin: f64) -> Result {
    set_all(s, json!({"on": 1, "temperature": lights::kelvin_to_api(kelvin)})).map(|_| ())
}

fn power() -> Act {
    Act::default()
        .press(|s| {
            let on = first_state(s)?["on"] != 1;
            set_all(s, json!({"on": on as u8})).map(|_| ())
        })
        .show(POLL, |s| Ok(Show::state(first_state(s)?["on"] == 1)))
}

fn brightness_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let now = first_state(s)?["brightness"].as_f64().unwrap_or(0.0);
            // The lights' minimum is 3%.
            set_brightness(s, (now + step_of(s, 5.0) * ticks as f64).clamp(3.0, 100.0))
        })
        .show(POLL, |s| Ok(Show::percent(first_state(s)?["brightness"].as_f64().unwrap_or(0.0))))
}

fn temperature_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let now = lights::api_to_kelvin(first_state(s)?["temperature"].as_i64().unwrap_or(213)) as f64;
            set_temperature(s, (now + step_of(s, 100.0) * ticks as f64).clamp(2900.0, 7000.0))
        })
        .show(POLL, |s| {
            // A Light Strip has no white temperature.
            Ok(match first_state(s)?["temperature"].as_i64() {
                Some(t) => {
                    let kelvin = lights::api_to_kelvin(t);
                    Show { level: Some((kelvin as f64 - 2900.0) / 41.0), ..Show::value(format!("{kelvin}K")) }
                }
                None => Show::value("No temperature"),
            })
        })
}

fn main() -> Result {
    // Warm the list so the first press does not wait for discovery.
    std::thread::spawn(refresh_lights);
    Plugin::new("com.nervedeck.elgato-lights", include_str!("../defaults.json"))
        .action("power", power())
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
            "set-temperature",
            Act::default().press(|s| match number(s, "value").filter(|k| (2900.0..=7000.0).contains(k)) {
                Some(k) => set_temperature(s, k),
                None => Err(Error::msg("Temperature must be 2900–7000 K")),
            }),
        )
        .action(
            "set-color",
            Act::default().press(|s| {
                let Some((hue, saturation, brightness)) = lights::hex_to_hsb(s["color"].as_str().unwrap_or("")) else {
                    return Err(Error::msg("Color must look like #FF8800"));
                };
                set_all(s, json!({"on": 1, "hue": hue, "saturation": saturation, "brightness": brightness.max(3.0)})).map(|_| ())
            }),
        )
        .action(
            "battery",
            Act::default().show(Duration::from_secs(30), |s| {
                Ok(Show::title(match lights::battery(&targets(s)?[0])? {
                    Some(level) => format!("{level:.0}%"),
                    None => "No battery".into(),
                }))
            }),
        )
        .list("get-lights", |_| {
            let mut list = vec![(ALL.to_string(), "All lights".to_string())];
            list.extend(refresh_lights().into_iter().map(|(a, n)| (a.clone(), format!("{n} ({a})"))));
            Ok(list)
        })
        .run()
}
