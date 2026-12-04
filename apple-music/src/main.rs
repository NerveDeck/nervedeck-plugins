//! Apple Music: playback, shuffle, repeat, favorites, volume, playlists and what is playing, through
//! Music.app's own AppleScript dictionary. macOS only: Music is.
//!
//! Scripts run through `osascript`. Only Play / Pause and Play Playlist open Music; every other
//! script first checks that Music is running. macOS asks once for the Automation permission.

mod script;

use base64::Engine as _;
use nervedeck_sdk::stream_deck;
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use script::{Status, NOT_RUNNING};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(2);
/// Keys polling together share one read.
const FRESH: Duration = Duration::from_millis(900);
const ART_PX: u32 = 144;

fn osascript(src: &str) -> Result<String> {
    let out = std::process::Command::new("osascript").args(["-e", src]).output().map_err(|e| Error::msg(format!("osascript failed: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        stream_deck::logger().warn(format!("Music: {}", err.trim()));
        return Err(Error::msg(script::clean_error(&err)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
}

/// Runs `body` in Music only when it already runs.
fn tell(body: &str) -> Result<String> {
    let out = osascript(&script::guarded(body))?;
    if out == NOT_RUNNING {
        return Err(Error::msg("Music isn't open"));
    }
    invalidate();
    Ok(out)
}

/// Runs `body` in Music, opening it first when needed (play actions only).
fn tell_launching(body: &str) -> Result<String> {
    let out = osascript(&script::launching(body))?;
    invalidate();
    Ok(out)
}

static CACHE: Mutex<Option<(Instant, Option<Status>)>> = Mutex::new(None);

fn invalidate() {
    *CACHE.lock().unwrap() = None;
}

/// Music's state; `None` when Music isn't open.
fn status() -> Result<Option<Status>> {
    if let Some((at, s)) = CACHE.lock().unwrap().as_ref() {
        if at.elapsed() < FRESH {
            return Ok(s.clone());
        }
    }
    let out = osascript(&script::guarded(script::STATUS))?;
    let s = (out != NOT_RUNNING).then(|| script::parse_status(&out));
    *CACHE.lock().unwrap() = Some((Instant::now(), s.clone()));
    Ok(s)
}

/// Artwork as a small JPEG data URI, read once per track.
static ART: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);

fn artwork(s: &Status) -> Option<String> {
    if s.track_id.is_empty() {
        return None;
    }
    if let Some((id, uri)) = ART.lock().unwrap().as_ref() {
        if *id == s.track_id {
            return uri.clone();
        }
    }
    let path = nervedeck_sdk::data_dir().join("artwork.img");
    let _ = std::fs::create_dir_all(nervedeck_sdk::data_dir());
    let uri = match osascript(&script::save_artwork(&path.to_string_lossy())) {
        Ok(r) if r == "ok" => std::fs::read(&path).ok().and_then(|b| shrink(&b)),
        _ => None,
    };
    let _ = std::fs::remove_file(&path);
    *ART.lock().unwrap() = Some((s.track_id.clone(), uri.clone()));
    uri
}

fn shrink(bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(bytes).ok()?;
    let small = img.thumbnail(ART_PX, ART_PX).to_rgb8();
    let mut out = std::io::Cursor::new(vec![]);
    small.write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out.into_inner())))
}

/// On unless the settings page switched it off.
fn on(s: &Value, key: &str) -> bool {
    s[key] != false && s[key] != "false"
}

fn play_pause() -> Result {
    // Opens Music when it's closed: playing is the one thing worth launching it for.
    tell_launching("playpause").map(|_| ())
}

fn now_playing() -> Act {
    Act::default().press(|s| if on(s, "press") { play_pause() } else { Ok(()) }).show(POLL, |s| {
        let Some(m) = status()? else { return Ok(Show::title("Music closed")) };
        if m.state == "stopped" {
            return Ok(Show::title("Nothing playing"));
        }
        let image = if on(s, "artwork") { artwork(&m) } else { None };
        Ok(Show { image, ..Show::title(script::track_label(&m)) })
    })
}

fn repeat() -> Act {
    const MODES: [&str; 3] = ["off", "all", "one"];
    Act::default()
        .press(|_| {
            let next = script::next_repeat(&tell("return song repeat as string")?);
            tell(&format!("set song repeat to {next}")).map(|_| ())
        })
        .show(POLL, |_| {
            let mode = status()?.map(|m| m.repeat).unwrap_or_default();
            Ok(Show::state(MODES.iter().position(|m| *m == mode).unwrap_or(0) as u32))
        })
}

fn flag(press: &'static str, read: fn(&Status) -> bool) -> Act {
    Act::default().press(move |_| tell(press).map(|_| ())).show(POLL, move |_| Ok(Show::state(status()?.is_some_and(|m| read(&m)))))
}

fn volume_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let now: f64 = tell("return sound volume as string")?.replace(',', ".").parse().unwrap_or(0.0);
            let step = s["step"].as_f64().or_else(|| s["step"].as_str()?.trim().parse().ok()).filter(|v| *v > 0.0).unwrap_or(5.0);
            let target = (now + step * ticks as f64).clamp(0.0, 100.0).round();
            tell(&format!("set sound volume to {target}")).map(|_| ())
        })
        .show(POLL, |_| Ok(Show::percent(status()?.map_or(0.0, |m| m.volume).round())))
}

fn play_playlist(s: &Value) -> Result {
    let name = s["playlist"].as_str().unwrap_or("");
    if name.trim().is_empty() {
        return Err(Error::msg("Choose a playlist"));
    }
    let lit = script::literal(name);
    let shuffle = if s["shuffle"] == true || s["shuffle"] == "true" { "set shuffle enabled to true\n" } else { "" };
    tell_launching(&format!("if not (exists playlist {lit}) then error \"No playlist named \" & {lit}\n{shuffle}play playlist {lit}")).map(|_| ())
}

fn main() -> Result {
    if !cfg!(target_os = "macos") {
        return Err(Error::msg("apple-music only runs on macOS"));
    }
    Plugin::new("com.nervedeck.apple-music", include_str!("../defaults.json"))
        .action("now-playing", now_playing())
        .action("play-pause", Act::default().press(|_| play_pause()).show(POLL, |_| Ok(Show::state(status()?.is_some_and(|m| m.playing())))))
        .action("next", Act::default().press(|_| tell("next track").map(|_| ())))
        .action("previous", Act::default().press(|_| tell("previous track").map(|_| ())))
        .action("shuffle", flag("set shuffle enabled to not shuffle enabled", |m| m.shuffle))
        .action("repeat", repeat())
        .action("favorite", flag(script::TOGGLE_FAVORITE, |m| m.favorite))
        .action("volume-dial", volume_dial())
        .action("play-playlist", Act::default().press(play_playlist))
        .list("playlists", |_| Ok(script::parse_playlists(&tell(script::PLAYLISTS)?).into_iter().map(|p| (p.clone(), p)).collect()))
        .run()
}
