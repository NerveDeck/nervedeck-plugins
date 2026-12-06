//! The wiring every plugin here repeats, over the SDK's `SingletonAction`: what an action does when
//! pressed or turned, what its key or dial shows (re-read on a timer), the lists its settings page
//! asks for, and the settings' default values. Not part of the SDK, and no manifest comes from it.

use nervedeck_sdk::stream_deck::{self, actions, settings, ui};
pub use nervedeck_sdk::{json, serde_json, Error, Result, Value};
use nervedeck_sdk::{Action, DidReceiveSettingsEvent, DialDownEvent, DialRotateEvent, JsonObject, KeyDownEvent, KeyUpEvent, SendToPluginEvent, SingletonAction, WillAppearEvent};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// What a key or dial shows now. Only what changed since last time is sent.
#[derive(Clone, Default, PartialEq)]
pub struct Show {
    /// A key's state.
    pub state: Option<u32>,
    pub title: Option<String>,
    /// A key's or dial's picture: a data URI, or a file in the plugin.
    pub image: Option<String>,
    /// A dial's value text.
    pub value: Option<String>,
    /// A dial's bar, 0–100.
    pub level: Option<f64>,
    /// Flash a key's OK mark (for `Act::answer`).
    pub ok: bool,
}

impl Show {
    pub fn state(on: impl Into<u32>) -> Self {
        Show { state: Some(on.into()), ..Default::default() }
    }
    pub fn title(title: impl Into<String>) -> Self {
        Show { title: Some(title.into()), ..Default::default() }
    }
    pub fn value(value: impl Into<String>) -> Self {
        Show { value: Some(value.into()), ..Default::default() }
    }
    /// Name what the value is of (a dial's title, next to its number).
    pub fn titled(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
    /// A dial's percentage: the number and the bar.
    pub fn percent(level: f64) -> Self {
        Show { value: Some(format!("{:.0}%", level)), level: Some(level.clamp(0.0, 100.0)), ..Default::default() }
    }
}

type Run = Box<dyn Fn(&Value) -> Result + Send + Sync>;
type Turn = Box<dyn Fn(&Value, i64) -> Result + Send + Sync>;
type Read = Box<dyn Fn(&Value) -> Result<Show> + Send + Sync>;
type Answer = Box<dyn Fn(&Value) -> Result<Show> + Send + Sync>;
type List = Box<dyn Fn(&Value) -> Result<Vec<(String, String)>> + Send + Sync>;
type Message = Box<dyn Fn(&Value) + Send + Sync>;

/// One action's behaviour.
#[derive(Default)]
pub struct Act {
    press: Option<Run>,
    release: Option<Run>,
    turn: Option<Turn>,
    show: Option<(Duration, Read)>,
    answer: Option<Answer>,
}

impl Act {
    /// Run on key down or dial press.
    pub fn press(mut self, f: impl Fn(&Value) -> Result + Send + Sync + 'static) -> Self {
        self.press = Some(Box::new(f));
        self
    }
    /// Run on key up (hold actions).
    pub fn release(mut self, f: impl Fn(&Value) -> Result + Send + Sync + 'static) -> Self {
        self.release = Some(Box::new(f));
        self
    }
    /// Run on dial rotation, with the ticks turned.
    pub fn turn(mut self, f: impl Fn(&Value, i64) -> Result + Send + Sync + 'static) -> Self {
        self.turn = Some(Box::new(f));
        self
    }
    /// Run on key down or dial press, and show its result on that key or dial until the next reading.
    pub fn answer(mut self, f: impl Fn(&Value) -> Result<Show> + Send + Sync + 'static) -> Self {
        self.answer = Some(Box::new(f));
        self
    }
    /// What it shows, read when it appears, after any press or turn, and then every `every`.
    pub fn show(mut self, every: Duration, f: impl Fn(&Value) -> Result<Show> + Send + Sync + 'static) -> Self {
        self.show = Some((every, Box::new(f)));
        self
    }
}

/// A placed key or dial as the timer sees it.
#[derive(Default)]
struct Placed {
    sent: Show,
    due: Option<Instant>,
    reading: bool,
}

struct Kit {
    prefix: String,
    actions: HashMap<String, Act>,
    lists: HashMap<String, List>,
    message: Option<Message>,
    defaults: Value,
    /// (field on the settings page, name in the OS credential store)
    secrets: Vec<(String, String)>,
}

static KIT: OnceLock<Kit> = OnceLock::new();
/// The plugin-wide settings, as the app last sent them.
static GLOBAL: Mutex<Option<JsonObject>> = Mutex::new(None);

/// A plugin-wide setting; empty when unset. A tick box reads "true" or "false".
pub fn global(key: &str) -> String {
    match GLOBAL.lock().unwrap().as_ref().and_then(|g| g.get(key)) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn set_global(values: JsonObject) {
    *GLOBAL.lock().unwrap() = Some(values);
}

static PLACED: OnceLock<Mutex<HashMap<String, Placed>>> = OnceLock::new();
/// Keys held down whose release must still run, even if their settings change meanwhile.
static HELD: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn placed() -> std::sync::MutexGuard<'static, HashMap<String, Placed>> {
    PLACED.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

impl Kit {
    fn act(&self, manifest_id: &str) -> Option<(&str, &Act)> {
        let name = manifest_id.strip_prefix(self.prefix.as_str())?;
        self.actions.get_key_value(name).map(|(n, a)| (n.as_str(), a))
    }

    /// The action's settings with the defaults filled in, as its settings page shows them.
    fn settings(&self, name: &str, id: &str, mut saved: JsonObject) -> Value {
        saved.insert(CONTEXT.into(), json!(id));
        with_defaults(saved, &self.defaults[name])
    }
}

const CONTEXT: &str = "_context";

/// Which placed key or dial these settings belong to, for actions that remember something per place.
pub fn context(settings: &Value) -> &str {
    settings[CONTEXT].as_str().unwrap_or("")
}

fn with_defaults(mut saved: JsonObject, defaults: &Value) -> Value {
    for (key, value) in defaults.as_object().into_iter().flatten() {
        if saved.get(key).is_none_or(Value::is_null) {
            saved.insert(key.clone(), value.clone());
        }
    }
    Value::Object(saved)
}

fn failed(action: &Action, name: &str, error: &Error) {
    stream_deck::logger().warn(format!("{name}: {}", error.message()));
    match action {
        Action::Key(key) => key.show_alert(),
        Action::Dial(dial) => dial.show_alert(),
        Action::NeoInfobar(_) => {}
    }
}

fn send(action: &Action, show: &Show, before: &Show) {
    let changed = |new: &Option<String>, old: &Option<String>| new.clone().filter(|_| new != old);
    match action {
        Action::Key(key) => {
            if show.ok {
                key.show_ok();
            }
            if let Some(state) = show.state.filter(|_| show.state != before.state) {
                key.set_state(state);
            }
            if show.title != before.title {
                key.set_title(show.title.as_deref());
            }
            if show.image != before.image {
                key.set_image(show.image.as_deref());
            }
        }
        Action::Dial(dial) => {
            let mut feedback = JsonObject::new();
            if let Some(value) = changed(&show.value, &before.value).or_else(|| changed(&show.title, &before.title)) {
                feedback.insert("value".into(), json!(value));
            }
            // Beside a value, the title names what the value is of.
            if let Some(title) = changed(&show.title, &before.title).filter(|_| show.value.is_some()) {
                feedback.insert("title".into(), json!(title));
            }
            if let Some(level) = show.level.filter(|_| show.level != before.level) {
                feedback.insert("indicator".into(), json!({"value": level}));
            }
            if let Some(image) = changed(&show.image, &before.image) {
                feedback.insert("icon".into(), json!(image));
            }
            if !feedback.is_empty() {
                dial.set_feedback(feedback);
            }
        }
        Action::NeoInfobar(_) => {}
    }
}

/// Read what `action` shows, away from the event thread: a reading may take seconds.
fn read(action: Action) {
    let Some(kit) = KIT.get() else { return };
    let Some((name, act)) = kit.act(action.manifest_id()) else { return };
    let Some((every, f)) = &act.show else { return };
    {
        let mut all = placed();
        let Some(entry) = all.get_mut(action.id()) else { return };
        if entry.reading {
            // Look again as soon as the reading under way is done.
            entry.due = None;
            return;
        }
        entry.reading = true;
        entry.due = Some(Instant::now() + *every);
    }
    std::thread::spawn(move || {
        let shown = action.get_settings().and_then(|saved| f(&kit.settings(name, action.id(), saved)));
        let mut all = placed();
        let Some(entry) = all.get_mut(action.id()) else { return };
        entry.reading = false;
        match shown {
            Ok(show) => {
                send(&action, &show, &entry.sent);
                entry.sent = show;
            }
            Err(e) => stream_deck::logger().debug(format!("{name}: {}", e.message())),
        }
    });
}

/// The line under a settings page's connection fields (`data-status`).
pub fn status(text: &str) {
    ui::send_to_property_inspector(json!({"event": "status", "text": text}));
}

/// Re-read everything on screen: one action's press often changes what others show.
pub fn refresh() {
    for action in actions::all() {
        read(action);
    }
}

fn press(action: &Action, saved: JsonObject, desired: Option<u32>) {
    let Some(kit) = KIT.get() else { return };
    let Some((name, act)) = kit.act(action.manifest_id()) else { return };
    let Some(answer) = &act.answer else {
        return run(action, saved, desired, |act, s| act.press.as_ref().map(|f| f(s)));
    };
    match answer(&kit.settings(name, action.id(), saved)) {
        Ok(show) => {
            if let Some(entry) = placed().get_mut(action.id()) {
                // Sent whole: the same dice roll twice is still worth showing.
                send(action, &show, &Show::default());
                entry.sent = show;
            }
        }
        Err(e) => failed(action, name, &e),
    }
}

fn run(action: &Action, saved: JsonObject, desired: Option<u32>, pick: impl Fn(&Act, &Value) -> Option<Result>) {
    let Some(kit) = KIT.get() else { return };
    let Some((name, act)) = kit.act(action.manifest_id()) else { return };
    let settings = kit.settings(name, action.id(), saved);
    // A multi-action asks for a state rather than a flip: nothing to do if it is already there.
    if let (Some(want), Some((_, f))) = (desired, &act.show) {
        if f(&settings).ok().and_then(|s| s.state) == Some(want) {
            return;
        }
    }
    if let Some(Err(e)) = pick(act, &settings) {
        failed(action, name, &e);
    }
    // The app may have flipped the key's picture itself: send the state again.
    if let Some(entry) = placed().get_mut(action.id()) {
        entry.sent.state = None;
    }
    refresh();
}

struct Wired(String);

impl SingletonAction for Wired {
    fn manifest_id(&self) -> &str {
        &self.0
    }
    fn on_will_appear(&self, ev: WillAppearEvent) {
        placed().insert(ev.action.id().to_string(), Placed::default());
        read(ev.action);
    }
    fn on_will_disappear(&self, ev: nervedeck_sdk::WillDisappearEvent) {
        placed().remove(ev.action.id());
    }
    fn on_did_receive_settings(&self, ev: DidReceiveSettingsEvent) {
        if let Some(entry) = placed().get_mut(ev.action.id()) {
            // What was set under the old settings goes; the next reading sets it again.
            if let Action::Key(key) = &ev.action {
                if entry.sent.title.is_some() {
                    key.set_title(None);
                }
                if entry.sent.image.is_some() {
                    key.set_image(None);
                }
            }
            entry.sent = Show::default();
        }
        read(ev.action);
    }
    fn on_key_down(&self, ev: KeyDownEvent) {
        let action = Action::Key(ev.action);
        HELD.lock().unwrap().get_or_insert_with(HashSet::new).insert(action.id().to_string());
        press(&action, ev.payload.settings, ev.payload.user_desired_state);
    }
    fn on_key_up(&self, ev: KeyUpEvent) {
        let action = Action::Key(ev.action);
        if HELD.lock().unwrap().get_or_insert_with(HashSet::new).remove(action.id()) {
            run(&action, ev.payload.settings, None, |act, s| act.release.as_ref().map(|f| f(s)));
        }
    }
    fn on_dial_down(&self, ev: DialDownEvent) {
        press(&Action::Dial(ev.action), ev.payload.settings, None);
    }
    fn on_dial_rotate(&self, ev: DialRotateEvent) {
        let ticks = ev.payload.ticks.unwrap_or(0);
        run(&Action::Dial(ev.action), ev.payload.settings, None, |act, s| act.turn.as_ref().map(|f| f(s, ticks)));
    }
    fn on_send_to_plugin(&self, ev: SendToPluginEvent) {
        from_page(&ev.action, &ev.payload);
    }
}

fn from_page(action: &Action, message: &Value) {
    let Some(kit) = KIT.get() else { return };
    let Some((name, _)) = kit.act(action.manifest_id()) else { return };
    let event = message["event"].as_str().unwrap_or("");
    if event == "setSecret" {
        let field = message["name"].as_str().unwrap_or("");
        if let Some((_, stored)) = kit.secrets.iter().find(|(f, _)| f == field) {
            keep(stored, message["value"].as_str().unwrap_or(""));
            refresh();
            return;
        }
    }
    let Some(list) = kit.lists.get(event) else {
        if let Some(f) = &kit.message {
            f(message);
        }
        return;
    };
    let found = action.get_settings().and_then(|saved| list(&kit.settings(name, action.id(), saved)));
    let items: Vec<Value> = match found {
        Ok(items) => items.into_iter().map(|(value, label)| json!({"value": value, "label": label})).collect(),
        Err(e) => {
            stream_deck::logger().warn(format!("{event}: {}", e.message()));
            vec![]
        }
    };
    ui::send_to_property_inspector(json!({"event": event, "items": items}));
}

#[cfg(feature = "secrets")]
fn keep(name: &str, value: &str) {
    if let Err(e) = nervedeck_sdk::secrets::set(name, value) {
        stream_deck::logger().error(format!("could not save {name}: {e}"));
    }
}
#[cfg(not(feature = "secrets"))]
fn keep(_: &str, _: &str) {}

/// A plugin's actions, by the last part of their UUIDs.
pub struct Plugin(Kit);

impl Plugin {
    /// `uuid` is the plugin's; `defaults` is its `defaults.json` (`{action: {setting: value}}`).
    pub fn new(uuid: &str, defaults: &str) -> Self {
        let defaults = nervedeck_sdk::serde_json::from_str(defaults).unwrap_or_default();
        Plugin(Kit { prefix: format!("{uuid}."), actions: HashMap::new(), lists: HashMap::new(), message: None, defaults, secrets: vec![] })
    }
    pub fn action(mut self, name: &str, act: Act) -> Self {
        self.0.actions.insert(name.to_string(), act);
        self
    }
    /// A list the settings page asks for by `id`; `f` gets the action's settings.
    pub fn list(mut self, id: &str, f: impl Fn(&Value) -> Result<Vec<(String, String)>> + Send + Sync + 'static) -> Self {
        self.0.lists.insert(id.to_string(), Box::new(f));
        self
    }
    /// Anything else the settings page sends.
    pub fn message(mut self, f: impl Fn(&Value) + Send + Sync + 'static) -> Self {
        self.0.message = Some(Box::new(f));
        self
    }
    /// A password or token field of the settings page, kept in the credential store as `stored`
    /// (needs the `secrets` feature).
    pub fn secret(mut self, field: &str, stored: &str) -> Self {
        self.0.secrets.push((field.to_string(), stored.to_string()));
        self
    }
    /// The actions registered here, in the order of their names.
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.0.actions.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Register, connect, run until the app closes the connection.
    pub fn run(self) -> Result {
        let kit = KIT.get_or_init(|| self.0);
        for name in kit.actions.keys() {
            actions::register_action(Wired(format!("{}{name}", kit.prefix)))?;
        }
        settings::on_did_receive_global_settings(|ev| {
            set_global(ev.settings);
            refresh();
        });
        stream_deck::connect()?;
        match settings::get_global_settings() {
            Ok(values) => set_global(values),
            Err(e) => stream_deck::logger().warn(format!("no global settings: {e}")),
        }
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(250));
            let now = Instant::now();
            let due: Vec<String> = placed().iter().filter(|(_, p)| !p.reading && p.due.is_none_or(|d| d <= now)).map(|(id, _)| id.clone()).collect();
            due.iter().filter_map(|id| actions::get_action_by_id(id)).for_each(read);
        });
        stream_deck::wait();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_fill_only_what_was_never_set() {
        let saved = json!({"step": "10", "app": null}).as_object().unwrap().clone();
        let filled = with_defaults(saved, &json!({"step": "5", "app": "__foreground__", "preset": "75"}));
        assert_eq!(filled, json!({"step": "10", "app": "__foreground__", "preset": "75"}));
    }
}
