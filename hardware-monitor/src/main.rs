//! Hardware Monitor: live temperatures, fan speeds, power and GPU load / VRAM from the machine's
//! sensors, on a key or a gauge, with an optional alert threshold.
//!
//! Routes (read-only): Linux hwmon sysfs + amdgpu + RAPL; Windows LibreHardwareMonitor's (or
//! OpenHardwareMonitor's) WMI namespace, ACPI thermal zones; macOS IOHIDEventSystemClient (Apple
//! silicon) and the SMC through IOKit; NVIDIA GPUs through NVML on Windows and Linux.

#[cfg(any(windows, test))]
mod lhm;
#[cfg(any(windows, target_os = "linux"))]
mod nvml;
mod sensors;

use base64::Engine as _;
use plugin_kit::{Act, Plugin, Result, Show, Value};
use sensors::{Kind, Sensor};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(2);

/// The short name a tile shows: the user's, the auto pick's, or the sensor's own.
fn short_name(ic: &Value, id: &str, s: &Sensor) -> String {
    let custom = text(ic, "name");
    if !custom.trim().is_empty() {
        return custom.trim().to_string();
    }
    if let Some(n) = sensors::auto_short(id) {
        return n.to_string();
    }
    let generic = ["", "Temperature", "Load", "Power", "Fan", "Memory used", "VRAM used", "Composite"];
    if generic.contains(&s.name.as_str()) {
        s.group.clone()
    } else {
        s.name.clone()
    }
}

fn sensor_id(ic: &Value, key: &str) -> String {
    let id = text(ic, key).to_string();
    if id.trim().is_empty() {
        (if key == "sensor_b" { "auto:gpu-temp" } else { "auto:cpu-temp" }).to_string()
    } else {
        id
    }
}

fn alerting(ic: &Value, s: &Sensor) -> bool {
    let unit_f = text(ic, "unit") == "f";
    text(ic, "alert").trim().replace(',', ".").parse::<f64>().is_ok_and(|t| sensors::comparable(s, unit_f) >= t)
}

fn svg_uri(svg: String) -> String {
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

/// Ring gauge (linux-tools System Stats style) filled to `frac`, with `text` in the middle.
fn gauge(frac: f64, text: &str, alert: bool) -> String {
    let f = frac.clamp(0.0, 1.0);
    let color = if alert || f >= 0.85 { "#ef4444" } else if f >= 0.6 { "#f59e0b" } else { "#22c55e" };
    let circ = 2.0 * std::f64::consts::PI * 40.0;
    let size = if text.chars().count() > 4 { 22 } else { 28 };
    svg_uri(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="none" stroke="#888888" stroke-opacity="0.3" stroke-width="10"/><circle cx="50" cy="50" r="40" fill="none" stroke="{color}" stroke-width="10" stroke-linecap="round" stroke-dasharray="{:.1} {circ:.1}" transform="rotate(-90 50 50)"/><text x="50" y="{}" text-anchor="middle" font-family="sans-serif" font-size="{size}" font-weight="600" fill="#888888">{text}</text></svg>"##,
        circ * f,
        50 + size * 2 / 5
    ))
}

/// The number in a gauge's centre ("54°", "34%", "28W", "1.2G", "1250").
fn gauge_text(s: &Sensor, unit_f: bool) -> String {
    let v = sensors::comparable(s, unit_f);
    match s.kind {
        Kind::Temp => format!("{v:.0}°"),
        Kind::Load | Kind::FanPct => format!("{v:.0}%"),
        Kind::Power if v < 10.0 => format!("{v:.1}W"),
        Kind::Power => format!("{v:.0}W"),
        Kind::Memory if v >= 1024.0 => format!("{:.1}G", v / 1024.0),
        Kind::Memory => format!("{v:.0}M"),
        Kind::Fan => format!("{v:.0}"),
    }
}

fn parse(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse().ok()
}

fn readout(ic: &Value) -> Result<Show> {
    let id = sensor_id(ic, "sensor");
    let scan = sensors::scan();
    let Some(s) = sensors::find(&scan, &id) else {
        return Ok(missing(&scan, &id));
    };
    let unit_f = text(ic, "unit") == "f";
    let alert = alerting(ic, s);
    Ok(Show {
        state: Some(u32::from(alert)),
        image: Some(format!("icons/keys/{}", if alert { "triangle-alert" } else { sensors::icon(s.kind) })),
        ..Show::title(format!("{}\n{}", nervedeck_sdk::fit(&short_name(ic, &id, s), 10), sensors::format(s, unit_f)))
    })
}

fn gauge_visual(ic: &Value) -> Result<Show> {
    let id = sensor_id(ic, "sensor");
    let scan = sensors::scan();
    let Some(s) = sensors::find(&scan, &id) else {
        return Ok(missing(&scan, &id));
    };
    let unit_f = text(ic, "unit") == "f";
    let (mut lo, mut hi) = sensors::scale(s);
    if s.kind == Kind::Temp && unit_f {
        (lo, hi) = (sensors::fahrenheit(lo), sensors::fahrenheit(hi));
    }
    let lo = parse(text(ic, "min")).unwrap_or(lo);
    let hi = parse(text(ic, "max")).unwrap_or(hi);
    let frac = if hi > lo { (sensors::comparable(s, unit_f) - lo) / (hi - lo) } else { 0.0 };
    let alert = alerting(ic, s);
    Ok(Show {
        state: Some(u32::from(alert)),
        image: Some(gauge(frac, &gauge_text(s, unit_f), alert)),
        ..Show::title(format!("{} {}", nervedeck_sdk::fit(&short_name(ic, &id, s), 6), sensors::format(s, unit_f)))
    })
}

fn pair(ic: &Value) -> Result<Show> {
    let scan = sensors::scan();
    let unit_f = text(ic, "unit") == "f";
    let line = |key: &str| {
        let id = sensor_id(ic, key);
        match sensors::find(&scan, &id) {
            Some(s) => {
                let name = sensors::auto_short(&id).map(str::to_string).unwrap_or_else(|| if s.name.is_empty() { s.group.clone() } else { s.name.clone() });
                format!("{} {}", nervedeck_sdk::fit(&name, 6), sensors::format(s, unit_f))
            }
            None => format!("{} n/a", sensors::auto_short(&id).unwrap_or("Sensor")),
        }
    };
    Ok(Show::title(format!("{}\n{}", line("sensor"), line("sensor_b"))))
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

/// No such sensor here: say so on the key.
fn missing(scan: &sensors::Scan, id: &str) -> Show {
    Show { state: Some(0), image: Some("icons/keys/circle-help".into()), ..Show::title(sensors::missing(scan, id)) }
}

fn main() -> Result {
    Plugin::new("com.nervedeck.hardware-monitor", include_str!("../defaults.json"))
        .action("sensor", Act::default().show(EVERY, readout))
        .action("gauge", Act::default().show(EVERY, gauge_visual))
        .action("pair", Act::default().show(EVERY, pair))
        .list("sensors", |_| {
            let scan = sensors::scan();
            let mut list: Vec<(String, String)> = sensors::AUTO
                .iter()
                .map(|(v, l, _)| {
                    let now = sensors::find(&scan, v).map(|s| format!(" — {}", sensors::format(s, false))).unwrap_or_else(|| " — not found".into());
                    (v.to_string(), format!("{l} (automatic){now}"))
                })
                .collect();
            list.extend(scan.sensors.iter().map(|s| (s.id.clone(), format!("{} — {}", s.title(), sensors::format(s, false)))));
            Ok(list)
        })
        .run()
}
