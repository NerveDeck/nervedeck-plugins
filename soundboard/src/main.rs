//! Soundboard: play mp3 / wav / ogg / flac files from a key to any output device (and a second one,
//! e.g. a virtual cable into your mic plus your headphones), a master volume dial, and on Windows
//! Soundpad through its remote control pipe.

mod engine;
#[cfg(not(target_os = "linux"))]
mod out_cpal;
#[cfg(target_os = "linux")]
mod out_pulse;
mod soundpad;

use engine::{Mode, Sound, DEFAULT};
use plugin_kit::{context, Act, Error, Plugin, Result, Show, Value};
use std::path::PathBuf;
use std::time::Duration;

const NONE: &str = "";

fn err(e: String) -> Error {
    Error::msg(e)
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

fn options(with_none: bool) -> Result<Vec<(String, String)>> {
    let mut list = vec![];
    if with_none {
        list.push((NONE.to_string(), "None".to_string()));
    }
    list.extend(engine::output_options().map_err(err)?);
    Ok(list)
}

fn percent(raw: &str) -> f32 {
    raw.trim().trim_end_matches('%').trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 200.0) / 100.0).unwrap_or(1.0)
}

fn sound(s: &Value) -> Result<Sound> {
    let file = text(s, "file").trim().trim_matches('"');
    if file.is_empty() {
        return Err(Error::msg("Choose a sound file"));
    }
    let mut outputs = vec![];
    for key in ["output", "output2"] {
        let v = text(s, key);
        let v = if key == "output" && v.is_empty() { DEFAULT } else { v }.to_string();
        if !v.is_empty() && !outputs.contains(&v) {
            outputs.push(v);
        }
    }
    let path = match file.strip_prefix("~/") {
        Some(rest) => std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|h| PathBuf::from(h).join(rest)).unwrap_or_else(|| PathBuf::from(file)),
        None => PathBuf::from(file),
    };
    let gain = match s["volume"].as_f64() {
        Some(v) => percent(&v.to_string()),
        None => percent(text(s, "volume")),
    };
    Ok(Sound { path, outputs, gain, looping: false })
}

fn play(s: &Value) -> Result {
    engine::press(context(s), Mode::parse(text(s, "mode")), sound(s)?).map_err(err).map(|_| ())
}

/// Plays while the key is held.
fn hold() -> Act {
    Act::default()
        .press(|s| {
            let mut held = sound(s)?;
            held.looping = s["loop"] != false && s["loop"] != "false";
            engine::start(context(s), held).map_err(err)
        })
        .release(|s| {
            engine::stop(context(s));
            Ok(())
        })
}

fn master_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let step = s["step"].as_f64().or_else(|| text(s, "step").trim().parse().ok()).filter(|v| *v > 0.0).unwrap_or(5.0);
            let next = (engine::master() as f64 * 100.0 + ticks as f64 * step).clamp(0.0, 100.0).round();
            engine::set_master(next as f32 / 100.0);
            Ok(())
        })
        .show(Duration::from_secs(2), |_| Ok(Show::percent((engine::master() as f64 * 100.0).round())))
}

fn soundpad_play(s: &Value) -> Result {
    let i: u32 = text(s, "sound").trim().parse().map_err(|_| Error::msg("Choose a Soundpad sound"))?;
    let (speakers, mic) = soundpad::lines(text(s, "lines"));
    soundpad::run(&format!("DoPlaySound({i}, {speakers}, {mic})")).map_err(err)
}

fn main() -> Result {
    Plugin::new("com.nervedeck.soundboard", include_str!("../defaults.json"))
        .action("play", Act::default().press(play))
        .action("hold", hold())
        .action(
            "stop-all",
            Act::default().press(|_| {
                engine::stop_all();
                Ok(())
            }),
        )
        .action("master-volume-dial", master_dial())
        // Soundpad's own remote control (Windows; Soundpad has no macOS or Linux build).
        .action("soundpad-play", Act::default().press(soundpad_play))
        .action("soundpad-stop", Act::default().press(|_| soundpad::run("DoStopSound()").map_err(err)))
        .action("soundpad-pause", Act::default().press(|_| soundpad::run("DoTogglePause()").map_err(err)))
        .list("outputs", |_| options(false))
        .list("outputs-or-none", |_| options(true))
        .list("soundpad-sounds", |_| match soundpad::sounds().map_err(err)? {
            list if list.is_empty() => Err(Error::msg("Soundpad's sound list is empty")),
            list => Ok(list.into_iter().map(|s| (s.index.to_string(), format!("{} · {}", s.index, s.title))).collect()),
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::percent;

    #[test]
    fn volumes() {
        assert_eq!(percent("100"), 1.0);
        assert_eq!(percent(" 50 % "), 0.5);
        assert_eq!(percent(""), 1.0);
        assert_eq!(percent("abc"), 1.0);
        assert_eq!(percent("-5"), 0.0);
        assert_eq!(percent("500"), 2.0);
    }
}
