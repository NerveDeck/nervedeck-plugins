//! Now Playing: what any media player is playing (title, artist, cover) and play/pause, next,
//! previous and seeking, through the OS's own media sessions.

mod media;

use base64::Engine as _;
use media::{Cmd, Session};
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(2);
const AUTO: &str = "__auto__";
/// Cover size sent to the app: sharp on a phone tile spanning 2×2 cells (~170 dp at 3× density
/// would want ~500 px; 384 px is close and keeps a cover at ~30–50 KB). Sent once per track: the
/// SDK only re-sends a changed visual, and the host's per-tile cache keeps other tiles' updates
/// (Position every 2 s) from carrying it.
const ART_PX: u32 = 384;
/// JPEG quality of the cover (the encoder's default, 75, smears gradients on a big tile).
const ART_QUALITY: u8 = 85;

/// Session for an action: the chosen player, or with "Whatever is playing" the playing one (else
/// the system's current one).
fn session(s: &Value) -> Result<Session> {
    let pick = s["player"].as_str().unwrap_or(AUTO);
    let list = media::sessions()?;
    if pick.is_empty() || pick == AUTO {
        return list.into_iter().next().ok_or_else(|| Error::msg("Nothing is playing"));
    }
    list.into_iter().find(|s| s.id == pick).ok_or_else(|| Error::msg("That player is closed"))
}

fn track_label(s: &Session) -> String {
    match (s.title.is_empty(), s.artist.is_empty()) {
        (true, _) => nervedeck_sdk::fit(&s.app, 14),
        (false, true) => nervedeck_sdk::fit(&s.title, 14),
        (false, false) => format!("{}\n{}", nervedeck_sdk::fit(&s.title, 14), nervedeck_sdk::fit(&s.artist, 14)),
    }
}

/// Cover art as a small JPEG data URI, cached per track (a track's cover is fetched once).
static ART: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

fn art_bytes(s: &Session) -> Option<Vec<u8>> {
    match s.art_url.as_deref() {
        Some(u) if u.starts_with("file://") => {
            let path = u.trim_start_matches("file://");
            std::fs::read(percent_decode(path)).ok()
        }
        Some(u) if u.starts_with("http://") || u.starts_with("https://") => {
            let r = ureq::get(u).timeout(Duration::from_secs(4)).call().ok()?;
            let mut buf = vec![];
            r.into_reader().take(8_000_000).read_to_end(&mut buf).ok()?;
            Some(buf)
        }
        Some(u) if u.starts_with("data:") => base64::engine::general_purpose::STANDARD.decode(u.split_once(',')?.1).ok(),
        _ => media::art(s),
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn shrink(bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(bytes).ok()?;
    // Lanczos keeps lettering on covers crisp; a cover already small enough is never scaled up.
    let small = if img.width() > ART_PX || img.height() > ART_PX {
        img.resize(ART_PX, ART_PX, image::imageops::FilterType::Lanczos3)
    } else {
        img
    }
    .to_rgb8();
    let mut out = std::io::Cursor::new(vec![]);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, ART_QUALITY).encode_image(&small).ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out.into_inner())))
}

fn art(s: &Session) -> Option<String> {
    let key = format!("{}\u{1}{}\u{1}{}\u{1}{}", s.id, s.title, s.artist, s.art_url.as_deref().unwrap_or(""));
    if let Some(hit) = ART.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
        return hit.clone();
    }
    let uri = art_bytes(s).and_then(|b| shrink(&b));
    let mut g = ART.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 32 {
        m.clear();
    }
    m.insert(key, uri.clone());
    uri
}

/// "3:07", "1:02:03".
fn clock(secs: f64) -> String {
    let t = secs.max(0.0) as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

fn control(s: &Value, cmd: Cmd) -> Result {
    media::control(&session(s)?.id, cmd)
}

/// On unless the settings page switched it off.
fn on(s: &Value, key: &str) -> bool {
    s[key] != false && s[key] != "false"
}

fn now_playing() -> Act {
    Act::default()
        .press(|s| if on(s, "press") { control(s, Cmd::PlayPause) } else { Ok(()) })
        .show(POLL, |s| {
            let Ok(playing) = session(s) else { return Ok(Show::title("Nothing playing")) };
            // A cover when there is one to show; otherwise the key's own picture.
            let image = if on(s, "cover") { art(&playing) } else { None };
            Ok(Show { image, ..Show::title(track_label(&playing)) })
        })
}

fn seek(s: &Value, ticks: i64) -> Result {
    let playing = session(s)?;
    let at = playing.position.ok_or_else(|| Error::msg(format!("{} doesn't report the position", playing.app)))?;
    let step = s["step"].as_f64().or_else(|| s["step"].as_str()?.trim().parse().ok()).filter(|v| *v > 0.0).unwrap_or(5.0);
    let target = (at + step * ticks as f64).clamp(0.0, playing.length.unwrap_or(f64::MAX));
    media::control(&playing.id, Cmd::Seek(target - at))
}

fn position_dial() -> Act {
    Act::default().press(|s| control(s, Cmd::PlayPause)).turn(seek).show(POLL, |s| {
        let empty = Show { level: Some(0.0), ..Show::value("") };
        let Ok(playing) = session(s) else { return Ok(empty) };
        Ok(match (playing.position, playing.length) {
            (Some(p), Some(l)) => Show { level: Some((p / l * 100.0).clamp(0.0, 100.0).round()), ..Show::value(clock(p)) },
            _ => empty,
        })
    })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.now-playing", include_str!("../defaults.json"))
        .action("now-playing", now_playing())
        .action("play-pause", Act::default().press(|s| control(s, Cmd::PlayPause)).show(POLL, |s| Ok(Show::state(session(s).is_ok_and(|p| p.playing)))))
        .action("next", Act::default().press(|s| control(s, Cmd::Next)))
        .action("previous", Act::default().press(|s| control(s, Cmd::Previous)))
        .action("position-dial", position_dial())
        .list("players", |_| {
            let mut list = vec![(AUTO.to_string(), "Whatever is playing".to_string())];
            list.extend(media::sessions()?.into_iter().map(|s| (s.id, s.app)));
            Ok(list)
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_paths() {
        let s = Session { id: "x".into(), app: "VLC".into(), title: "Song".into(), artist: "Band".into(), playing: true, ..Default::default() };
        assert_eq!(clock(187.4), "3:07");
        assert_eq!(clock(3723.0), "1:02:03");
        assert_eq!(track_label(&s), "Song\nBand");
        assert_eq!(track_label(&Session { title: String::new(), ..s.clone() }), "VLC");
        assert_eq!(percent_decode("/home/a%20b/c%C3%A9.jpg"), "/home/a b/cé.jpg");
        assert_eq!(percent_decode("/x%2"), "/x%2");
    }

    #[test]
    fn covers_shrink() {
        let img = image::RgbImage::from_pixel(600, 400, image::Rgb([200, 30, 30]));
        let mut png = std::io::Cursor::new(vec![]);
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let uri = shrink(&png.into_inner()).unwrap();
        assert!(uri.starts_with("data:image/jpeg;base64,"));
        assert!(uri.len() < 60_000);
        let jpeg = base64::engine::general_purpose::STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        let out = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((out.width(), out.height()), (ART_PX, 256)); // aspect kept

        // A small cover stays its own size.
        let tiny = image::RgbImage::from_pixel(100, 100, image::Rgb([0, 0, 0]));
        let mut png = std::io::Cursor::new(vec![]);
        tiny.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let uri = shrink(&png.into_inner()).unwrap();
        let jpeg = base64::engine::general_purpose::STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 100);
    }
}
