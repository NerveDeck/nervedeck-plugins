//! Speed Test: download, upload and latency against Cloudflare's speed test servers, and a live
//! latency key for any host.

mod test;

use plugin_kit::{Act, Plugin, Result, Show, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use test::{short, Results};

/// The last finished test, shared by every Speed Test key.
static LAST: Mutex<Option<(Results, Instant)>> = Mutex::new(None);
/// Why the last test failed (cleared by the next success), so the key keeps showing it.
static FAILED: Mutex<Option<String>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// The key's states, as in the manifest.
const IDLE: u32 = 0;
const TESTING: u32 = 1;
const DONE: u32 = 2;
const FAIL: u32 = 3;

fn label(r: &Results, show: &str) -> String {
    match show {
        "down" => format!("↓ {}\nMb/s", short(r.down_mbps)),
        "up" => format!("↑ {}\nMb/s", short(r.up_mbps)),
        "ping" => format!("{:.0} ms", r.ping_ms),
        _ => format!("↓ {}\n↑ {}\n{:.0} ms", short(r.down_mbps), short(r.up_mbps), r.ping_ms),
    }
}

/// Run a test in the background; every Speed Test key shows "Testing…" and then the result.
fn start() {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return; // one test at a time: a second press while testing does nothing
    }
    std::thread::spawn(|| {
        let r = test::run();
        match r {
            Ok(r) => {
                *LAST.lock().unwrap() = Some((r, Instant::now()));
                *FAILED.lock().unwrap() = None;
            }
            Err(e) => *FAILED.lock().unwrap() = Some(e.message().to_string()),
        }
        RUNNING.store(false, Ordering::SeqCst);
        plugin_kit::refresh();
    });
}

fn shown(state: u32, title: impl Into<String>) -> Show {
    Show { state: Some(state), ..Show::title(title) }
}

fn speed_test(s: &Value) -> Result<Show> {
    let last = *LAST.lock().unwrap();
    let every: f64 = s["every"].as_str().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    if every > 0.0 && last.is_none_or(|(_, at)| at.elapsed() >= Duration::from_secs_f64(every * 60.0)) {
        start();
    }
    if RUNNING.load(Ordering::SeqCst) {
        return Ok(shown(TESTING, "Testing…"));
    }
    if let Some(why) = FAILED.lock().unwrap().as_deref() {
        return Ok(shown(FAIL, nervedeck_sdk::fit(why, 12)));
    }
    Ok(match last {
        Some((r, _)) => shown(DONE, label(&r, s["show"].as_str().unwrap_or("all"))),
        None => shown(IDLE, "Speed Test"),
    })
}

fn latency(s: &Value) -> Result<Show> {
    let host = s["host"].as_str().map(str::trim).filter(|h| !h.is_empty()).unwrap_or("one.one.one.one");
    Ok(match test::connect_ms(host) {
        Ok(ms) => Show::title(format!("{ms:.0} ms")),
        Err(_) => Show::title("No reply"),
    })
}

fn main() -> Result {
    let every = Duration::from_secs(5);
    Plugin::new("com.nervedeck.speedtest", include_str!("../defaults.json"))
        .action(
            "speed-test",
            Act::default()
                .press(|_| {
                    start();
                    Ok(())
                })
                .show(every, speed_test),
        )
        .action("latency", Act::default().show(every, latency))
        .run()
}
