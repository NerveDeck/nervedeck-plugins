//! Voicemeeter: strip and bus mute and gain, strip routing (A1–A5 / B1–B3), Macro Buttons and
//! configurations, through Voicemeeter's own Remote API (`VoicemeeterRemote64.dll`). Standard,
//! Banana and Potato. Windows only: Voicemeeter is.

#[cfg_attr(not(windows), allow(dead_code))]
mod layout;

#[cfg(not(windows))]
fn main() {
    eprintln!("voicemeeter only runs on Windows");
    std::process::exit(1);
}

#[cfg(windows)]
mod remote;

#[cfg(windows)]
fn main() -> plugin_kit::Result {
    app::run()
}

#[cfg(windows)]
mod app {
    use crate::layout::{self, param, Edition, Target};
    use crate::remote;
    use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
    use std::time::Duration;

    const POLL: Duration = Duration::from_secs(1);

    fn index(raw: &str, what: &str, count: usize) -> Result<usize> {
        let i: usize = raw.trim().parse().map_err(|_| Error::msg(format!("Choose a {what}")))?;
        if i >= count {
            return Err(Error::msg(format!("This Voicemeeter edition has no {what} {}", i + 1)));
        }
        Ok(i)
    }

    fn strip(raw: &str) -> Result<Target> {
        Ok(Target::Strip(index(raw, "strip", remote::edition()?.strip_count())?))
    }

    fn bus(raw: &str) -> Result<Target> {
        Ok(Target::Bus(index(raw, "bus", remote::edition()?.bus_count())?))
    }

    fn target(kind: &str, raw: &str) -> Result<Target> {
        if kind == "bus" {
            bus(raw)
        } else {
            strip(raw)
        }
    }

    /// The label the user gave it in Voicemeeter, else the edition's name for it.
    fn name(ed: Edition, t: Target) -> String {
        let label = remote::get_str(&param(t, "Label")).unwrap_or_default();
        if !label.trim().is_empty() {
            return label;
        }
        match t {
            Target::Strip(i) => ed.strip_default(i),
            Target::Bus(i) => ed.bus_default(i),
        }
    }

    fn text<'a>(s: &'a Value, key: &str) -> &'a str {
        s[key].as_str().unwrap_or("")
    }

    fn options(kind: &str) -> Result<Vec<(String, String)>> {
        let ed = remote::edition()?;
        let (count, make): (usize, fn(usize) -> Target) = if kind == "bus" { (ed.bus_count(), Target::Bus) } else { (ed.strip_count(), Target::Strip) };
        Ok((0..count).map(|i| (i.to_string(), format!("{} · {}", i + 1, name(ed, make(i))))).collect())
    }

    /// Flip a 0 / 1 parameter.
    fn flip(p: &str) -> Result {
        let on = remote::get(p)? == 0.0;
        remote::set(p, if on { 1.0 } else { 0.0 })
    }

    fn flag(p: &str) -> Result<Show> {
        Ok(Show::state(remote::get(p)? != 0.0))
    }

    fn mute_param(kind: &str, s: &Value) -> Result<String> {
        Ok(param(target(kind, text(s, kind))?, "Mute"))
    }

    /// Mute toggle for a strip (`kind` "strip") or a bus.
    fn mute(kind: &'static str) -> Act {
        Act::default().press(move |s| flip(&mute_param(kind, s)?)).show(POLL, move |s| flag(&mute_param(kind, s)?))
    }

    /// Gain fader in dB for a strip or a bus; a press flips its mute.
    fn gain(kind: &'static str) -> Act {
        Act::default()
            .press(move |s| flip(&mute_param(kind, s)?))
            .turn(move |s, ticks| {
                let p = param(target(kind, text(s, kind))?, "Gain");
                let step = s["step"].as_f64().or_else(|| text(s, "step").trim().parse().ok()).filter(|v| *v > 0.0).unwrap_or(1.0);
                let next = layout::next_gain(remote::get(&p)?, None, ticks as f64, step);
                remote::set(&p, next)
            })
            .show(POLL, move |s| {
                let db = remote::get(&param(target(kind, text(s, kind))?, "Gain"))?;
                let level = (db - layout::GAIN_MIN) / (layout::GAIN_MAX - layout::GAIN_MIN) * 100.0;
                Ok(Show { level: Some(level), ..Show::value(format!("{:.1} dB", db)) })
            })
    }

    fn routing(ctx_strip: &str, output: &str) -> Result<String> {
        let ed = remote::edition()?;
        let t = strip(ctx_strip)?;
        let out = layout::routing(ed, output).ok_or_else(|| Error::msg(format!("{} has no output {output}", ed.name())))?;
        Ok(param(t, &out))
    }

    fn route(s: &Value) -> Result<String> {
        routing(text(s, "strip"), text(s, "output"))
    }

    fn macro_button(s: &Value) -> Result {
        let typed = s["button"].as_i64().or_else(|| text(s, "button").trim().parse().ok());
        let b = typed.filter(|b| (0..80).contains(b)).ok_or_else(|| Error::msg("Enter a macro button number from 0 to 79"))? as i32;
        if text(s, "mode") == "toggle" {
            return remote::macro_set(b, !remote::macro_get(b)?);
        }
        remote::macro_set(b, true)?;
        std::thread::sleep(Duration::from_millis(50));
        remote::macro_set(b, false)
    }

    fn load_config(s: &Value) -> Result {
        let path = text(s, "path").trim().trim_matches('"');
        if path.is_empty() {
            return Err(Error::msg("Enter the path of a Voicemeeter configuration (.xml)"));
        }
        if !std::path::Path::new(path).is_file() {
            return Err(Error::msg(format!("No file at {path}")));
        }
        remote::edition()?;
        remote::set_str("Command.Load", path)
    }

    pub fn run() -> Result {
        Plugin::new("com.nervedeck.voicemeeter", include_str!("../defaults.json"))
            .action("strip-mute", mute("strip"))
            .action("strip-gain-dial", gain("strip"))
            .action("bus-mute", mute("bus"))
            .action("bus-gain-dial", gain("bus"))
            .action("route", Act::default().press(|s| flip(&route(s)?)).show(POLL, |s| flag(&route(s)?)))
            .action("macro", Act::default().press(macro_button))
            .action("load-config", Act::default().press(load_config))
            .action(
                "restart-engine",
                Act::default().press(|_| {
                    remote::edition()?;
                    remote::set("Command.Restart", 1.0)
                }),
            )
            .action(
                "show",
                Act::default().press(|_| match remote::edition() {
                    Ok(_) => remote::set("Command.Show", 1.0),
                    Err(_) => remote::launch(None),
                }),
            )
            .list("strips", |_| options("strip"))
            .list("buses", |_| options("bus"))
            .list("outputs", |_| Ok(remote::edition()?.outputs_names().into_iter().map(|o| (o.to_string(), o.to_string())).collect()))
            .run()
    }
}
