//! USB Camera: the controls a UVC webcam advertises (image, white balance, exposure, focus, zoom,
//! pan / tilt, …) as dials, switches and keys. Linux talks V4L2, Windows DirectShow; each camera
//! shows only the controls it really has.

// macOS has no backend yet (the stub reports no cameras), so the shared model is unused there.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]

mod model;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(not(any(target_os = "linux", windows)))]
#[path = "unsupported.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;

use model::{find, label_of, master_of, Camera, Control, Kind, SLIDERS, TOGGLES};
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::time::Duration;

const FIRST: &str = "__first__";
const POLL: Duration = Duration::from_secs(2);

/// The camera an action targets: the one picked, or the first USB camera found.
fn pick(inputs: &Value) -> Result<Camera> {
    let want = inputs["camera"].as_str().unwrap_or(FIRST);
    let list = os::cameras();
    let found = if want.is_empty() || want == FIRST { list.into_iter().next() } else { list.into_iter().find(|c| c.id == want) };
    found.ok_or_else(|| Error::msg(if want.is_empty() || want == FIRST { "No USB camera found" } else { "That camera isn't connected" }))
}

fn controls_of(inputs: &Value) -> Result<(Camera, Vec<Control>)> {
    let cam = pick(inputs)?;
    let list = os::controls(&cam.id).map_err(Error::msg)?;
    Ok((cam, list))
}

fn need<'a>(list: &'a [Control], key: &str) -> Result<&'a Control> {
    find(list, key).ok_or_else(|| Error::msg(format!("This camera has no {}", label_of(key))))
}

/// A manual control does nothing while its auto mode is on; say so rather than switch it off.
fn ensure_active(list: &[Control], c: &Control) -> Result<()> {
    if !c.inactive {
        return Ok(());
    }
    match master_of(&c.key).and_then(|m| find(list, m)) {
        Some(m) => Err(Error::msg(format!("Turn off {} first", m.label))),
        None => Err(Error::msg(format!("{} can't be changed right now", c.label))),
    }
}

/// The key a generic action works on (picked from the camera's own controls).
fn picked(s: &Value) -> Result<String> {
    s["control"].as_str().filter(|c| !c.is_empty()).map(String::from).ok_or_else(|| Error::msg("Pick a control first"))
}

fn step_of(s: &Value) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(5.0)
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| s[key].as_str()?.trim().parse().ok())
}

fn write(cam: &Camera, key: &str, value: i64) -> Result {
    os::set(&cam.id, key, value).map(|_| ()).map_err(Error::msg)
}

fn adjust(s: &Value, key: &str, ticks: i64) -> Result {
    let (cam, list) = controls_of(s)?;
    let c = need(&list, key)?;
    ensure_active(&list, c)?;
    let Some(target) = c.target(None, Some(ticks as f64), step_of(s)) else {
        return Err(Error::msg(format!("{} isn't a slider on this camera", c.label)));
    };
    write(&cam, key, target)
}

fn flip(s: &Value, key: &str) -> Result {
    let (cam, list) = controls_of(s)?;
    let c = need(&list, key)?;
    if !matches!(c.kind, Kind::Bool { .. }) {
        return Err(Error::msg(format!("{} isn't an on/off control", c.label)));
    }
    write(&cam, key, (c.value == 0) as i64)
}

/// The control `key` of the action's camera; `None` when the camera hasn't got it.
fn current(s: &Value, key: &str) -> Result<Option<Control>> {
    let (_, list) = controls_of(s)?;
    Ok(find(&list, key).cloned())
}

fn dial_show(s: &Value, key: &str) -> Result<Show> {
    Ok(match current(s, key)? {
        Some(c) => Show { level: Some(c.percent() as f64), ..Show::value(c.show()) },
        None => Show::value("Not supported"),
    })
}

fn range_dial(key: &'static str) -> Act {
    Act::default().turn(move |s, ticks| adjust(s, key, ticks)).show(POLL, move |s| dial_show(s, key))
}

fn switch(key: &'static str) -> Act {
    Act::default().press(move |s| flip(s, key)).show(POLL, move |s| Ok(Show::state(current(s, key)?.is_some_and(|c| c.value != 0))))
}

fn control_dial() -> Act {
    Act::default().turn(|s, ticks| adjust(s, &picked(s)?, ticks)).show(POLL, |s| match picked(s) {
        Ok(key) => dial_show(s, &key),
        Err(_) => Ok(Show::value("Pick a control")),
    })
}

fn picked_switch() -> Act {
    Act::default().press(|s| flip(s, &picked(s)?)).show(POLL, |s| {
        let Ok(key) = picked(s) else { return Ok(Show::title("Pick a control")) };
        Ok(match current(s, &key)? {
            Some(c) => Show::state(c.value != 0),
            None => Show::title("Not supported"),
        })
    })
}

fn cycle(s: &Value) -> Result {
    let key = picked(s)?;
    let (cam, list) = controls_of(s)?;
    let c = need(&list, &key)?;
    ensure_active(&list, c)?;
    let Kind::Menu { items, .. } = &c.kind else { return Err(Error::msg(format!("{} has no options to cycle", c.label))) };
    let at = items.iter().position(|i| i.0 == c.value).unwrap_or(0);
    let n = items.len();
    let to = if s["direction"] == "previous" { (at + n - 1) % n } else { (at + 1) % n };
    write(&cam, &key, items[to].0)
}

fn option_key() -> Act {
    Act::default().press(cycle).show(POLL, |s| {
        let Ok(key) = picked(s) else { return Ok(Show::title("Pick a control")) };
        Ok(Show::title(match current(s, &key)? {
            Some(c) => format!("{}\n{}", c.label, c.show()),
            None => "Not supported".into(),
        }))
    })
}

fn set(s: &Value) -> Result {
    let key = picked(s)?;
    let Some(position) = number(s, "value").filter(|p| (0.0..=100.0).contains(p)) else { return Err(Error::msg("Position must be 0–100")) };
    let (cam, list) = controls_of(s)?;
    let c = need(&list, &key)?;
    ensure_active(&list, c)?;
    let Some(target) = c.target(Some(position), None, 5.0) else { return Err(Error::msg(format!("{} isn't a slider on this camera", c.label))) };
    write(&cam, &key, target)
}

/// Write the camera's factory value of one control.
fn reset_one(cam: &Camera, c: &Control) -> Result {
    match c.default_value() {
        Some(v) => os::set(&cam.id, &c.key, v).map(|_| ()).map_err(Error::msg),
        None => Ok(()), // no usable default to go back to
    }
}

fn reset(s: &Value) -> Result {
    let (cam, list) = controls_of(s)?;
    if s["all"] != true && s["all"] != "true" {
        let Ok(key) = picked(s) else { return Err(Error::msg("Pick a control or tick \"Reset every control\"")) };
        let c = need(&list, &key)?;
        ensure_active(&list, c)?;
        return reset_one(&cam, c);
    }
    // Auto modes first: they decide which manual controls accept a write.
    let (switches, rest): (Vec<&Control>, Vec<&Control>) = list.iter().partition(|c| !matches!(c.kind, Kind::Range { .. }));
    let mut failed = 0;
    for c in &switches {
        failed += reset_one(&cam, c).is_err() as usize;
    }
    let now = os::controls(&cam.id).map_err(Error::msg)?;
    for c in rest {
        if find(&now, &c.key).is_some_and(|n| !n.inactive) {
            failed += reset_one(&cam, c).is_err() as usize;
        }
    }
    if failed > 0 {
        return Err(Error::msg(format!("{failed} control(s) wouldn't reset")));
    }
    Ok(())
}

/// The picked camera's controls of one kind.
fn control_options(s: &Value, want: fn(&Kind) -> bool) -> Result<Vec<(String, String)>> {
    let (_, list) = controls_of(s)?;
    Ok(list
        .iter()
        .filter(|c| want(&c.kind))
        .map(|c| {
            let label = match &c.kind {
                Kind::Range { min, max, .. } => format!("{} ({min} to {max})", c.label),
                _ => c.label.clone(),
            };
            (c.key.clone(), label)
        })
        .collect())
}

fn main() -> Result {
    let mut plugin = Plugin::new("com.nervedeck.usb-camera", include_str!("../defaults.json"))
        .action("control-dial", control_dial())
        .action("switch", picked_switch())
        .action("option", option_key())
        .action("set", Act::default().press(set))
        .action("reset", Act::default().press(reset))
        .list("get-cameras", |_| {
            let mut list = vec![(FIRST.to_string(), "First camera found".to_string())];
            list.extend(os::cameras().into_iter().map(|c| (c.id, c.name)));
            Ok(list)
        })
        .list("controls-range", |s| control_options(s, |k| matches!(k, Kind::Range { .. })))
        .list("controls-switch", |s| control_options(s, |k| matches!(k, Kind::Bool { .. })))
        .list("controls-menu", |s| control_options(s, |k| matches!(k, Kind::Menu { .. })))
        .list("controls-all", |s| control_options(s, |_| true));
    for &(key, ..) in SLIDERS {
        plugin = plugin.action(&format!("{key}-dial"), range_dial(key));
    }
    for &(key, _) in TOGGLES {
        plugin = plugin.action(key, switch(key));
    }
    plugin.run()
}
