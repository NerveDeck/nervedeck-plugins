//! Voicemod: voices, voice changer, hear-myself, background effects, mic mute and the soundboard
//! through Voicemod's local Control API.

mod api;

use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const POLL: Duration = Duration::from_secs(2);

/// Voicemod issues client keys per app: ours is baked in at build time (CI variable
/// VOICEMOD_CLIENT_KEY); the settings page can override it with the user's own.
fn key() -> String {
    nervedeck_sdk::secrets::get("VOICEMOD_CLIENT_KEY").unwrap_or_else(|| option_env!("VOICEMOD_CLIENT_KEY").unwrap_or("").to_string())
}

fn ask(action: &str, payload: Value) -> Result<Value> {
    api::ask(&key(), action, payload)
}

fn tell(action: &str, payload: Value) -> Result {
    api::tell(&key(), action, payload)
}

/// An on/off setting: `get…Status` answers `{value: bool}`, `toggle…` flips it.
fn setting(status: &'static str, toggle: &'static str) -> Act {
    Act::default()
        .press(move |_| ask(toggle, json!({})).map(|_| ()))
        .show(POLL, move |_| Ok(Show::state(ask(status, json!({}))?["value"] == true)))
}

/// `[{id, friendlyName, favorited…}]`
fn voices() -> Result<Vec<Value>> {
    Ok(ask("getVoices", json!({}))?["voices"].as_array().cloned().unwrap_or_default())
}

fn voice_list(voices: &[Value]) -> Vec<(String, String)> {
    voices.iter().filter_map(|v| Some((v["id"].as_str()?.to_string(), v["friendlyName"].as_str().unwrap_or_default().to_string()))).collect()
}

/// Soundboard sounds, `[{FileName, Name}]` (older Voicemod builds use camelCase names).
fn sound_list(memes: &Value) -> Vec<(String, String)> {
    memes["listOfMemes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let file = m["FileName"].as_str().or(m["fileName"].as_str())?.to_string();
            let name = m["Name"].as_str().or(m["name"].as_str()).unwrap_or(&file).to_string();
            Some((file, name))
        })
        .collect()
}

fn chosen<'a>(settings: &'a Value, key: &str, what: &str) -> Result<&'a str> {
    settings[key].as_str().filter(|v| !v.is_empty()).ok_or_else(|| Error::msg(format!("Choose {what} first")))
}

/// Whether the bleep is held down.
static BLEEPING: AtomicBool = AtomicBool::new(false);

fn bleep(on: bool) -> Result {
    BLEEPING.store(on, Ordering::Relaxed);
    tell("setBeepSound", json!({"badLanguage": on as u8}))
}

fn main() -> Result {
    Plugin::new("com.nervedeck.voicemod", include_str!("../defaults.json"))
        .secret("key", "VOICEMOD_CLIENT_KEY")
        .action("voice-changer", setting("getVoiceChangerStatus", "toggleVoiceChanger"))
        .action("hear-myself", setting("getHearMyselfStatus", "toggleHearMyVoice"))
        .action("background-effects", setting("getBackgroundEffectStatus", "toggleBackground"))
        .action("mute-mic", setting("getMuteMicStatus", "toggleMuteMic"))
        .action("mute-sounds-for-me", setting("getMuteMemeForMeStatus", "toggleMuteMemeForMe"))
        .action(
            "voice",
            Act::default()
                .press(|s| tell("loadVoice", json!({"voiceID": chosen(s, "voice", "a voice")?})))
                .show(POLL, |s| Ok(Show::state(ask("getCurrentVoice", json!({}))?["voiceID"] == s["voice"]))),
        )
        .action("random-voice", Act::default().press(|s| tell("selectRandomVoice", json!({"mode": s["mode"]}))))
        .action("play-sound", Act::default().press(|s| tell("playMeme", json!({"FileName": chosen(s, "sound", "a sound")?, "IsKeyDown": true}))))
        .action("stop-sounds", Act::default().press(|_| tell("stopAllMemeSounds", json!({}))))
        // Hold to bleep (censor) yourself.
        .action(
            "bleep",
            Act::default()
                .press(|_| bleep(true))
                .release(|_| bleep(false))
                .show(Duration::from_secs(60), |_| Ok(Show::state(BLEEPING.load(Ordering::Relaxed)))),
        )
        .list("get-voices", |_| Ok(voice_list(&voices()?)))
        .list("get-sounds", |_| Ok(sound_list(&ask("getMemes", json!({}))?)))
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_come_from_what_voicemod_answers() {
        assert_eq!(voice_list(&[json!({"id": "v1", "friendlyName": "Robot"})]), [("v1".to_string(), "Robot".to_string())]);
        let memes = json!({"listOfMemes": [{"FileName": "a.mp3", "Name": "Horn"}, {"fileName": "b.mp3"}]});
        assert_eq!(sound_list(&memes), [("a.mp3".to_string(), "Horn".to_string()), ("b.mp3".to_string(), "b.mp3".to_string())]);
    }
}
