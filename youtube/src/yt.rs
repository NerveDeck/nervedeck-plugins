//! YouTube Data API v3 with the user's Google sign-in.
//!
//! Google's token endpoint wants a client secret even for desktop apps using PKCE. No secret is
//! shipped in the plugin: with our app, code exchange and refresh go through our website
//! (NERVEDECK_GOOGLE_TOKEN_URL, baked in at build time), which adds the secret server-side. A user
//! with their own Google app enters its id and secret in the settings page; the secret, like the
//! sign-in, is kept in the OS credential store.

use nervedeck_sdk::oauth::OAuth;
use plugin_kit::{Error, Result, Value};
use std::time::Duration;

const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const BASE: &str = "https://www.googleapis.com/youtube/v3";

/// The user's own Google app's secret, if they entered one.
fn own_secret() -> String {
    nervedeck_sdk::secrets::get("GOOGLE_CLIENT_SECRET").unwrap_or_default()
}

pub fn client_id() -> String {
    Some(plugin_kit::global("client_id")).filter(|id| !id.is_empty()).unwrap_or_else(|| option_env!("GOOGLE_CLIENT_ID").unwrap_or("").to_string())
}

/// Where tokens are exchanged: Google directly for the user's own app, else our proxy.
pub fn token_url() -> String {
    if !own_secret().is_empty() {
        return GOOGLE_TOKEN_URL.into();
    }
    option_env!("NERVEDECK_GOOGLE_TOKEN_URL").unwrap_or("").into()
}

pub fn auth() -> OAuth {
    OAuth::new(&token_url(), &client_id()).with_secret(&own_secret())
}

fn api_error(code: u16, body: &Value) -> Error {
    let reason = body["error"]["errors"][0]["reason"].as_str().unwrap_or("");
    let message = body["error"]["message"].as_str().unwrap_or("");
    Error::msg(match (code, reason) {
        (403, "quotaExceeded") => "YouTube's daily API quota is used up; try again tomorrow".to_string(),
        (403, "liveChatDisabled") | (403, "liveChatEnded") => "Live chat is off for this stream".to_string(),
        (403, "insufficientLivePermissions") | (403, "livePermissionBlocked") => "This YouTube channel can't do that (live streaming or ads not enabled)".to_string(),
        (403, "redundantTransition") => "The stream is already in that state".to_string(),
        (403, "invalidTransition") => "YouTube can't start this stream yet — is the encoder (OBS…) sending video?".to_string(),
        _ => format!("YouTube said: {} (HTTP {code})", if message.is_empty() { reason } else { message }),
    })
}

/// One API call; a 401 refreshes the sign-in and retries once.
pub fn call(method: &str, path: &str, body: Option<Value>) -> Result<Value> {
    let auth = auth();
    for attempt in 0..2 {
        let token = if attempt == 0 { auth.access_token()? } else { auth.refresh()?["access_token"].as_str().unwrap_or("").to_string() };
        let req = ureq::request(method, &format!("{BASE}{path}")).timeout(Duration::from_secs(10)).set("Authorization", &format!("Bearer {token}"));
        let res = match &body {
            Some(b) => req.send_json(b.clone()),
            None if method == "GET" => req.call(),
            None => req.send_bytes(&[]),
        };
        match res {
            Ok(r) => {
                let text = r.into_string().unwrap_or_default();
                return Ok(if text.trim().is_empty() { Value::Null } else { text.parse().unwrap_or(Value::Null) });
            }
            Err(ureq::Error::Status(401, _)) if attempt == 0 => continue,
            Err(ureq::Error::Status(code, r)) => return Err(api_error(code, &r.into_json().unwrap_or(Value::Null))),
            Err(e) => return Err(Error::msg(format!("YouTube is unreachable ({e})"))),
        }
    }
    Err(Error::msg("YouTube sign-in expired: press Sign in again"))
}

pub fn get(path: &str) -> Result<Value> {
    call("GET", path, None)
}

/// The broadcast that is live now (`None` when not live).
pub fn active_broadcast() -> Result<Option<Value>> {
    Ok(get("/liveBroadcasts?part=id,snippet,status&broadcastStatus=active&broadcastType=all")?["items"].as_array().and_then(|a| a.first().cloned()))
}

// Write access (youtube.force-ssl) is not requested for now, for privacy: the plugin signs in
// read-only. These helpers serve the write actions commented out in main.rs; restore them together
// with that scope in main.rs.
//
// /// The next scheduled broadcast (to go live with).
// pub fn upcoming_broadcast() -> Result<Option<Value>> {
//     Ok(get("/liveBroadcasts?part=id,snippet,status&broadcastStatus=upcoming&broadcastType=all")?["items"].as_array().and_then(|a| a.first().cloned()))
// }
//
// pub fn live() -> Result<Value> {
//     active_broadcast()?.ok_or_else(|| Error::msg("You are not live on YouTube"))
// }
//
// pub fn chat(text: &str) -> Result<()> {
//     let b = live()?;
//     let chat_id = b["snippet"]["liveChatId"].as_str().ok_or_else(|| Error::msg("Live chat is off for this stream"))?;
//     call("POST", "/liveChat/messages?part=snippet", Some(json!({"snippet": {"liveChatId": chat_id, "type": "textMessageEvent", "textMessageDetails": {"messageText": text}}}))).map(|_| ())
// }

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn errors_read_well() {
        let quota = json!({"error": {"message": "x", "errors": [{"reason": "quotaExceeded"}]}});
        assert_eq!(api_error(403, &quota).message(), "YouTube's daily API quota is used up; try again tomorrow");
        assert_eq!(api_error(400, &json!({"error": {"message": "Bad"}})).message(), "YouTube said: Bad (HTTP 400)");
    }
}
