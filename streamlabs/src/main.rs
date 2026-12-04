//! Streamlabs Desktop: go live, record, replay buffer, scenes, sources and audio through the app's
//! local API (Settings ▸ Remote Control).

mod api;

use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use std::time::Duration;

const POLL: Duration = Duration::from_secs(2);

fn config() -> api::Config {
    let port = Some(plugin_kit::global("port")).filter(|p| !p.is_empty()).unwrap_or_else(|| "59650".into());
    api::Config { host: "127.0.0.1".into(), port, token: nervedeck_sdk::secrets::get("STREAMLABS_TOKEN").unwrap_or_default() }
}

fn call(resource: &str, method: &str, args: Value) -> Result<Value> {
    api::call(&config(), resource, method, args)
}

fn streaming_model() -> Result<Value> {
    call("StreamingService", "getModel", json!([]))
}

/// Whether the StreamingService status `field` is one of `active`.
fn is_on(model: &Value, field: &str, active: &[&str]) -> bool {
    active.contains(&model[field].as_str().unwrap_or(""))
}

/// A key over one StreamingService status. `press` gets whether it is on now and names the call.
fn output(field: &'static str, active: &'static [&'static str], press: fn(bool) -> &'static str) -> Act {
    Act::default()
        .press(move |_| {
            let method = press(is_on(&streaming_model()?, field, active));
            call("StreamingService", method, json!([])).map(|_| ())
        })
        .show(POLL, move |_| Ok(Show::state(is_on(&streaming_model()?, field, active))))
}

fn chosen<'a>(settings: &'a Value, key: &str, what: &str) -> Result<&'a str> {
    settings[key].as_str().filter(|v| !v.is_empty()).ok_or_else(|| Error::msg(format!("Choose {what} first")))
}

fn list_of(value: Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

fn options(list: Vec<Value>, value: &str, label: &str) -> Vec<(String, String)> {
    list.iter().filter_map(|v| Some((v[value].as_str()?.to_string(), v[label].as_str().unwrap_or_default().to_string()))).collect()
}

/// Audio sources: `[{sourceId, name, muted, fader: {deflection}}]`.
fn audio_sources() -> Result<Vec<Value>> {
    Ok(list_of(call("AudioService", "getSources", json!([]))?))
}

fn audio_source(settings: &Value) -> Result<(String, Value)> {
    let id = chosen(settings, "source", "an audio source")?;
    let source = audio_sources()?.into_iter().find(|s| s["sourceId"] == id).ok_or_else(|| Error::msg("That audio source no longer exists"))?;
    Ok((id.to_string(), source))
}

/// The mixer slider position, 0–100 (Streamlabs' fader "deflection" is 0–1).
fn volume(source: &Value) -> f64 {
    source["fader"]["deflection"].as_f64().unwrap_or(0.0) * 100.0
}

/// Items of a scene: `[{sceneItemId, name, visible, resourceId…}]`.
fn scene_items(scene: &str) -> Result<Vec<Value>> {
    Ok(list_of(call(&format!("Scene[\"{scene}\"]"), "getItems", json!([]))?))
}

fn scene_item(settings: &Value) -> Result<(String, String, Value)> {
    let (scene, item) = (chosen(settings, "scene", "a scene")?, chosen(settings, "item", "a source")?);
    let found = scene_items(scene)?.into_iter().find(|i| i["sceneItemId"] == item).ok_or_else(|| Error::msg("That source is no longer in the scene"))?;
    Ok((scene.to_string(), item.to_string(), found))
}

fn step(settings: &Value) -> f64 {
    settings["step"].as_str().and_then(|s| s.trim().parse().ok()).or_else(|| settings["step"].as_f64()).unwrap_or(5.0)
}

fn main() -> Result {
    Plugin::new("com.nervedeck.streamlabs", include_str!("../defaults.json"))
        .secret("token", "STREAMLABS_TOKEN")
        .action("stream", output("streamingStatus", &["live", "starting", "reconnecting"], |_| "toggleStreaming"))
        .action("record", output("recordingStatus", &["recording", "starting"], |_| "toggleRecording"))
        // The replay buffer has start and stop calls rather than a toggle.
        .action("replay-buffer", output("replayBufferStatus", &["running", "saving"], |on| if on { "stopReplayBuffer" } else { "startReplayBuffer" }))
        .action("save-replay", Act::default().press(|_| call("StreamingService", "saveReplay", json!([])).map(|_| ())))
        .action(
            "scene",
            Act::default()
                .press(|s| call("ScenesService", "makeSceneActive", json!([chosen(s, "scene", "a scene")?])).map(|_| ()))
                .show(POLL, |s| Ok(Show::state(call("ScenesService", "activeSceneId", json!([]))? == s["scene"]))),
        )
        .action(
            "source-visibility",
            Act::default()
                .press(|s| {
                    let (scene, item, found) = scene_item(s)?;
                    let resource = found["resourceId"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| format!("SceneItem[\"{scene}\",\"{item}\",\"{}\"]", found["sourceId"].as_str().unwrap_or("")));
                    call(&resource, "setVisibility", json!([found["visible"] != true])).map(|_| ())
                })
                // State 0 is visible.
                .show(POLL, |s| Ok(Show::state(scene_item(s)?.2["visible"] != true))),
        )
        .action(
            "audio-mute",
            Act::default()
                .press(|s| {
                    let (id, source) = audio_source(s)?;
                    call("SourcesService", "setMuted", json!([id, source["muted"] != true])).map(|_| ())
                })
                .show(POLL, |s| Ok(Show::state(audio_source(s)?.1["muted"] == true))),
        )
        .action(
            "audio-volume-dial",
            Act::default()
                .turn(|s, ticks| {
                    let (id, source) = audio_source(s)?;
                    let target = (volume(&source) + step(s) * ticks as f64).round().clamp(0.0, 100.0);
                    call(&format!("AudioSource[\"{id}\"]"), "setDeflection", json!([target / 100.0])).map(|_| ())
                })
                .show(POLL, |s| Ok(Show::percent(volume(&audio_source(s)?.1).round()))),
        )
        .list("get-scenes", |_| Ok(options(list_of(call("ScenesService", "getScenes", json!([]))?), "id", "name")))
        .list("get-scene-items", |s| Ok(options(scene_items(chosen(s, "scene", "a scene")?)?, "sceneItemId", "name")))
        .list("get-audio-sources", |_| Ok(options(audio_sources()?, "sourceId", "name")))
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_volume_are_read_from_the_models() {
        let model = json!({"streamingStatus": "reconnecting", "recordingStatus": "offline"});
        assert!(is_on(&model, "streamingStatus", &["live", "reconnecting"]));
        assert!(!is_on(&model, "recordingStatus", &["recording"]));
        assert_eq!(volume(&json!({"fader": {"deflection": 0.5}})), 50.0);
        assert_eq!(step(&json!({"step": "10"})), 10.0);
        assert_eq!(step(&json!({})), 5.0);
    }
}
