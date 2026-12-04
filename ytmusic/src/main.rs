//! YouTube Music Desktop App (YTMDesktop 2.x) through its Companion Server: playback, likes,
//! volume, repeat, shuffle, seeking and playlists.

mod ytmd;

use base64::Engine;
use plugin_kit::{json, status, Act, Error, Plugin, Result, Show, Value};
use std::io::Read as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use ytmd::Conn;

const POLL: Duration = Duration::from_secs(1);

/// The newest state: pushed by the realtime feed, or fetched when the feed is down.
static STATE: Mutex<Option<(Instant, bool, Value)>> = Mutex::new(None);
/// The state has no mute flag, so the plugin remembers what it last did.
static MUTED: AtomicBool = AtomicBool::new(false);
static CONNECTING: AtomicBool = AtomicBool::new(false);

fn state() -> Result<Value> {
    if let Some((at, live, v)) = STATE.lock().unwrap().as_ref() {
        // A realtime state stays good while the feed is up; a fetched one for a second.
        if (*live && at.elapsed() < Duration::from_secs(30)) || at.elapsed() < Duration::from_millis(900) {
            return Ok(v.clone());
        }
    }
    let v = Conn::saved()?.get("state")?;
    *STATE.lock().unwrap() = Some((Instant::now(), false, v.clone()));
    Ok(v)
}

fn command(name: &str, data: Option<Value>) -> Result {
    Conn::saved()?.command(name, data)?;
    // The realtime feed sends the new state; without it, fetch fresh on the next read.
    if let Some(s) = STATE.lock().unwrap().as_mut() {
        if !s.1 {
            s.0 = Instant::now() - Duration::from_secs(60);
        }
    }
    Ok(())
}

fn run_feed() {
    let mut refused = 0;
    loop {
        // A refused token is not tried over and over: Connect starts afresh.
        if let Some(c) = Conn::saved().ok().filter(|_| refused < 3) {
            let r = ytmd::realtime(&c, &|s| *STATE.lock().unwrap() = Some((Instant::now(), true, s)));
            if let Some(s) = STATE.lock().unwrap().as_mut() {
                s.1 = false;
            }
            match r {
                Err(e) if e.starts_with("refused") => {
                    refused += 1;
                    nervedeck_sdk::stream_deck::logger().warn(format!("realtime: {e}"));
                }
                Err(_) | Ok(()) => refused = 0,
            }
        } else if CONNECTING.load(Ordering::SeqCst) {
            refused = 0;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// Ask the app for a token: the user clicks Allow in its dialog.
fn connect() -> Result {
    let conn = Conn { host: ytmd::host_or_default(&plugin_kit::global("host")), port: ytmd::port_or_default(&plugin_kit::global("port")), token: String::new() };
    let code = conn.request_code(env!("CARGO_PKG_VERSION"))?;
    status(&format!("Click Allow in YouTube Music Desktop (code {code})."));
    let token = conn.request_token(&code).map_err(|e| match e.message() {
        ytmd::NOT_RUNNING => Error::msg("No answer: click Allow in its dialog within 30 seconds, then press Connect again"),
        _ => e,
    })?;
    let conn = Conn { token, ..conn };
    conn.get("state")?;
    nervedeck_sdk::secrets::set("YTMD_TOKEN", &conn.token)?;
    Ok(())
}

/// Away from the event thread: it waits for the user.
fn start_connect() {
    if CONNECTING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        match connect() {
            Ok(()) => {
                status("Connected");
                plugin_kit::refresh();
            }
            Err(e) => status(e.message()),
        }
        CONNECTING.store(false, Ordering::SeqCst);
    });
}

/// Album art as a data URI (what a key takes). The last few are cached.
static ART: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());

fn art(url: &str) -> Option<String> {
    if let Some((_, hit)) = ART.lock().unwrap().iter().find(|(u, _)| u == url) {
        return hit.clone();
    }
    let uri = (|| {
        let resp = ureq::get(url).timeout(Duration::from_secs(5)).call().ok()?;
        let mime = resp.content_type().to_string();
        let mut bytes = vec![];
        std::io::Read::read_to_end(&mut resp.into_reader().take(512 * 1024), &mut bytes).ok()?;
        Some(format!("data:{};base64,{}", if mime.starts_with("image/") { mime } else { "image/jpeg".into() }, base64::engine::general_purpose::STANDARD.encode(bytes)))
    })();
    let mut cache = ART.lock().unwrap();
    if cache.len() >= 8 {
        cache.remove(0);
    }
    cache.push((url.to_string(), uri.clone()));
    uri
}

fn number(settings: &Value, key: &str) -> Option<f64> {
    settings[key].as_f64().or_else(|| settings[key].as_str()?.trim().parse().ok())
}

fn simple(cmd: &'static str) -> Act {
    Act::default().press(move |_| command(cmd, None))
}

fn playlists() -> Result<Vec<(String, String)>> {
    let list = Conn::saved()?.get("playlists")?;
    Ok(list.as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_str()?.to_string(), p["title"].as_str().unwrap_or("").to_string()))).collect())
}

fn now_playing(settings: &Value) -> Result<Show> {
    let s = state()?;
    let title = ytmd::title(&s);
    if title.is_empty() {
        return Ok(Show::title("Nothing playing"));
    }
    let image = ytmd::thumbnail(&s).filter(|_| settings["art"].as_bool().unwrap_or(true)).and_then(|u| art(&u));
    Ok(Show { image, ..Show::title(format!("{title}\n{}", ytmd::author(&s))) })
}

fn main() -> Result {
    std::thread::spawn(run_feed);
    Plugin::new("com.nervedeck.ytmusic", include_str!("../defaults.json"))
        .action("play-pause", simple("playPause").show(POLL, |_| Ok(Show::state(ytmd::playing(&state()?)))))
        .action("next", simple("next"))
        .action("previous", simple("previous"))
        .action("now-playing", simple("playPause").show(POLL, now_playing))
        .action("like", simple("toggleLike").show(POLL, |_| Ok(Show::state(ytmd::like_status(&state()?) == 2))))
        .action("dislike", simple("toggleDislike").show(POLL, |_| Ok(Show::state(ytmd::like_status(&state()?) == 0))))
        .action(
            "volume-dial",
            Act::default()
                .turn(|s, ticks| {
                    let step = number(s, "step").filter(|v| *v > 0.0).unwrap_or(5.0);
                    let target = (ytmd::volume(&state()?) + step * ticks as f64).round().clamp(0.0, 100.0);
                    command("setVolume", Some(json!(target as i64)))
                })
                .show(POLL, |_| Ok(Show::percent(ytmd::volume(&state()?).round()))),
        )
        .action(
            "mute",
            Act::default()
                .press(|_| {
                    let mute = !MUTED.load(Ordering::Relaxed);
                    command(if mute { "mute" } else { "unmute" }, None)?;
                    MUTED.store(mute, Ordering::Relaxed);
                    Ok(())
                })
                .show(POLL, |_| Ok(Show::state(MUTED.load(Ordering::Relaxed)))),
        )
        .action("shuffle", simple("shuffle"))
        .action(
            "repeat",
            Act::default()
                .press(|_| command("repeatMode", Some(json!((ytmd::repeat_mode(&state()?).max(0) + 1) % 3))))
                // The states are the modes: off, all, one.
                .show(POLL, |_| Ok(Show::state(ytmd::repeat_mode(&state()?).clamp(0, 2) as u32))),
        )
        .action(
            "seek",
            Act::default().press(|s| {
                let by = number(s, "seconds").unwrap_or(10.0);
                let now = state()?;
                let at = now["player"]["videoProgress"].as_f64().unwrap_or(0.0);
                let length = now["video"]["durationSeconds"].as_f64().unwrap_or(0.0);
                if length <= 0.0 {
                    return Err(Error::msg("Nothing playing"));
                }
                command("seekTo", Some(json!((at + by).clamp(0.0, length).round() as i64)))
            }),
        )
        .action(
            "play-playlist",
            Act::default().press(|s| match s["playlist"].as_str().filter(|id| !id.is_empty()) {
                Some(id) => command("changeVideo", Some(json!({"videoId": null, "playlistId": id}))),
                None => Err(Error::msg("Choose a playlist")),
            }),
        )
        .list("playlists", |_| playlists())
        .message(|m| match m["event"].as_str() {
            Some("connect") => start_connect(),
            Some("status") => status(if Conn::saved().is_ok() { "Connected" } else { "Not connected yet" }),
            _ => {}
        })
        .run()
}
