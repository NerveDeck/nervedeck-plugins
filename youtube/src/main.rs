//! YouTube: live viewers, channel stats and the Studio live dashboard, through the YouTube Data API
//! with a read-only Google sign-in.
//!
//! Chat messages, ads and going live are not offered: they need write access, which is not asked
//! for, for privacy.

mod yt;

use nervedeck_sdk::oauth::encode;
use nervedeck_sdk::stream_deck::system::open_url;
use plugin_kit::{status, Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Desktop clients may use any loopback port.
const REDIRECT_PORT: u16 = 47812;
const SCOPE: &str = "https://www.googleapis.com/auth/youtube.readonly";

static SIGNING_IN: AtomicBool = AtomicBool::new(false);

/// Google sign-in through the browser (PKCE on a loopback port); answers the channel's name.
fn sign_in() -> Result<String> {
    if yt::client_id().is_empty() || yt::token_url().is_empty() {
        return Err(Error::msg("This build has no Google app for YouTube: enter your own app's client ID and secret"));
    }
    // offline + consent: Google returns a refresh token only when asked for it this way.
    yt::auth().authorize_pkce(AUTH_URL, SCOPE, REDIRECT_PORT, &[("access_type", "offline"), ("prompt", "consent")])?;
    let ch = yt::get("/channels?part=snippet&mine=true")?;
    ch["items"][0]["snippet"]["title"].as_str().map(String::from).ok_or_else(|| Error::msg("This Google account has no YouTube channel"))
}

/// Away from the event thread: it waits for the browser.
fn start_sign_in() {
    if SIGNING_IN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        status("Waiting for your browser…");
        match sign_in() {
            Ok(channel) => {
                STATS.lock().unwrap().take();
                status(&format!("Signed in to {channel}"));
                plugin_kit::refresh();
            }
            Err(e) => status(e.message()),
        }
        SIGNING_IN.store(false, Ordering::SeqCst);
    });
}

/// Each API read costs quota; a minute keeps a day of viewer polling far inside the free quota.
const VIEWERS_POLL: Duration = Duration::from_secs(60);

fn viewers_label() -> Result<String> {
    let Some(b) = yt::active_broadcast()? else { return Ok("Offline".into()) };
    let id = b["id"].as_str().unwrap_or("");
    let v = yt::get(&format!("/videos?part=liveStreamingDetails&id={id}"))?;
    // concurrentViewers is a decimal string.
    Ok(match v["items"][0]["liveStreamingDetails"]["concurrentViewers"].as_str() {
        Some(n) => format!("{n}\nwatching"),
        None => "Live".into(),
    })
}

/// Channel statistics move slowly (YouTube rounds subscriber counts to three digits): one read
/// per channel every 10 minutes is ~144 quota units a day, shared by every key on that channel.
const STATS_POLL: Duration = Duration::from_secs(600);
static STATS: Mutex<Option<HashMap<String, (Instant, Value)>>> = Mutex::new(None);

/// The `channels` query for what the user typed: a handle (`@name`, with or without the @), a
/// channel id (`UC…`), a channel URL, or nothing for their own channel.
fn channel_query(input: &str) -> String {
    let t = input.trim().trim_end_matches('/');
    let t = t.split(['?', '#']).next().unwrap_or(t);
    let t = t.rsplit_once("youtube.com/").map_or(t, |(_, rest)| rest);
    if t.is_empty() {
        return "mine=true".into();
    }
    if let Some(id) = t.strip_prefix("channel/") {
        return format!("id={}", encode(id.split('/').next().unwrap_or(id)));
    }
    if let Some(name) = t.strip_prefix("user/") {
        return format!("forUsername={}", encode(name.split('/').next().unwrap_or(name)));
    }
    if t.len() == 24 && t.starts_with("UC") && !t.contains(['@', '/']) {
        return format!("id={t}");
    }
    let handle = t.split('/').next().unwrap_or(t).trim_start_matches('@');
    format!("forHandle={}", encode(&format!("@{handle}")))
}

/// The channel's `items[0]` with `snippet` and `statistics`, cached for `STATS_POLL`.
fn channel(input: &str) -> Result<Value> {
    let q = channel_query(input);
    if let Some((at, v)) = STATS.lock().unwrap().get_or_insert_with(HashMap::new).get(&q) {
        if at.elapsed() < STATS_POLL - Duration::from_secs(5) {
            return Ok(v.clone());
        }
    }
    let item = yt::get(&format!("/channels?part=snippet,statistics&{q}"))?["items"][0].clone();
    if item.is_null() {
        return Err(Error::msg(format!("No YouTube channel {}", if input.trim().is_empty() { "on this account" } else { input.trim() })));
    }
    STATS.lock().unwrap().get_or_insert_with(HashMap::new).insert(q, (Instant::now(), item.clone()));
    Ok(item)
}

/// 1234 → "1,234"; 12345 → "12.3K"; 4560000 → "4.56M".
fn compact(n: u64) -> String {
    let short = |v: f64, unit: &str| {
        let s = if v < 10.0 { format!("{v:.2}") } else if v < 100.0 { format!("{v:.1}") } else { format!("{v:.0}") };
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
        format!("{s}{unit}")
    };
    match n {
        0..=9_999 => {
            let d = n.to_string();
            if d.len() > 3 { format!("{},{}", &d[..d.len() - 3], &d[d.len() - 3..]) } else { d }
        }
        10_000..=999_999 => short(n as f64 / 1e3, "K"),
        1_000_000..=999_999_999 => short(n as f64 / 1e6, "M"),
        _ => short(n as f64 / 1e9, "B"),
    }
}

fn stat_label(item: &Value, stat: &str) -> String {
    let s = &item["statistics"];
    // Counts are decimal strings.
    let n = |k: &str| s[k].as_str().and_then(|v| v.parse().ok()).unwrap_or(0u64);
    match stat {
        "views" => format!("{} views", compact(n("viewCount"))),
        "videos" => format!("{} videos", compact(n("videoCount"))),
        _ if s["hiddenSubscriberCount"] == true => "Subscribers hidden".into(),
        _ => format!("{} subscribers", compact(n("subscriberCount"))),
    }
}

fn text<'a>(settings: &'a Value, key: &str) -> &'a str {
    settings[key].as_str().unwrap_or("")
}

fn viewers() -> Show {
    Show::title(viewers_label().unwrap_or_else(|e| nervedeck_sdk::fit(e.message(), 12)))
}

fn main() -> Result {
    Plugin::new("com.nervedeck.youtube", include_str!("../defaults.json"))
        .secret("client_secret", "GOOGLE_CLIENT_SECRET")
        .action("viewers", Act::default().answer(|_| viewers_label().map(Show::title)).show(VIEWERS_POLL, |_| Ok(viewers())))
        .action(
            "channel-stats",
            Act::default()
                // Press opens the channel.
                .press(|s| {
                    let item = channel(text(s, "channel"))?;
                    open_url(&format!("https://www.youtube.com/channel/{}", item["id"].as_str().unwrap_or("")));
                    Ok(())
                })
                .show(Duration::from_secs(60), |s| {
                    Ok(Show::title(match channel(text(s, "channel")) {
                        Ok(item) => stat_label(&item, text(s, "stat")),
                        Err(e) => nervedeck_sdk::fit(e.message(), 12),
                    }))
                }),
        )
        .action(
            "dashboard",
            Act::default().press(|_| {
                let ch = yt::get("/channels?part=id&mine=true")?;
                let id = ch["items"][0]["id"].as_str().unwrap_or("");
                open_url(&format!("https://studio.youtube.com/channel/{id}/livestreaming"));
                Ok(())
            }),
        )
        .message(|m| match m["event"].as_str() {
            Some("connect") => start_sign_in(),
            Some("status") => status(if yt::auth().signed_in() { "Signed in" } else { "Not signed in" }),
            _ => {}
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn channel_input_forms() {
        assert_eq!(channel_query(""), "mine=true");
        assert_eq!(channel_query("@MrBeast"), "forHandle=%40MrBeast");
        assert_eq!(channel_query("mrbeast"), "forHandle=%40mrbeast");
        assert_eq!(channel_query("UCX6OQ3DkcsbYNE6H8uQQuVA"), "id=UCX6OQ3DkcsbYNE6H8uQQuVA");
        assert_eq!(channel_query("https://www.youtube.com/@MrBeast/videos"), "forHandle=%40MrBeast");
        assert_eq!(channel_query("https://www.youtube.com/channel/UCX6OQ3DkcsbYNE6H8uQQuVA/"), "id=UCX6OQ3DkcsbYNE6H8uQQuVA");
        assert_eq!(channel_query("youtube.com/@name?si=x"), "forHandle=%40name");
        assert_eq!(channel_query("https://youtube.com/user/oldname"), "forUsername=oldname");
    }

    #[test]
    fn counts_read_well() {
        assert_eq!(compact(0), "0");
        assert_eq!(compact(1234), "1,234");
        assert_eq!(compact(12_345), "12.3K");
        assert_eq!(compact(100_000), "100K");
        assert_eq!(compact(4_560_000), "4.56M");
        assert_eq!(compact(1_000_000), "1M");
        assert_eq!(compact(2_300_000_000), "2.3B");
        let item = json!({"statistics": {"subscriberCount": "4560000", "viewCount": "1234", "videoCount": "87", "hiddenSubscriberCount": false}});
        assert_eq!(stat_label(&item, "subscribers"), "4.56M subscribers");
        assert_eq!(stat_label(&item, "views"), "1,234 views");
        assert_eq!(stat_label(&item, "videos"), "87 videos");
        assert_eq!(stat_label(&json!({"statistics": {"hiddenSubscriberCount": true}}), "subscribers"), "Subscribers hidden");
    }
}
