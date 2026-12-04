//! Text to Speech: read the selected text, the clipboard or any text aloud with the OS's own voices,
//! stop it, pick the voice, and turn rate and volume on dials. Windows: WinRT SpeechSynthesizer;
//! macOS: the system synthesizer through `say`; Linux: Speech Dispatcher over SSIP.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod os;
#[cfg(windows)]
#[path = "win.rs"]
mod os;
// `say`'s voice list parser, tested on every OS.
#[cfg(all(test, not(target_os = "macos")))]
#[allow(dead_code)]
#[path = "mac.rs"]
mod mac_say;

use nervedeck_sdk::os::placeholders::Escape;
use nervedeck_sdk::stream_deck;
use plugin_kit::{json, serde_json, Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::Duration;

/// One voice the OS offers: `id` is what the OS calls it, `label` what the picker shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub id: String,
    pub label: String,
}

/// The plugin-wide voice, rate (1.0 = normal) and volume (0–100), kept in `settings.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub voice: String,
    pub rate: f64,
    pub volume: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { voice: String::new(), rate: 1.0, volume: 100.0 }
    }
}

const RATE_MIN: f64 = 50.0;
const RATE_MAX: f64 = 300.0;

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

fn settings_file() -> std::path::PathBuf {
    nervedeck_sdk::data_dir().join("settings.json")
}

fn parse_settings(text: &str) -> Settings {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let d = Settings::default();
    Settings {
        voice: v["voice"].as_str().unwrap_or("").to_string(),
        rate: v["rate"].as_f64().filter(|r| r.is_finite()).map(|r| r.clamp(RATE_MIN / 100.0, RATE_MAX / 100.0)).unwrap_or(d.rate),
        volume: v["volume"].as_f64().filter(|r| r.is_finite()).map(|r| r.clamp(0.0, 100.0)).unwrap_or(d.volume),
    }
}

fn settings() -> Settings {
    SETTINGS.lock().unwrap().get_or_insert_with(|| std::fs::read_to_string(settings_file()).map(|t| parse_settings(&t)).unwrap_or_default()).clone()
}

fn update(f: impl FnOnce(&mut Settings)) -> Settings {
    let mut s = settings();
    f(&mut s);
    *SETTINGS.lock().unwrap() = Some(s.clone());
    let text = json!({"voice": s.voice, "rate": s.rate, "volume": s.volume}).to_string();
    if let Err(e) = std::fs::write(settings_file(), text) {
        stream_deck::logger().warn(format!("couldn't save settings: {e}"));
    }
    s
}

fn err(e: String) -> Error {
    Error::msg(e)
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

fn voices(with_default: bool) -> Result<Vec<(String, String)>> {
    let mut list = os::voices().map_err(err)?;
    list.sort_by_key(|a| a.label.to_lowercase());
    let mut options = vec![];
    if with_default {
        options.push((String::new(), "The voice chosen for the plugin".to_string()));
    }
    options.extend(list.into_iter().map(|v| (v.id, v.label)));
    Ok(options)
}

/// The text a Speak key reads, placeholders expanded; a clear error when it comes out empty.
fn text_to_speak(s: &Value) -> Result<String> {
    let raw = Some(text(s, "text")).filter(|t| !t.trim().is_empty()).unwrap_or("{selection}");
    let spoken = nervedeck_sdk::os::expand(raw, Escape::Raw).map_err(|e| Error::msg(e.to_string()))?;
    if !spoken.trim().is_empty() {
        return Ok(spoken);
    }
    Err(Error::msg(if raw.contains("{selection}") {
        "Nothing is selected"
    } else if raw.contains("{clipboard}") {
        "The clipboard has no text"
    } else {
        "Nothing to speak"
    }))
}

fn speak(s: &Value) -> Result {
    if os::speaking() && text(s, "mode") != "restart" {
        return os::stop().map_err(err);
    }
    let spoken = text_to_speak(s)?;
    let mut chosen = settings();
    if !text(s, "voice").is_empty() {
        chosen.voice = text(s, "voice").to_string();
    }
    os::speak(&spoken, &chosen).map_err(err)
}

fn use_voice() -> Act {
    Act::default()
        .press(|s| {
            let voice = text(s, "voice").to_string();
            if voice.is_empty() {
                return Err(Error::msg("Choose a voice"));
            }
            update(|c| c.voice = voice);
            Ok(())
        })
        .show(Duration::from_secs(1), |s| Ok(Show::state(!text(s, "voice").is_empty() && text(s, "voice") == settings().voice)))
}

fn percent_step(s: &Value, default: f64) -> f64 {
    let typed = s["step"].as_f64().or_else(|| text(s, "step").trim().trim_end_matches('%').trim().parse().ok());
    typed.filter(|v| *v > 0.0 && v.is_finite()).unwrap_or(default)
}

/// A dial over one number of the plugin's voice settings.
fn number_dial(default_step: f64, min: f64, max: f64, get: fn(&Settings) -> f64, set: fn(&mut Settings, f64)) -> Act {
    Act::default()
        .turn(move |s, ticks| {
            let next = (get(&settings()) + ticks as f64 * percent_step(s, default_step)).clamp(min, max).round();
            update(|c| set(c, next));
            Ok(())
        })
        .show(Duration::from_secs(2), move |_| {
            let now = get(&settings()).round();
            Ok(Show { level: Some((now - min) / (max - min) * 100.0), ..Show::value(format!("{now}%")) })
        })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.text-to-speech", include_str!("../defaults.json"))
        .action("speak", Act::default().press(speak))
        .action("stop", Act::default().press(|_| os::stop().map_err(err)).show(Duration::from_millis(500), |_| Ok(Show::state(os::speaking()))))
        .action("voice", use_voice())
        .action("rate-dial", number_dial(10.0, RATE_MIN, RATE_MAX, |c| c.rate * 100.0, |c, v| c.rate = v / 100.0))
        .action("volume-dial", number_dial(5.0, 0.0, 100.0, |c| c.volume, |c, v| c.volume = v))
        .list("voices", |_| voices(false))
        .list("voices-or-default", |_| voices(true))
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_parse() {
        assert_eq!(parse_settings(""), Settings::default());
        let s = parse_settings(r#"{"voice":"Samantha","rate":9,"volume":-3}"#);
        assert_eq!(s, Settings { voice: "Samantha".into(), rate: 3.0, volume: 0.0 });
        assert_eq!(parse_settings(r#"{"rate":1.5}"#).rate, 1.5);
    }
}
