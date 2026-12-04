//! Web Requests: call any HTTP endpoint from a key (webhooks for IFTTT, n8n, Zapier, Home
//! Assistant, a local server…), show a value from a JSON reply on a key, and switch something on and
//! off with two requests. URLs, headers and bodies take placeholders.

mod http;

use nervedeck_sdk::os::placeholders::{self, Escape};
use nervedeck_sdk::os::{expand, input_box, placeholder};
use http::{Reply, Request};
use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(15);

/// A setting's text ("" when absent).
fn inp(inputs: &Value, key: &str) -> String {
    match &inputs[key] {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

// ── Building and sending requests ─────────────────────────────────────────────

/// The token header from the connection settings, if this key picks one.
fn token_header(inputs: &Value) -> Result<Option<(String, String)>> {
    let slot: usize = match inp(inputs, "token").trim().parse() {
        Ok(n) if (1..=http::TOKEN_SLOTS).contains(&n) => n,
        _ => return Ok(None),
    };
    let Some(token) = nervedeck_sdk::secrets::get(&http::token_key(slot)) else {
        return Err(Error::msg(format!("Token {slot} is empty: save it under Connection")));
    };
    let spec = inp(inputs, "token_header");
    let spec = if spec.trim().is_empty() { "Authorization: Bearer".to_string() } else { spec };
    let (name, prefix) = spec.split_once(':').unwrap_or((spec.as_str(), ""));
    let name = name.trim();
    if name.is_empty() || name.contains(' ') {
        return Err(Error::msg("\"Send the token as\" must start with a header name, like Authorization: Bearer"));
    }
    let prefix = prefix.trim();
    Ok(Some((name.to_string(), if prefix.is_empty() { token } else { format!("{prefix} {token}") })))
}

/// The user closed an input box: stop without an error.
struct Cancelled;

fn filled(result: nervedeck_sdk::os::Result<String>) -> Result<std::result::Result<String, Cancelled>> {
    match result {
        Ok(text) => Ok(Ok(text)),
        Err(e) if input_box::is_cancelled(&e) => Ok(Err(Cancelled)),
        Err(e) => Err(Error::msg(e.to_string())),
    }
}

macro_rules! or_stop {
    ($result:expr) => {
        match filled($result)? {
            Ok(text) => text,
            Err(Cancelled) => return Ok(None),
        }
    };
}

/// Build the request `prefix` names for a key press, placeholders filled; `None` if cancelled.
fn build(inputs: &Value, prefix: &str) -> Result<Option<Request>> {
    let s = |key: &str| inp(inputs, &format!("{prefix}{key}"));
    let url = or_stop!(expand(&s("url"), Escape::Url));
    let mut headers = http::parse_headers(&or_stop!(expand(&inp(inputs, "headers"), Escape::Raw)))?;
    if let Some(h) = token_header(inputs)? {
        headers.push(h);
    }
    let method = s("method").to_uppercase();
    let raw = s("body");
    let (body, content_type) = if raw.trim().is_empty() || method == "GET" || method == "HEAD" {
        (None, None)
    } else {
        match inp(inputs, "body_type").as_str() {
            "form" => (Some(or_stop!(expand(&raw, Escape::Url))), Some("application/x-www-form-urlencoded")),
            "text" => (Some(or_stop!(expand(&raw, Escape::Raw))), Some("text/plain; charset=utf-8")),
            _ => {
                // Every value escaped for a JSON string (the user writes the quotes).
                let body = or_stop!(placeholders::expand_mapped(&raw, Escape::Raw, placeholder, |_, v| http::json_escape(&v)));
                if serde_json::from_str::<Value>(&body).is_err() {
                    return Err(Error::msg("The body isn't valid JSON. Check the quotes and commas, or set \"Body is\" to Plain text"));
                }
                (Some(body), Some("application/json"))
            }
        }
    };
    Ok(Some(Request { method, url, headers, body, content_type }))
}

/// Build a request for a live key (no press, so no placeholders that read the screen; dates and
/// times still work).
fn build_static(inputs: &Value, prefix: &str) -> Result<Request> {
    let s = |key: &str| inp(inputs, key);
    let plain = |t: &str, esc| placeholders::expand(t, esc, |_| Ok(String::new())).map_err(|e| Error::msg(e.to_string()));
    let mut headers = http::parse_headers(&plain(&s("headers"), Escape::Raw)?)?;
    if let Some(h) = token_header(inputs)? {
        headers.push(h);
    }
    let method = s(&format!("{prefix}method")).to_uppercase();
    Ok(Request { method: if method.is_empty() { "GET".into() } else { method }, url: plain(&s(&format!("{prefix}url")), Escape::Url)?, headers, body: None, content_type: None })
}

fn send_ok(req: &Request) -> Result<Reply> {
    let reply = http::send(req, TIMEOUT)?;
    if reply.ok() {
        Ok(reply)
    } else {
        Err(http::status_error(&reply))
    }
}

/// The text a key shows for a reply, per the "show" input.
fn shown(inputs: &Value, reply: &Reply) -> Result<Option<String>> {
    let s = |key: &str| inp(inputs, key);
    Ok(match s("show").as_str() {
        "status" => Some(reply.status.to_string()),
        "text" => Some(http::one_line(&reply.body, 60)),
        "value" => Some(value_at(reply, &s("path"))?),
        _ => None,
    })
}

fn value_at(reply: &Reply, path: &str) -> Result<String> {
    let json = reply.json().ok_or_else(|| Error::msg("The reply isn't JSON"))?;
    http::json_path(&json, path).map(http::display).ok_or_else(|| Error::msg(format!("Nothing at \"{}\" in the reply", path.trim())))
}

// ── Show Value: one fetch per URL and interval, shared by keys ────────────────

struct Cached {
    at: Instant,
    reply: std::result::Result<std::sync::Arc<Reply>, String>,
}

static CACHE: Mutex<Option<HashMap<String, Cached>>> = Mutex::new(None);

fn interval_of(inputs: &Value) -> Duration {
    let secs = inp(inputs, "every").parse::<u64>().unwrap_or(30).max(2);
    Duration::from_secs(secs)
}

/// The last reply for `req`, fetched again when it is older than `max_age`.
fn cached_reply(req: &Request, max_age: Duration) -> Result<std::sync::Arc<Reply>> {
    let key = format!("{} {} {:?}", req.method, req.url, req.headers);
    if let Some(c) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        if c.at.elapsed() < max_age {
            return c.reply.clone().map_err(Error::msg);
        }
    }
    let reply = send_ok(req).map(std::sync::Arc::new).map_err(|e| e.message().to_string());
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, Cached { at: Instant::now(), reply: reply.clone() });
    reply.map_err(Error::msg)
}

fn forget_cache() {
    if let Some(m) = CACHE.lock().unwrap().as_mut() {
        m.clear();
    }
}

fn value_title(inputs: &Value) -> Result<String> {
    let req = build_static(inputs, "")?;
    let reply = cached_reply(&req, interval_of(inputs))?;
    let text = value_at(&reply, &inp(inputs, "path"))?;
    let label = format!("{}{text}{}", inp(inputs, "prefix"), inp(inputs, "suffix"));
    let title = inp(inputs, "title");
    Ok(if title.trim().is_empty() { label } else { format!("{}\n{label}", title.trim()) })
}

/// What each toggle without a state URL last did.
static TOGGLED: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

/// Whether a toggle is on: read from its state URL, else what it last did.
fn is_on(inputs: &Value) -> Result<bool> {
    if inp(inputs, "status_url").trim().is_empty() {
        return Ok(TOGGLED.lock().unwrap().get_or_insert_with(HashMap::new).get(plugin_kit::context(inputs)).copied().unwrap_or(false));
    }
    let mut with_method = inputs.clone();
    with_method["status_method"] = json!("GET");
    let req = build_static(&with_method, "status_")?;
    let reply = cached_reply(&req, Duration::from_secs(4))?;
    let found = reply.json().ok_or_else(|| Error::msg("The status reply isn't JSON"))?;
    let path = inp(inputs, "status_path");
    let value = http::json_path(&found, &path).ok_or_else(|| Error::msg(format!("Nothing at \"{}\" in the status reply", path.trim())))?;
    Ok(http::is_on(value, &inp(inputs, "on_value")))
}

fn request(inputs: &Value) -> Result<Show> {
    let Some(req) = build(inputs, "")? else { return Ok(Show::default()) };
    let reply = send_ok(&req)?;
    nervedeck_sdk::stream_deck::logger().info(format!("{} {} → {}", req.method, req.url, reply.status));
    Ok(match shown(inputs, &reply)? {
        Some(text) => Show::title(text),
        None => Show { ok: true, ..Show::default() },
    })
}

fn toggle(inputs: &Value) -> Result {
    let turn_on = !is_on(inputs)?;
    let Some(req) = build(inputs, if turn_on { "on_" } else { "off_" })? else { return Ok(()) };
    send_ok(&req)?;
    forget_cache();
    TOGGLED.lock().unwrap().get_or_insert_with(HashMap::new).insert(plugin_kit::context(inputs).to_string(), turn_on);
    Ok(())
}

fn main() -> Result {
    let mut plugin = Plugin::new("com.nervedeck.web-requests", include_str!("../defaults.json"));
    for slot in 1..=http::TOKEN_SLOTS {
        plugin = plugin.secret(&http::token_key(slot), &http::token_key(slot));
    }
    plugin
        .action("request", Act::default().answer(request))
        .action(
            "value",
            Act::default()
                // Press refreshes now.
                .press(|_| {
                    forget_cache();
                    Ok(())
                })
                .show(Duration::from_secs(2), |s| value_title(s).map(Show::title)),
        )
        .action("toggle", Act::default().press(toggle).show(Duration::from_secs(5), |s| is_on(s).map(Show::state)))
        .list("tokens", |_| {
            let mut options = vec![(String::new(), "None".to_string())];
            for slot in 1..=http::TOKEN_SLOTS {
                let name = plugin_kit::global(&http::token_name_key(slot));
                if !name.is_empty() || nervedeck_sdk::secrets::get(&http::token_key(slot)).is_some() {
                    options.push((slot.to_string(), if name.is_empty() { format!("Token {slot}") } else { name }));
                }
            }
            Ok(options)
        })
        .run()
}
