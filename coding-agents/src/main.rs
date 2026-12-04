//! Coding Agents: what Claude Code and Codex sessions are doing (working, waiting for approval, your
//! turn) on keys, approve or deny Claude Code's permission requests from the deck, and their plan
//! limits (5 h / weekly) on keys.
//!
//! The agents report through their own hook interfaces: Claude Code hooks and Codex's `notify`
//! program both run this binary in hook mode (`hook.rs`), which records each session in the data
//! folder (`store.rs`). **Connect** on the settings page adds those entries to the agents' configs
//! (`install.rs`).

mod codex;
mod hook;
mod install;
mod limits;
mod store;

use base64::Engine;
use nervedeck_sdk::stream_deck::{self, actions, ui};
use limits::Provider;
use plugin_kit::{context, json, Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use store::{Session, Status};

const UUID: &str = "com.nervedeck.coding-agents";

const LIVE: Duration = Duration::from_millis(700);
/// "Your turn" stops counting as needing you after this long.
const DONE_FRESH_MS: u64 = 60 * 60 * 1000;
/// A turn not heard from in this long is shown as idle (the agent was closed mid-turn).
const STALE_MS: u64 = 30 * 60 * 1000;

fn data() -> PathBuf {
    nervedeck_sdk::data_dir()
}

// ── The current picture ───────────────────────────────────────────────────────

static SNAPSHOT: Mutex<Option<(Instant, Vec<Session>)>> = Mutex::new(None);

/// A tick box of the connection settings; ticked until someone unticks it.
fn wants(name: &str) -> bool {
    plugin_kit::global(name) != "false"
}

/// Every known session, what needs you first, newest first; read at most every 400 ms.
fn sessions() -> Vec<Session> {
    let mut guard = SNAPSHOT.lock().unwrap();
    if let Some((at, s)) = guard.as_ref() {
        if at.elapsed() < Duration::from_millis(400) {
            return s.clone();
        }
    }
    let now = store::now_ms();
    let mut all = store::load_sessions(&data());
    if wants("codex") {
        codex::merge(&mut all, codex::active());
    }
    for s in &mut all {
        let age = now.saturating_sub(s.updated);
        if (s.status == Status::Working && age > STALE_MS)
            || (s.status == Status::Done && age > DONE_FRESH_MS)
        {
            s.status = Status::Idle;
        }
    }
    all.retain(|s| wants(&s.agent));
    all.sort_by(|a, b| {
        a.status
            .rank()
            .cmp(&b.status.rank())
            .then(b.updated.cmp(&a.updated))
    });
    *guard = Some((Instant::now(), all.clone()));
    all
}

fn forget_snapshot() {
    *SNAPSHOT.lock().unwrap() = None;
}

fn of_agent(all: Vec<Session>, agent: &str) -> Vec<Session> {
    all.into_iter()
        .filter(|s| agent.is_empty() || agent == "all" || s.agent == agent)
        .collect()
}

/// " · 3m" once a status has lasted a minute (seconds would redraw the key every second).
fn ago(ms: u64) -> String {
    let secs = store::now_ms().saturating_sub(ms) / 1000;
    match secs {
        0..=59 => String::new(),
        60..=3599 => format!(" · {}m", secs / 60),
        _ => format!(" · {}h", secs / 3600),
    }
}

fn session_show(s: &Session, show_agent: bool) -> Show {
    let head = if show_agent { format!("{} {}", store::agent_name(&s.agent), s.name()) } else { s.name() };
    let head: String = head.chars().take(16).collect();
    let tail = match s.status {
        Status::Working | Status::Approval | Status::Input | Status::Done => format!("{}{}", s.status.label(), ago(s.since)),
        Status::Idle => s.status.label().to_string(),
    };
    Show { image: Some(key_image(s.status.icon())), ..Show::title(format!("{head}\n{tail}")) }
}

fn key_image(name: &str) -> String {
    format!("icons/keys/{name}")
}

fn agent_of(s: &Value) -> &str {
    s["agent"].as_str().unwrap_or("all")
}

// ── Agent Status: one key that steps through the sessions ─────────────────────

/// Which session (by agent and id) each status key shows after a press.
static PICKED: Mutex<Option<HashMap<String, (String, String)>>> = Mutex::new(None);

fn status_show(s: &Value) -> Result<Show> {
    let list = of_agent(sessions(), agent_of(s));
    let Some(first) = list.first() else {
        return Ok(Show { image: Some(key_image("bot")), ..Show::title("No sessions") });
    };
    let picked = PICKED.lock().unwrap().get_or_insert_with(HashMap::new).get(context(s)).cloned();
    // A session that needs you always wins; otherwise the one picked by pressing.
    let shown = match picked {
        Some((agent, id)) if !first.status.needs_you() => list.iter().find(|x| x.agent == agent && x.id == id).unwrap_or(first),
        _ => first,
    };
    let mut show = session_show(shown, s["show_agent"] == true || s["show_agent"] == "true");
    if list.len() > 1 {
        let at = list.iter().position(|x| x.agent == shown.agent && x.id == shown.id).unwrap_or(0) + 1;
        show.title = show.title.map(|t| format!("{t} ({at}/{})", list.len()));
    }
    Ok(show)
}

fn press_status(s: &Value) -> Result {
    let list = of_agent(sessions(), agent_of(s));
    if list.is_empty() {
        return Ok(());
    }
    let mut guard = PICKED.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    let current = map.get(context(s)).and_then(|(a, i)| list.iter().position(|x| &x.agent == a && &x.id == i));
    let next = &list[current.map_or(1, |c| c + 1) % list.len()];
    // Looking at a finished session is seeing it: it stops asking for attention.
    acknowledge(next);
    map.insert(context(s).to_string(), (next.agent.clone(), next.id.clone()));
    Ok(())
}

/// "Your turn" → idle once the user has seen it.
fn acknowledge(s: &Session) {
    if s.status == Status::Done {
        let _ = store::update_session(&data(), &s.agent, &s.id, |x| x.set_status(Status::Idle));
        forget_snapshot();
    }
}

fn attention() -> Act {
    Act::default()
        .press(|s| {
            // Mark every finished session as seen.
            for session in of_agent(sessions(), agent_of(s)) {
                acknowledge(&session);
            }
            Ok(())
        })
        .show(LIVE, |s| {
            let list = of_agent(sessions(), agent_of(s));
            let need: Vec<&Session> = list.iter().filter(|x| x.status.needs_you()).collect();
            let working = list.iter().filter(|x| x.status == Status::Working).count();
            let (title, icon) = match need.first() {
                Some(first) => (format!("{} need{} you\n{}", need.len(), if need.len() == 1 { "s" } else { "" }, first.name()), "bell-ring"),
                None if working > 0 => (format!("{working} working"), "loader-circle"),
                None => ("All quiet".to_string(), "bell"),
            };
            Ok(Show { image: Some(key_image(icon)), ..Show::title(title) })
        })
}

// ── Approvals ─────────────────────────────────────────────────────────────────

fn answer_show(allow: bool) -> Show {
    let pending = store::pending(&data());
    let verb = if allow { "Approve" } else { "Deny" };
    match pending.first() {
        Some(p) => {
            let more = if pending.len() > 1 { format!(" (+{})", pending.len() - 1) } else { String::new() };
            let short: String = p.summary().chars().take(24).collect();
            Show::title(format!("{verb}{more}\n{short}"))
        }
        None => Show::title(format!("{verb}\nNone waiting")),
    }
}

fn press_answer(allow: bool) -> Result {
    let d = data();
    let Some(p) = store::pending(&d).into_iter().next() else {
        return Err(Error::msg(if setup_done(&d) { "No request is waiting for an answer" } else { "Press Connect in this key's settings to connect Claude Code" }));
    };
    store::answer(&d, &p.id, allow).map_err(|e| Error::msg(e.to_string()))?;
    stream_deck::logger().info(format!("{} {}", if allow { "approved" } else { "denied" }, p.summary()));
    forget_snapshot();
    Ok(())
}

fn answering(allow: bool) -> Act {
    Act::default().press(move |_| press_answer(allow)).show(LIVE, move |_| Ok(answer_show(allow)))
}

fn setup_done(d: &Path) -> bool {
    install::hook_path(d).exists()
}

// ── Connecting the agents ─────────────────────────────────────────────────────

/// Tell the settings page (and the log) how connecting goes.
fn tell_page(text: &str) {
    stream_deck::logger().info(text);
    ui::send_to_property_inspector(json!({"event": "status", "text": text}));
}

/// Connect the ticked agents and disconnect the others.
fn connect() -> Result<String> {
    let (claude, codex, limits) = (wants("claude"), wants("codex"), wants("limits"));
    let wait: u64 = Some(plugin_kit::global("approval_wait")).and_then(|w| w.parse().ok()).unwrap_or(30);
    let data = data();
    let exe = std::env::current_exe().map_err(|e| Error::msg(e.to_string()))?;
    install::refresh_hook_binary(&exe, &data).map_err(|e| Error::msg(format!("Couldn't copy the hook program into {}: {e}", data.display())))?;
    std::fs::write(data.join("approval-wait"), wait.to_string()).map_err(|e| Error::msg(e.to_string()))?;
    let said = |on: bool, changed: bool| if !on { "disconnected" } else if changed { "connected" } else { "already connected" };
    let changed = install::setup_claude(&data, wait, claude, limits).map_err(Error::msg)?;
    let mut done = vec![format!("Claude Code {}", said(claude, changed))];
    let changed = install::setup_codex(&data, codex).map_err(Error::msg)?;
    done.push(format!("Codex {}", said(codex, changed)));
    forget_snapshot();
    Ok(done.join(", "))
}

// ── Background: heartbeat for the hooks ───────────────────────────────────────

fn placed(name: &str) -> bool {
    let id = format!("{UUID}.{name}");
    actions::all().iter().any(|a| a.manifest_id() == id)
}

fn touch(path: &Path) {
    let _ = std::fs::write(path, store::now_ms().to_string());
}

/// Tell the hooks the plugin runs and whether a key can answer requests; keep the hook binary in
/// step with this version of the plugin; prune old files.
fn heartbeat() {
    let d = data();
    if setup_done(&d) {
        if let Ok(exe) = std::env::current_exe() {
            match install::refresh_hook_binary(&exe, &d) {
                Ok(true) => stream_deck::logger().info("updated the hook program"),
                Ok(false) => {}
                Err(e) => stream_deck::logger().warn(format!("couldn't update the hook program: {e}")),
            }
        }
    }
    let mut last_prune = Instant::now() - Duration::from_secs(3600);
    loop {
        touch(&store::alive_path(&d));
        if ["approve", "deny"].iter().any(|a| placed(a)) {
            touch(&store::approvals_flag(&d));
        } else {
            let _ = std::fs::remove_file(store::approvals_flag(&d));
        }
        if last_prune.elapsed() > Duration::from_secs(600) {
            store::prune(&d);
            last_prune = Instant::now();
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

// ── Plan limits ───────────────────────────────────────────────────────────────

/// Keys only read the files `limits::poll` keeps; the network is never touched from a key.
const LIMITS_LIVE: Duration = Duration::from_secs(5);

fn svg_uri(svg: String) -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg)
    )
}

/// Ring gauge in the provider's colour; red once nearly used up.
fn gauge(pct: f64, color: &str) -> String {
    let p = pct.clamp(0.0, 100.0).round();
    let color = if p >= 90.0 { "#ef4444" } else { color };
    let circ = 2.0 * std::f64::consts::PI * 40.0;
    svg_uri(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="none" stroke="{color}" stroke-opacity="0.25" stroke-width="10"/><circle cx="50" cy="50" r="40" fill="none" stroke="{color}" stroke-width="10" stroke-linecap="round" stroke-dasharray="{:.1} {circ:.1}" transform="rotate(-90 50 50)"/><text x="50" y="61" text-anchor="middle" font-family="Segoe UI, sans-serif" font-size="30" font-weight="600" fill="#888888">{p:.0}</text></svg>"##,
        circ * p / 100.0
    ))
}

/// The key's whole title and gauge: the window's use and when it resets, or why there is none.
fn limits_show(p: Provider, window: &str) -> Show {
    let color = match p {
        Provider::Claude => "#D97757",
        Provider::Codex => "#6C7BFF",
    };
    let name = match p {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
    };
    let d = data();
    let snap = limits::read(&d, p);
    let now = store::now_ms();
    let (title, image) = match snap.wins.get(window) {
        Some(w) => {
            let w = w.at(now);
            let reset = w.resets_at.map(|t| format!("\n{}", limits::left(t))).unwrap_or_default();
            let window_name = if w.name().is_empty() { window.to_string() } else { w.name() };
            (format!("{window_name} {:.0}%{reset}", w.used), gauge(w.used, color))
        }
        None if !snap.wins.is_empty() => ("Not on\nthis plan".to_string(), key_image("circle-off")),
        None => (format!("{name}\n{}", limits::why_short(&d, p)), key_image("circle-alert")),
    };
    Show { image: Some(image), ..Show::title(title) }
}

fn window_of(given: &str, windows: &[(&str, &str)]) -> String {
    if given.is_empty() {
        windows[0].0
    } else {
        given
    }
    .to_string()
}

/// Press: look again now, within the minimum gap and any back-off.
fn limits_key(p: Provider, first: &'static str) -> Act {
    let window = move |s: &Value| window_of(s["window"].as_str().unwrap_or(""), &[(first, "")]);
    Act::default()
        .press(move |_| {
            limits::request_refresh(p);
            Ok(())
        })
        .show(LIMITS_LIVE, move |s| Ok(limits_show(p, &window(s))))
}

/// Keeps the limits files current for the providers that have a key placed, one provider at a
/// time on this thread so a slow endpoint never holds up the keys or the hooks' heartbeat.
fn limits_loop() {
    let d = data();
    loop {
        for (p, name) in [(Provider::Claude, "claude-limits"), (Provider::Codex, "codex-limits")] {
            if placed(name) {
                limits::poll(&d, p);
            }
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

fn main() -> Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("hook") {
        hook::run(&args[1..]);
    }
    std::thread::spawn(|| {
        // The data folder is named after the plugin, which the app tells on connecting.
        while stream_deck::info().is_err() {
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::spawn(limits_loop);
        heartbeat();
    });
    let done = Plugin::new(UUID, include_str!("../defaults.json"))
        .action("status", Act::default().press(press_status).show(LIVE, status_show))
        .action("attention", attention())
        .action("claude-limits", limits_key(Provider::Claude, "5h"))
        .action("codex-limits", limits_key(Provider::Codex, "primary"))
        .action("approve", answering(true))
        .action("deny", answering(false))
        .message(|m| match m["event"].as_str() {
            Some("connect") => {
                std::thread::spawn(|| match connect() {
                    Ok(done) => tell_page(&done),
                    Err(e) => tell_page(e.message()),
                });
            }
            Some("status") => tell_page(if setup_done(&data()) { "Connected. Press Connect again after changing these." } else { "Not connected yet" }),
            _ => {}
        })
        .run();
    // A hook waiting for a key hands the request back to the terminal at once.
    let _ = std::fs::remove_file(store::approvals_flag(&data()));
    let _ = std::fs::remove_file(store::alive_path(&data()));
    done
}
