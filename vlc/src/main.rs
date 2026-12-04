//! VLC over its built-in HTTP interface.

use base64::Engine;
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(2500);

fn setting(key: &str, default: &str) -> String {
    Some(plugin_kit::global(key)).filter(|v| !v.is_empty()).unwrap_or_else(|| default.into())
}

/// `requests/status.json`, after running `command` when one is given.
fn request(command: Option<&str>, params: &[(&str, &str)]) -> Result<Value> {
    let base = format!("http://{}:{}", setting("host", "127.0.0.1"), setting("port", "8080"));
    let mut req = ureq::get(&format!("{base}/requests/status.json")).timeout(Duration::from_secs(10));
    if let Some(password) = nervedeck_sdk::secrets::get("VLC_PASSWORD") {
        let token = base64::engine::general_purpose::STANDARD.encode(format!(":{password}"));
        req = req.set("Authorization", &format!("Basic {token}"));
    }
    if let Some(c) = command {
        req = req.query("command", c);
    }
    for (k, v) in params {
        req = req.query(k, v);
    }
    match req.call() {
        Ok(r) => r.into_json().map_err(|e| Error::msg(format!("VLC returned invalid JSON: {e}"))),
        Err(ureq::Error::Status(401, _)) => Err(Error::msg("VLC rejected the configured HTTP password")),
        Err(ureq::Error::Status(code, _)) => Err(Error::msg(format!("VLC returned HTTP {code}"))),
        Err(e) => Err(Error::msg(format!("VLC is not reachable at {base}: make sure it is open with its Web interface enabled ({e})"))),
    }
}

/// The last reading, so keys of one poll round ask VLC once.
static LAST: Mutex<Option<(Instant, Option<Value>)>> = Mutex::new(None);

fn remember(status: Option<Value>) {
    *LAST.lock().unwrap() = Some((Instant::now(), status));
}

/// What VLC is doing now; `None` while it cannot be reached.
fn status() -> Option<Value> {
    if let Some((at, s)) = LAST.lock().unwrap().as_ref() {
        if at.elapsed() < Duration::from_secs(1) {
            return s.clone();
        }
    }
    let s = request(None, &[]).ok();
    remember(s.clone());
    s
}

fn send(command: &str, params: &[(&str, &str)]) -> Result {
    remember(Some(request(Some(command), params)?));
    Ok(())
}

/// The state of `play-pause`: stopped, paused, playing.
fn playback(s: &Value) -> u32 {
    match s["state"].as_str().unwrap_or("").to_lowercase().as_str() {
        "paused" => 1,
        "playing" => 2,
        _ => 0,
    }
}

fn fullscreen(s: &Value) -> bool {
    let f = &s["fullscreen"];
    f.as_bool() == Some(true) || f.as_str() == Some("1") || f.as_i64() == Some(1)
}

fn command(name: &'static str, params: &'static [(&'static str, &'static str)]) -> Act {
    Act::default().press(move |_| send(name, params))
}

fn main() -> Result {
    Plugin::new("com.nervedeck.vlc", include_str!("../defaults.json"))
        .secret("password", "VLC_PASSWORD")
        .action(
            "playback-status",
            Act::default()
                .press(|_| request(None, &[]).map(|s| remember(Some(s))))
                // Offline, then the states of play-pause.
                .show(POLL, |_| Ok(Show::state(status().map_or(0, |s| playback(&s) + 1)))),
        )
        .action("play-pause", command("pl_pause", &[]).show(POLL, |_| Ok(Show::state(status().map_or(0, |s| playback(&s))))))
        .action("fullscreen", command("fullscreen", &[]).show(POLL, |_| Ok(Show::state(status().is_some_and(|s| fullscreen(&s))))))
        .action("stop", command("pl_stop", &[]))
        .action("next", command("pl_next", &[]))
        .action("previous", command("pl_previous", &[]))
        .action("seek-backward", command("seek", &[("val", "-10S")]))
        .action("seek-forward", command("seek", &[("val", "+10S")]))
        .action("volume-down", command("volume", &[("val", "-20")]))
        .action("volume-up", command("volume", &[("val", "+20")]))
        .action(
            "open-url",
            Act::default().press(|s| match s["url"].as_str().map(str::trim).filter(|u| !u.is_empty()) {
                Some(url) => send("in_play", &[("input", url)]),
                None => Err(Error::msg("Media URL is required")),
            }),
        )
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn states_follow_what_vlc_reports() {
        assert_eq!(playback(&json!({"state": "playing"})), 2);
        assert_eq!(playback(&json!({"state": "Paused"})), 1);
        assert_eq!(playback(&json!({})), 0);
        assert!(fullscreen(&json!({"fullscreen": 1})) && fullscreen(&json!({"fullscreen": true})) && !fullscreen(&json!({"fullscreen": 0})));
    }
}
