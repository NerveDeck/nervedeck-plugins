//! OBS Studio plugin: controls OBS through obs-websocket v5. The host and port are global
//! settings entered in any OBS action's settings page; the password is kept in the OS credential store.

mod obs_ws;

use nervedeck_sdk::os::placeholders::Escape;
use nervedeck_sdk::stream_deck::{self, actions, settings, ui};
use nervedeck_sdk::*;
use obs_ws::{call, connected};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const PREFIX: &str = "com.nervedeck.obs.";
const PASSWORD: &str = "OBS_PASSWORD";

const ACTIONS: [&str; 26] = [
    "record", "record-pause", "chapter-marker", "stream", "virtual-cam", "replay-buffer", "replay-buffer-save", "scene-collection", "profile", "scene",
    "source-visibility", "audio-mixer", "media-source-control", "studio-mode", "transition", "filter", "screenshot", "scene-transition", "previous-scene",
    "preview-scene", "source-volume-dial", "stats", "browser-source", "split-recording", "set-text", "output-time",
];

/// What OBS is doing, kept up to date by its events.
#[derive(Default, Clone, Copy)]
struct Obs {
    recording: bool,
    record_paused: bool,
    streaming: bool,
    vcam: bool,
    replay_buffer: bool,
    studio_mode: bool,
}

static OBS: Mutex<Obs> = Mutex::new(Obs { recording: false, record_paused: false, streaming: false, vcam: false, replay_buffer: false, studio_mode: false });
/// (current, previous) program scene, for "Previous Scene".
static PROGRAM: Mutex<(Option<String>, Option<String>)> = Mutex::new((None, None));
/// Host and port from the global settings.
static ADDRESS: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

/// What one placed key or dial shows of its own source, as OBS reported it.
#[derive(Default, Clone, Copy)]
struct Own {
    /// Source visible / input muted / filter enabled.
    on: Option<bool>,
    volume: Option<f64>,
    /// The scene item id, to match `SceneItemEnableStateChanged`.
    item: Option<i64>,
}

/// What a placed key or dial was last sent.
#[derive(Default, Clone, PartialEq)]
struct Shown {
    state: Option<u32>,
    title: Option<String>,
    volume: Option<f64>,
}

fn per_instance<T: Default + Clone + Send>(map: &'static OnceLock<Mutex<HashMap<String, T>>>) -> std::sync::MutexGuard<'static, HashMap<String, T>> {
    map.get_or_init(Default::default).lock().unwrap()
}
static OWN: OnceLock<Mutex<HashMap<String, Own>>> = OnceLock::new();
static SHOWN: OnceLock<Mutex<HashMap<String, Shown>>> = OnceLock::new();

fn own(id: &str) -> Own {
    per_instance(&OWN).get(id).copied().unwrap_or_default()
}

fn name_of(manifest_id: &str) -> &str {
    manifest_id.strip_prefix(PREFIX).unwrap_or(manifest_id)
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn settings_of(action: &ActionContext) -> Value {
    action.get_settings().map(Value::Object).unwrap_or_default()
}

/// The placed actions called `name`, with their settings.
fn placed(name: &'static str) -> impl Iterator<Item = (Action, Value)> {
    actions::all().into_iter().filter(move |a| name_of(a.manifest_id()) == name).map(|a| {
        let settings = settings_of(&a);
        (a, settings)
    })
}

/// OBS's mixer fader is not linear in amplitude; a cubic curve keeps the dial's middle audible
/// (50% ≈ -18 dB) instead of crowding all the change into the top few percent.
fn percent_from_mul(mul: f64) -> f64 {
    (mul.max(0.0).cbrt() * 100.0).round()
}

fn mul_from_percent(pct: f64) -> f64 {
    (pct.clamp(0.0, 100.0) / 100.0).powi(3)
}

fn input_volume_percent(source: &str) -> Result<f64> {
    Ok(percent_from_mul(call("GetInputVolume", json!({"inputName": source}))?["inputVolumeMul"].as_f64().unwrap_or(0.0)))
}

fn parse_int(text: &str) -> Option<i64> {
    let t = text.trim();
    let end = t.char_indices().take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+'))).last().map(|(i, c)| i + c.len_utf8())?;
    t[..end].parse().ok()
}

fn names(v: &Value, list: &str, key: &str) -> Vec<Value> {
    v[list].as_array().map(|a| a.iter().map(|i| json!({"value": i[key], "label": i[key]})).collect()).unwrap_or_default()
}

fn name_list(v: &Value, list: &str) -> Vec<Value> {
    v[list].as_array().map(|a| a.iter().map(|i| json!({"value": i, "label": i})).collect()).unwrap_or_default()
}

/// Scenes reversed so the top scene in OBS appears first.
fn scenes() -> Result<Vec<Value>> {
    let mut list = names(&call("GetSceneList", json!({}))?, "scenes", "sceneName");
    list.reverse();
    Ok(list)
}

/// Whether the connected obs-websocket knows `request` (from GetVersion's `availableRequests`).
fn supports(request: &str) -> Result<bool> {
    Ok(call("GetVersion", json!({}))?["availableRequests"].as_array().is_some_and(|a| a.iter().any(|r| r == request)))
}

/// Text sources: `text_gdiplus` (Windows) and `text_ft2_source` (macOS / Linux), any `_vN`.
fn is_text_kind(unversioned: &str, kind: &str) -> bool {
    let k = if unversioned.is_empty() { kind } else { unversioned };
    k.starts_with("text_gdiplus") || k.starts_with("text_ft2_source")
}

/// `HH:MM:SS.mmm` → `HH:MM:SS` (`MM:SS` under an hour).
fn short_timecode(tc: &str) -> String {
    let t = tc.split('.').next().unwrap_or(tc);
    match t.strip_prefix("00:") {
        Some(rest) if rest.len() == 5 => rest.to_string(),
        _ => t.to_string(),
    }
}

/// The time key for GetStreamStatus / GetRecordStatus: state (0 off, 1 on) and title.
fn output_time(record: bool, st: &Value) -> (u32, String) {
    if !st["outputActive"].as_bool().unwrap_or(false) {
        return (0, if record { "Not recording" } else { "Offline" }.into());
    }
    let tc = short_timecode(s(st, "outputTimecode"));
    let prefix = match (record, st["outputPaused"].as_bool().unwrap_or(false), st["outputReconnecting"].as_bool().unwrap_or(false)) {
        (true, true, _) => "Paused",
        (true, false, _) => "REC",
        (false, _, true) => "Reconnecting",
        (false, _, false) => "LIVE",
    };
    (1, format!("{prefix}\n{tc}"))
}

fn stat_text(stat: &str, st: &Value) -> String {
    let n = |k: &str| st[k].as_f64().unwrap_or(0.0);
    let pct = |a: f64, b: f64| if b > 0.0 { a / b * 100.0 } else { 0.0 };
    match stat {
        "fps" => format!("{:.0} FPS", n("activeFps")),
        "dropped" => format!("Dropped {}\n({:.1}%)", n("outputSkippedFrames"), pct(n("outputSkippedFrames"), n("outputTotalFrames"))),
        "skipped" => format!("Skipped {}\n({:.1}%)", n("renderSkippedFrames"), pct(n("renderSkippedFrames"), n("renderTotalFrames"))),
        _ => format!("CPU {:.1}%", n("cpuUsage")),
    }
}

// ── What the keys show ──────────────────────────────────────────────────────

/// What `action` should show now. No calls to OBS: it reads what is already known.
fn face(action: &Action) -> Shown {
    let obs = *OBS.lock().unwrap();
    let own = own(action.id());
    let state = |second: bool| Shown { state: Some(second.into()), ..Default::default() };
    // State 0 is each action's first picture in the manifest.
    match name_of(action.manifest_id()) {
        "record" => state(obs.recording),
        "record-pause" => state(obs.record_paused),
        "stream" => state(obs.streaming),
        "virtual-cam" => state(obs.vcam),
        "replay-buffer" => state(obs.replay_buffer),
        "studio-mode" => state(obs.studio_mode),
        "source-visibility" => state(own.on == Some(false)),
        "audio-mixer" => state(own.on == Some(true)),
        "filter" => state(own.on == Some(false)),
        "source-volume-dial" => Shown { volume: own.volume, ..Default::default() },
        "previous-scene" => Shown { title: PROGRAM.lock().unwrap().1.as_deref().map(|p| fit(p, 10)), ..Default::default() },
        _ => Shown::default(),
    }
}

/// Send what changed.
fn show(action: &Action, now: Shown) {
    let before = per_instance(&SHOWN).insert(action.id().to_string(), now.clone()).unwrap_or_default();
    match action {
        Action::Key(key) => {
            if let Some(state) = now.state.filter(|s| before.state != Some(*s)) {
                key.set_state(state);
            }
            if now.title != before.title {
                key.set_title(now.title.as_deref());
            }
        }
        Action::Dial(dial) => {
            if let Some(volume) = now.volume.filter(|v| before.volume != Some(*v)) {
                let mut feedback = JsonObject::new();
                feedback.insert("value".into(), format!("{volume:.0}%").into());
                feedback.insert("indicator".into(), json!(volume));
                dial.set_feedback(feedback);
            }
        }
        Action::NeoInfobar(_) => {}
    }
}

fn render(action: &Action) {
    // Stats and times are written by their own tick.
    if !matches!(name_of(action.manifest_id()), "stats" | "output-time") {
        show(action, face(action));
    }
}

fn render_all() {
    actions::all().iter().for_each(render);
}

/// Ask OBS about the source one key or dial is set to.
fn query_own(action: &Action) -> Result {
    let inputs = settings_of(action);
    let has = |key: &str| !s(&inputs, key).is_empty();
    let mut found = Own::default();
    match name_of(action.manifest_id()) {
        "source-visibility" if has("scene") && has("source") => {
            let id = call("GetSceneItemId", json!({"sceneName": inputs["scene"], "sourceName": inputs["source"]}))?["sceneItemId"].as_i64().unwrap_or(0);
            found.item = Some(id);
            found.on = call("GetSceneItemEnabled", json!({"sceneName": inputs["scene"], "sceneItemId": id}))?["sceneItemEnabled"].as_bool();
        }
        "audio-mixer" if has("source") => found.on = call("GetInputMute", json!({"inputName": inputs["source"]}))?["inputMuted"].as_bool(),
        "source-volume-dial" if has("source") => found.volume = Some(input_volume_percent(s(&inputs, "source"))?),
        "filter" if has("source") && has("filter") => {
            found.on = call("GetSourceFilter", json!({"sourceName": inputs["source"], "filterName": inputs["filter"]}))?["filterEnabled"].as_bool();
        }
        _ => return Ok(()),
    }
    per_instance(&OWN).insert(action.id().to_string(), found);
    Ok(())
}

/// Read one placed action's source (when OBS is there) and draw it.
fn refresh(action: &Action) {
    if connected() {
        if let Err(e) = query_own(action) {
            stream_deck::logger().warn(format!("{}: {e}", name_of(action.manifest_id())));
        }
    }
    render(action);
}

fn program_changed(scene: &str) {
    let mut p = PROGRAM.lock().unwrap();
    if p.0.as_deref() == Some(scene) {
        return;
    }
    let old = p.0.replace(scene.to_string());
    if old.is_some() {
        p.1 = old;
    }
}

fn status() {
    let (host, port) = address();
    let text = if connected() { "Connected".to_string() } else { format!("Not connected to {host}:{port}") };
    ui::send_to_property_inspector(json!({"event": "status", "text": text}));
}

/// Read everything once, on connecting.
fn sync_obs() {
    let ok = |t: &str| call(t, json!({})).ok();
    let (rec, stream, vcam, rb, studio) =
        (ok("GetRecordStatus"), ok("GetStreamStatus"), ok("GetVirtualCamStatus"), ok("GetReplayBufferStatus"), ok("GetStudioModeEnabled"));
    if let Some(scene) = ok("GetCurrentProgramScene").and_then(|r| r["currentProgramSceneName"].as_str().map(String::from)) {
        program_changed(&scene);
    }
    {
        let flag = |r: &Option<Value>, key: &str| r.as_ref().is_some_and(|r| r[key].as_bool().unwrap_or(false));
        let mut obs = OBS.lock().unwrap();
        *obs = Obs {
            recording: flag(&rec, "outputActive"),
            record_paused: flag(&rec, "outputPaused"),
            streaming: flag(&stream, "outputActive"),
            vcam: flag(&vcam, "outputActive"),
            replay_buffer: flag(&rb, "outputActive"),
            studio_mode: flag(&studio, "studioModeEnabled"),
        };
    }
    actions::all().iter().for_each(refresh);
    status();
    ui::send_to_property_inspector(json!({"event": "refresh"}));
}

fn on_closed() {
    *OBS.lock().unwrap() = Obs::default();
    per_instance(&OWN).clear();
    render_all();
    status();
}

/// Change what is known about every placed `name` whose settings match.
fn update_own(name: &'static str, matches: impl Fn(&str, &Value) -> bool, change: impl Fn(&mut Own)) {
    for (action, inputs) in placed(name) {
        if matches(action.id(), &inputs) {
            change(per_instance(&OWN).entry(action.id().to_string()).or_default());
        }
    }
}

/// OBS's events. Runs on the socket thread: no calls to OBS here.
fn on_event(name: &str, d: &Value) {
    let flag = |k: &str| d[k].as_bool().unwrap_or(false);
    match name {
        "RecordStateChanged" => {
            let mut obs = OBS.lock().unwrap();
            obs.recording = flag("outputActive");
            obs.record_paused = flag("outputPaused");
        }
        "StreamStateChanged" => OBS.lock().unwrap().streaming = flag("outputActive"),
        "VirtualcamStateChanged" => OBS.lock().unwrap().vcam = flag("outputActive"),
        "ReplayBufferStateChanged" => OBS.lock().unwrap().replay_buffer = flag("outputActive"),
        "StudioModeStateChanged" => OBS.lock().unwrap().studio_mode = flag("studioModeEnabled"),
        "CurrentProgramSceneChanged" => program_changed(s(d, "sceneName")),
        "SceneItemEnableStateChanged" => update_own(
            "source-visibility",
            |id, inputs| s(inputs, "scene") == s(d, "sceneName") && own(id).item == d["sceneItemId"].as_i64(),
            |o| o.on = Some(flag("sceneItemEnabled")),
        ),
        "InputMuteStateChanged" => update_own("audio-mixer", |_, i| s(i, "source") == s(d, "inputName"), |o| o.on = Some(flag("inputMuted"))),
        "InputVolumeChanged" => {
            let volume = percent_from_mul(d["inputVolumeMul"].as_f64().unwrap_or(0.0));
            update_own("source-volume-dial", |_, i| s(i, "source") == s(d, "inputName"), |o| o.volume = Some(volume));
        }
        "SourceFilterEnableStateChanged" => update_own(
            "filter",
            |_, i| s(i, "source") == s(d, "sourceName") && s(i, "filter") == s(d, "filterName"),
            |o| o.on = Some(flag("filterEnabled")),
        ),
        _ => return,
    }
    render_all();
}

// ── Presses ─────────────────────────────────────────────────────────────────

fn require<'a>(inputs: &'a Value, key: &str, message: &str) -> Result<&'a str> {
    match s(inputs, key) {
        "" => Err(Error::msg(message)),
        v => Ok(v),
    }
}

/// A key press. `want` is the state a multi-action asks for.
fn press(name: &str, id: &str, inputs: &Value, want: Option<u32>) -> Result {
    if !connected() {
        return Err(Error::msg("OBS is not connected. Is OBS running with WebSocket enabled?"));
    }
    let obs = *OBS.lock().unwrap();
    let now = own(id);
    // Turn on when off, unless a multi-action says which of the two states it wants.
    let second = |is_second: bool| want.map_or(!is_second, |w| w == 1);
    let plain = |request: &str| call(request, json!({})).map(|_| ());
    let pick = |key: &str, missing: &str, request: &str, param: &str| call(request, json!({ param: require(inputs, key, missing)? })).map(|_| ());
    // State is drawn when OBS's own event reports the change.
    match name {
        "record" => plain(if second(obs.recording) { "StartRecord" } else { "StopRecord" }),
        "record-pause" => plain(if second(obs.record_paused) { "PauseRecord" } else { "ResumeRecord" }),
        "stream" => plain(if second(obs.streaming) { "StartStream" } else { "StopStream" }),
        "virtual-cam" => plain(if second(obs.vcam) { "StartVirtualCam" } else { "StopVirtualCam" }),
        "replay-buffer" => plain(if second(obs.replay_buffer) { "StartReplayBuffer" } else { "StopReplayBuffer" }),
        "replay-buffer-save" => plain("SaveReplayBuffer"),
        "scene-transition" => plain("TriggerStudioModeTransition"),
        "studio-mode" => call("SetStudioModeEnabled", json!({"studioModeEnabled": second(obs.studio_mode)})).map(|_| ()),
        "chapter-marker" => call("CreateRecordChapter", json!({"chapterName": s(inputs, "chapterName")})).map(|_| ()),
        "scene-collection" => pick("collection", "No scene collection selected", "SetCurrentSceneCollection", "sceneCollectionName"),
        "profile" => pick("profile", "No profile selected", "SetCurrentProfile", "profileName"),
        "scene" => pick("scene", "No scene selected", "SetCurrentProgramScene", "sceneName"),
        "preview-scene" => pick("scene", "No scene selected", "SetCurrentPreviewScene", "sceneName"),
        "previous-scene" => {
            let previous = PROGRAM.lock().unwrap().1.clone().ok_or_else(|| Error::msg("No previous scene yet: switch scenes once first"))?;
            call("SetCurrentProgramScene", json!({"sceneName": previous})).map(|_| ())
        }
        "source-visibility" => {
            let (scene, source) = (require(inputs, "scene", "No scene selected")?, require(inputs, "source", "No source selected")?);
            let item = call("GetSceneItemId", json!({"sceneName": scene, "sourceName": source}))?["sceneItemId"].as_i64().unwrap_or(0);
            // State 1 is "hidden".
            let hide = second(now.on == Some(false));
            call("SetSceneItemEnabled", json!({"sceneName": scene, "sceneItemId": item, "sceneItemEnabled": !hide})).map(|_| ())
        }
        "audio-mixer" => {
            let source = require(inputs, "source", "No audio source selected")?;
            call("SetInputMute", json!({"inputName": source, "inputMuted": second(now.on == Some(true))})).map(|_| ())
        }
        "filter" => {
            let (source, filter) = (require(inputs, "source", "No source selected")?, require(inputs, "filter", "No filter selected")?);
            // State 1 is "disabled".
            let disable = second(now.on == Some(false));
            call("SetSourceFilterEnabled", json!({"sourceName": source, "filterName": filter, "filterEnabled": !disable})).map(|_| ())
        }
        "media-source-control" => {
            let source = require(inputs, "source", "No media source selected")?;
            let action = match s(inputs, "action") {
                "" => "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PLAY",
                a => a,
            };
            call("TriggerMediaInputAction", json!({"inputName": source, "mediaAction": action})).map(|_| ())
        }
        "transition" => {
            pick("transition", "No transition selected", "SetCurrentSceneTransition", "transitionName")?;
            if let Some(ms) = parse_int(s(inputs, "duration")) {
                call("SetCurrentSceneTransitionDuration", json!({"transitionDuration": ms}))?;
            }
            Ok(())
        }
        "screenshot" => {
            let source = require(inputs, "source", "No source selected")?;
            let format = match s(inputs, "imageFormat") {
                "" => "png",
                f => f,
            };
            let mut params = json!({"sourceName": source, "imageFormat": format});
            if !s(inputs, "imagePath").is_empty() {
                params["imageFilePath"] = s(inputs, "imagePath").into();
            }
            for (key, param) in [("imageWidth", "imageWidth"), ("imageHeight", "imageHeight")] {
                if let Some(n) = parse_int(s(inputs, key)) {
                    params[param] = n.into();
                }
            }
            call("SaveSourceScreenshot", params).map(|_| ())
        }
        "browser-source" => {
            let source = require(inputs, "source", "No browser source selected")?;
            match s(inputs, "url").trim() {
                "" => call("PressInputPropertiesButton", json!({"inputName": source, "propertyName": "refreshnocache"})),
                // Changing the URL reloads the page itself.
                url => call("SetInputSettings", json!({"inputName": source, "inputSettings": {"url": url}})),
            }
            .map(|_| ())
        }
        "split-recording" => {
            if !supports("SplitRecordFile")? {
                return Err(Error::msg("Split Recording needs OBS 30.2 or newer"));
            }
            match call("SplitRecordFile", json!({})) {
                Err(_) if call("GetRecordStatus", json!({}))?["outputActive"] != true => Err(Error::msg("OBS is not recording")),
                // OBS splits only when Settings ▸ Output (Advanced) ▸ Recording ▸ Automatic File Splitting is on.
                Err(e) if e.to_string().contains("splitting") => {
                    Err(Error::msg("Turn on Automatic File Splitting in OBS first (Settings ▸ Output ▸ Advanced ▸ Recording; \"Only split manually\" is enough)"))
                }
                r => r.map(|_| ()),
            }
        }
        "set-text" => {
            let source = require(inputs, "source", "No text source selected")?;
            let text = nervedeck_sdk::os::expand(s(inputs, "text"), Escape::Raw)?;
            call("SetInputSettings", json!({"inputName": source, "inputSettings": {"text": text}})).map(|_| ())
        }
        // Stats and times only display.
        _ => Ok(()),
    }
}

fn turn(id: &str, inputs: &Value, ticks: i64) -> Result {
    if !connected() {
        return Err(Error::msg("OBS is not connected"));
    }
    let source = require(inputs, "source", "No audio source selected")?;
    let from = match own(id).volume {
        Some(v) => v,
        None => input_volume_percent(source)?,
    };
    let target = (from + parse_int(s(inputs, "step")).unwrap_or(5) as f64 * ticks as f64).round().clamp(0.0, 100.0);
    call("SetInputVolume", json!({"inputName": source, "inputVolumeMul": mul_from_percent(target)}))?;
    // The next tick may come before OBS reports this one.
    per_instance(&OWN).entry(id.to_string()).or_default().volume = Some(target);
    render_all();
    Ok(())
}

// ── The settings page ───────────────────────────────────────────────────────

fn address() -> (String, String) {
    let (host, port) = ADDRESS.lock().unwrap().clone();
    let or = |v: String, default: &str| if v.trim().is_empty() { default.into() } else { v.trim().to_string() };
    (or(host, "localhost"), or(port, "4455"))
}

fn set_address(global: &JsonObject) -> bool {
    let get = |key: &str| global.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let new = (get("host"), get("port"));
    let mut current = ADDRESS.lock().unwrap();
    let changed = *current != new;
    *current = new;
    changed
}

/// The options for one of the page's lists.
fn list(source: &str, inputs: &Value) -> Result<Option<Vec<Value>>> {
    let inputs_of = |kind: &str| call("GetInputList", json!({"inputKind": kind}));
    Ok(Some(match source {
        "get-scenes" => scenes()?,
        "get-scene-collections" => name_list(&call("GetSceneCollectionList", json!({}))?, "sceneCollections"),
        "get-profiles" => name_list(&call("GetProfileList", json!({}))?, "profiles"),
        "get-scene-items" => names(&call("GetSceneItemList", json!({"sceneName": inputs["scene"]}))?, "sceneItems", "sourceName"),
        "get-audio-inputs" => names(&call("GetInputList", json!({}))?, "inputs", "inputName"),
        "get-browser-sources" => names(&inputs_of("browser_source")?, "inputs", "inputName"),
        // GDI+ text (Windows) and FreeType 2 text (macOS / Linux), any version.
        "get-text-sources" => call("GetInputList", json!({}))?["inputs"]
            .as_array()
            .map(|a| a.iter().filter(|i| is_text_kind(s(i, "unversionedInputKind"), s(i, "inputKind"))).map(|i| json!({"value": i["inputName"], "label": i["inputName"]})).collect())
            .unwrap_or_default(),
        // All inputs and scenes (Filter and Screenshot).
        "get-sources" => {
            let mut out = names(&call("GetInputList", json!({}))?, "inputs", "inputName");
            let mut scenes = scenes()?;
            for scene in &mut scenes {
                scene["label"] = format!("[Scene] {}", s(scene, "value")).into();
            }
            out.extend(scenes);
            out
        }
        // Media file and VLC sources.
        "get-media-sources" => ["ffmpeg_source", "vlc_source"].iter().filter_map(|k| inputs_of(k).ok()).flat_map(|r| names(&r, "inputs", "inputName")).collect(),
        "get-transitions" => names(&call("GetSceneTransitionList", json!({}))?, "transitions", "transitionName"),
        "get-filters" => names(&call("GetSourceFilterList", json!({"sourceName": inputs["source"]}))?, "filters", "filterName"),
        _ => return Ok(None),
    }))
}

fn from_page(action: &Action, message: &Value) {
    let event = s(message, "event");
    match event {
        "status" => status(),
        "setSecret" if s(message, "name") == "password" => match nervedeck_sdk::secrets::set(PASSWORD, s(message, "value")) {
            Ok(()) => obs_ws::reconnect(),
            Err(e) => stream_deck::logger().error(format!("could not save the password: {e}")),
        },
        _ => {
            let found = if connected() { list(event, &settings_of(action)) } else { Ok(Some(vec![])) };
            match found {
                Ok(Some(items)) => ui::send_to_property_inspector(json!({"event": event, "items": items})),
                Ok(None) => {}
                Err(e) => stream_deck::logger().warn(format!("{event}: {e}")),
            }
        }
    }
}

// ── The actions ─────────────────────────────────────────────────────────────

/// One of the plugin's actions; what it does is picked by its name.
struct ObsAction(String);

impl SingletonAction for ObsAction {
    fn manifest_id(&self) -> &str {
        &self.0
    }
    fn on_will_appear(&self, ev: WillAppearEvent) {
        per_instance(&SHOWN).remove(ev.action.id());
        refresh(&ev.action);
    }
    fn on_did_receive_settings(&self, ev: DidReceiveSettingsEvent) {
        per_instance(&OWN).remove(ev.action.id());
        refresh(&ev.action);
    }
    fn on_key_down(&self, ev: KeyDownEvent) {
        let inputs = Value::Object(ev.payload.settings);
        if let Err(e) = press(name_of(&self.0), ev.action.id(), &inputs, ev.payload.user_desired_state) {
            stream_deck::logger().warn(format!("{}: {e}", name_of(&self.0)));
            ev.action.show_alert();
        }
    }
    fn on_dial_rotate(&self, ev: DialRotateEvent) {
        let inputs = Value::Object(ev.payload.settings);
        if let Err(e) = turn(ev.action.id(), &inputs, ev.payload.ticks.unwrap_or(0)) {
            stream_deck::logger().warn(format!("{}: {e}", name_of(&self.0)));
            ev.action.show_alert();
        }
    }
    fn on_send_to_plugin(&self, ev: SendToPluginEvent) {
        from_page(&ev.action, &ev.payload);
    }
}

/// The keys that read OBS on a timer.
fn tick(second: u64) {
    if second % 2 == 0 {
        let stats = connected().then(|| call("GetStats", json!({})).ok()).flatten();
        for (action, inputs) in placed("stats") {
            let title = stats.as_ref().map_or_else(|| "OBS offline".to_string(), |st| stat_text(s(&inputs, "stat"), st));
            show(&action, Shown { title: Some(title), ..Default::default() });
        }
    }
    for (action, inputs) in placed("output-time") {
        let record = s(&inputs, "output") == "record";
        let now = connected().then(|| call(if record { "GetRecordStatus" } else { "GetStreamStatus" }, json!({})).ok()).flatten();
        let (state, title) = now.map_or_else(|| (0, "OBS offline".to_string()), |st| output_time(record, &st));
        show(&action, Shown { state: Some(state), title: Some(title), ..Default::default() });
    }
}

fn main() -> Result {
    for name in ACTIONS {
        actions::register_action(ObsAction(format!("{PREFIX}{name}")))?;
    }
    settings::on_did_receive_global_settings(|ev| {
        if set_address(&ev.settings) {
            obs_ws::reconnect();
        }
    });
    stream_deck::connect()?;
    match settings::get_global_settings() {
        Ok(global) => {
            set_address(&global);
        }
        Err(e) => stream_deck::logger().warn(format!("no global settings: {e}")),
    }
    let password = || nervedeck_sdk::secrets::get(PASSWORD).unwrap_or_default();
    std::thread::spawn(move || {
        let connection = move || {
            let (host, port) = address();
            (host, port, password())
        };
        obs_ws::run(connection, sync_obs, on_event, on_closed)
    });
    std::thread::spawn(|| {
        for second in 0u64.. {
            tick(second);
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    stream_deck::wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_curve_round_trips() {
        for p in [0.0, 1.0, 37.0, 50.0, 100.0] {
            assert_eq!(percent_from_mul(mul_from_percent(p)), p);
        }
        assert!((mul_from_percent(50.0) - 0.125).abs() < 1e-9);
        assert_eq!(mul_from_percent(150.0), 1.0);
    }

    #[test]
    fn output_time_reads_well() {
        assert_eq!(short_timecode("00:12:34.567"), "12:34");
        assert_eq!(short_timecode("01:02:03.004"), "01:02:03");
        assert_eq!(short_timecode(""), "");
        let rec = |paused: bool, tc: &str| output_time(true, &json!({"outputActive": true, "outputPaused": paused, "outputTimecode": tc}));
        assert_eq!(rec(false, "00:00:05.100"), (1, "REC\n00:05".to_string()));
        assert_eq!(rec(true, "02:00:00.000"), (1, "Paused\n02:00:00".to_string()));
        assert_eq!(output_time(false, &json!({"outputActive": false})), (0, "Offline".to_string()));
        assert!(is_text_kind("text_gdiplus", "text_gdiplus_v3"));
        assert!(is_text_kind("", "text_ft2_source_v2"));
        assert!(!is_text_kind("browser_source", "browser_source"));
    }

    #[test]
    fn every_action_is_in_the_manifest_and_the_other_way_round() {
        let manifest: Value = serde_json::from_str(include_str!("../manifest.json")).unwrap();
        let listed: Vec<&str> = manifest["Actions"].as_array().unwrap().iter().map(|a| name_of(a["UUID"].as_str().unwrap())).collect();
        assert_eq!(listed, ACTIONS);
        for a in manifest["Actions"].as_array().unwrap() {
            let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(a["PropertyInspectorPath"].as_str().unwrap());
            assert!(page.is_file(), "{}", page.display());
        }
    }
}
