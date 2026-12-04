//! Clocks plugin: a clock for any time zone, a countdown timer (optionally written to
//! a text file for OBS), a Pomodoro timer and a stopwatch. Time zones come from the OS database
//! (macOS) or a bundled one (Windows).

use nervedeck_sdk::stream_deck::{self, actions, ui};
use nervedeck_sdk::*;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CLOCK: &str = "com.nervedeck.clocks.clock";
const TIMER: &str = "com.nervedeck.clocks.timer";
const POMODORO: &str = "com.nervedeck.clocks.pomodoro";
const CONTROL: &str = "com.nervedeck.clocks.pomodoro-control";
const STOPWATCH: &str = "com.nervedeck.clocks.stopwatch";

const LOCAL: &str = "__local__";

fn now_in(zone: &str) -> Result<jiff::Zoned> {
    let now = jiff::Zoned::now();
    if zone.is_empty() || zone == LOCAL {
        return Ok(now);
    }
    now.in_tz(zone).map_err(|_| Error::msg(format!("Unknown time zone \"{zone}\"")))
}

/// "21:05" or "9:05 PM", optionally with "Tue 3 Nov".
fn clock_text(t: &jiff::Zoned, twelve_hour: bool, date: bool) -> String {
    let time = if twelve_hour { t.strftime("%-I:%M %p").to_string() } else { t.strftime("%H:%M").to_string() };
    if date {
        format!("{time} · {}", t.strftime("%a %-d %b"))
    } else {
        time
    }
}

/// The city part of an IANA name: "America/New_York" → "New York".
fn city(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

fn fmt(t: &jiff::Zoned, inputs: &Value) -> String {
    // Checkbox values arrive as a bool, or as "true" from older hosts.
    let date = inputs["date"] == true || inputs["date"] == "true";
    clock_text(t, inputs["format"] == "12", date)
}

/// mm:ss, or h:mm:ss from an hour up.
fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// "5m", "90s", "1h30m", "10:00", "1:30:00", or a bare number of minutes.
fn parse_duration(text: &str) -> Option<Duration> {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    if t.contains(':') {
        let parts: Vec<u64> = t.split(':').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
        let secs = parts.iter().fold(0, |acc, p| acc * 60 + p);
        return (parts.len() <= 3 && secs > 0).then(|| Duration::from_secs(secs));
    }
    if let Ok(mins) = t.parse::<f64>() {
        return (mins > 0.0).then(|| Duration::from_secs_f64(mins * 60.0));
    }
    let (mut secs, mut num) = (0u64, String::new());
    for c in t.chars().filter(|c| !c.is_whitespace()) {
        match c {
            '0'..='9' => num.push(c),
            'h' | 'm' | 's' => {
                let n: u64 = num.parse().ok()?;
                secs += n * match c {
                    'h' => 3600,
                    'm' => 60,
                    _ => 1,
                };
                num.clear();
            }
            _ => return None,
        }
    }
    (num.is_empty() && secs > 0).then(|| Duration::from_secs(secs))
}

/// What a key or dial shows now.
#[derive(Clone, PartialEq, Debug, Default)]
struct Face {
    title: String,
    /// A picture in `icons/keys`; `None` leaves the key's own.
    image: Option<&'static str>,
}

impl Face {
    fn text(title: impl Into<String>) -> Self {
        Face { title: title.into(), image: None }
    }
    fn new(title: impl Into<String>, image: &'static str) -> Self {
        Face { title: title.into(), image: Some(image) }
    }
    fn error(e: Error) -> Self {
        Face::text(fit(e.message(), 12))
    }
}

fn clock_face(settings: &Value) -> Result<Face> {
    let zone = settings["zone"].as_str().unwrap_or("");
    let text = fmt(&now_in(zone)?, settings);
    let name = settings["name"].as_str().unwrap_or("").trim();
    let name = if !name.is_empty() { name.to_string() } else if zone.is_empty() || zone == LOCAL { String::new() } else { city(zone) };
    // A key is narrow: the name goes above the time.
    Ok(Face::text(if name.is_empty() { text } else { format!("{}\n{text}", fit(name, 10)) }))
}

/// A running or paused countdown / stopwatch, per placed key.
#[derive(Clone, Copy, Default)]
struct Watch {
    /// Time counted before the current run.
    banked: Duration,
    /// When the current run started (None = paused / not started).
    since: Option<Instant>,
}

impl Watch {
    fn elapsed(&self) -> Duration {
        self.elapsed_at(Instant::now())
    }
    fn elapsed_at(&self, now: Instant) -> Duration {
        self.banked + self.since.map_or(Duration::ZERO, |s| now.saturating_duration_since(s))
    }
    fn running(&self) -> bool {
        self.since.is_some()
    }
    fn toggle(&mut self) {
        match self.since.take() {
            Some(s) => self.banked += s.elapsed(),
            None => self.since = Some(Instant::now()),
        }
    }
}

static WATCHES: Mutex<Option<HashMap<String, Watch>>> = Mutex::new(None);

fn watch(iid: &str) -> Watch {
    WATCHES.lock().unwrap().as_ref().and_then(|m| m.get(iid)).copied().unwrap_or_default()
}

fn set_watch(iid: &str, w: Watch) {
    WATCHES.lock().unwrap().get_or_insert_with(HashMap::new).insert(iid.into(), w);
}

fn timer_length(inputs: &Value) -> Result<Duration> {
    parse_duration(inputs["length"].as_str().unwrap_or("")).ok_or_else(|| Error::msg("Set a length like 5m, 90s or 1:30:00"))
}

/// Whether a countdown has run out.
fn timer_done(iid: &str, inputs: &Value) -> Result<bool> {
    Ok(watch(iid).elapsed() >= timer_length(inputs)?)
}

/// Countdown key face: remaining time, or "Time up" when it ran out.
fn timer_face(iid: &str, inputs: &Value) -> Result<Face> {
    let total = timer_length(inputs)?;
    let w = watch(iid);
    let left = total.saturating_sub(w.elapsed());
    Ok(if left.is_zero() {
        Face::new("Time up", "bell-ring")
    } else if w.running() {
        // Round up so it shows 00:01 during its last second, not 00:00.
        Face::new(duration_text(left + Duration::from_millis(999)), "timer")
    } else if w.elapsed().is_zero() {
        Face::new(duration_text(total), "timer")
    } else {
        Face::new(format!("{} ⏸", duration_text(left + Duration::from_millis(999))), "timer-off")
    })
}

/// The countdown's text for its file: "mm:ss" (minutes past 59 allowed), "hh:mm:ss", or the
/// tile's own style (mm:ss, h:mm:ss from an hour up). At zero, the end text if one is set.
fn file_text(left: Duration, format: &str, end_text: &str) -> String {
    if left.is_zero() && !end_text.is_empty() {
        return end_text.to_string();
    }
    let s = left.as_secs();
    match format {
        "mmss" => format!("{:02}:{:02}", s / 60, s % 60),
        "hhmmss" => format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
        _ => duration_text(left),
    }
}

/// Where a countdown writes its text: the path from settings (relative = inside the plugin's data
/// folder), or `countdown.txt` in the data folder.
fn timer_file(inputs: &Value) -> std::path::PathBuf {
    let p = inputs["file_path"].as_str().unwrap_or("").trim();
    let dir = nervedeck_sdk::data_dir();
    if p.is_empty() {
        dir.join("countdown.txt")
    } else {
        let p = std::path::Path::new(p);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            dir.join(p)
        }
    }
}

/// Last text written per file, so a file is rewritten only when its text changes.
static WRITTEN: Mutex<Option<HashMap<std::path::PathBuf, String>>> = Mutex::new(None);

/// Write the countdown's remaining time to its file (when "Write to a text file" is on).
/// Written to a temporary file first and renamed, so OBS never reads a half-written file.
fn write_timer_file(iid: &str, inputs: &Value) -> Result<()> {
    if !(inputs["to_file"] == true || inputs["to_file"] == "true") {
        return Ok(());
    }
    let total = timer_length(inputs)?;
    let w = watch(iid);
    let mut left = total.saturating_sub(w.elapsed());
    if !left.is_zero() && !w.elapsed().is_zero() {
        left += Duration::from_millis(999); // like the tile: 00:01 during the last second
    }
    let text = file_text(left, inputs["file_format"].as_str().unwrap_or(""), inputs["end_text"].as_str().unwrap_or(""));
    let path = timer_file(inputs);
    let mut written = WRITTEN.lock().unwrap();
    let written = written.get_or_insert_with(HashMap::new);
    if written.get(&path) == Some(&text) && path.exists() {
        return Ok(());
    }
    let fail = |e: std::io::Error| Error::msg(format!("Can't write {}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = path.with_extension("nervedeck-tmp");
    std::fs::write(&tmp, &text).map_err(fail)?;
    std::fs::rename(&tmp, &path).map_err(fail)?;
    written.insert(path, text);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Phase {
    #[default]
    Work,
    Short,
    Long,
}

/// Pomodoro settings read from the key's inputs.
struct PomoConfig {
    work: Duration,
    short: Duration,
    long: Duration,
    /// A long break after every N work sessions.
    every: u32,
    /// Start the next phase on its own when one ends.
    auto: bool,
}

impl PomoConfig {
    fn from_inputs(inputs: &Value) -> Result<Self> {
        let len = |key: &str, default: u64, what: &str| match inputs[key].as_str().map(str::trim) {
            None | Some("") => Ok(Duration::from_secs(default * 60)),
            Some(t) => parse_duration(t).ok_or_else(|| Error::msg(format!("Set the {what} length like 25m, 90s or 1:30:00"))),
        };
        let every = match &inputs["every"] {
            Value::Number(n) => n.as_u64(),
            Value::String(s) if s.trim().is_empty() => Some(4),
            Value::String(s) => s.trim().parse().ok(),
            _ => Some(4),
        }
        .filter(|n| (1..=99).contains(n))
        .ok_or_else(|| Error::msg("Set \"Long break every\" to a number of work sessions, like 4"))?;
        Ok(PomoConfig {
            work: len("work", 25, "work")?,
            short: len("short", 5, "short break")?,
            long: len("long", 15, "long break")?,
            every: every as u32,
            auto: inputs["auto"] == true || inputs["auto"] == "true",
        })
    }
    fn length(&self, p: Phase) -> Duration {
        match p {
            Phase::Work => self.work,
            Phase::Short => self.short,
            Phase::Long => self.long,
        }
    }
}

/// One Pomodoro key: the current phase, its watch and the work sessions completed.
#[derive(Clone, Copy, Default, Debug)]
struct Pomo {
    phase: Phase,
    watch: Watch,
    /// Work sessions completed (shown on the key).
    done: u32,
    /// The previous phase just ended and this one waits for a press (no auto-start).
    alert: bool,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").field("banked", &self.banked).field("running", &self.since.is_some()).finish()
    }
}

impl Pomo {
    /// Move to the next phase; `completed` counts a finished work session. After work comes a
    /// long break every `every`-th session (a skipped one still takes its place in the cycle),
    /// else a short one; after a break comes work. `start_next` starts the next phase then.
    fn finish(&mut self, cfg: &PomoConfig, completed: bool, start_next: Option<Instant>) {
        self.phase = if self.phase == Phase::Work {
            if completed {
                self.done += 1;
            }
            let nth = if completed { self.done } else { self.done + 1 };
            if nth % cfg.every == 0 {
                Phase::Long
            } else {
                Phase::Short
            }
        } else {
            Phase::Work
        };
        self.watch = Watch { banked: Duration::ZERO, since: start_next };
        self.alert = start_next.is_none() && completed;
    }
    /// Advance past phases that ran out by `now` (several when auto-start is on and the plugin
    /// was asleep). Returns whether a phase ended.
    fn advance(&mut self, cfg: &PomoConfig, now: Instant) -> bool {
        let mut ended = false;
        for _ in 0..100 {
            let len = cfg.length(self.phase);
            let elapsed = self.watch.elapsed_at(now);
            if !self.watch.running() || elapsed < len {
                break;
            }
            ended = true;
            // With auto-start the next phase starts where this one ended, not at this tick.
            let next_start = cfg.auto.then(|| now.checked_sub(elapsed - len).unwrap_or(now));
            self.finish(cfg, true, next_start);
        }
        ended
    }
    /// Press: start / pause; after a phase ended (no auto-start), start the next one.
    fn press(&mut self, now: Instant) {
        if self.alert {
            self.alert = false;
            self.watch = Watch { banked: Duration::ZERO, since: Some(now) };
            return;
        }
        match self.watch.since.take() {
            Some(s) => self.watch.banked += now.saturating_duration_since(s),
            None => self.watch.since = Some(now),
        }
    }
    /// Skip to the next phase (a skipped work session isn't counted); it waits for a press
    /// unless the current one was running.
    fn skip(&mut self, cfg: &PomoConfig, now: Instant) {
        let running = self.watch.running();
        self.finish(cfg, false, running.then_some(now));
        self.alert = false;
    }
}

static POMOS: Mutex<Option<HashMap<String, Pomo>>> = Mutex::new(None);

fn with_pomo<T>(iid: &str, f: impl FnOnce(&mut Pomo) -> T) -> T {
    let mut all = POMOS.lock().unwrap();
    f(all.get_or_insert_with(HashMap::new).entry(iid.to_string()).or_default())
}

fn phase_name(p: Phase) -> &'static str {
    match p {
        Phase::Work => "Focus",
        Phase::Short => "Break",
        Phase::Long => "Long break",
    }
}

/// Pomodoro key face: phase, time left and completed work sessions ("✓2").
fn pomo_face(p: &Pomo, cfg: &PomoConfig, now: Instant) -> Face {
    let count = if p.done > 0 { format!(" ✓{}", p.done) } else { String::new() };
    let len = cfg.length(p.phase);
    let left = len.saturating_sub(p.watch.elapsed_at(now));
    let icon = if p.phase == Phase::Work { "timer" } else { "coffee" };
    if p.alert {
        let what = if p.phase == Phase::Work { "Focus time" } else { "Break time" };
        return Face::new(format!("{what}{count}"), "bell-ring");
    }
    if p.watch.running() {
        Face::new(format!("{} {}{count}", phase_name(p.phase), duration_text(left + Duration::from_millis(999))), icon)
    } else if p.watch.elapsed_at(now).is_zero() {
        Face::new(format!("{} {}{count}", phase_name(p.phase), duration_text(len)), icon)
    } else {
        Face::new(format!("{} {} ⏸{count}", phase_name(p.phase), duration_text(left + Duration::from_millis(999))), "timer-off")
    }
}

fn stopwatch_face(iid: &str) -> Face {
    let w = watch(iid);
    let text = duration_text(w.elapsed());
    match (w.running(), w.elapsed().is_zero()) {
        (true, _) => Face::new(text, "timer"),
        (false, true) => Face::new("00:00", "timer-reset"),
        (false, false) => Face::new(format!("{text} ⏸"), "timer-off"),
    }
}

/// What each placed action was last sent, so it is only sent changes.
static SHOWN: Mutex<Option<HashMap<String, Face>>> = Mutex::new(None);

/// Bring one placed action up to date.
fn render(action: &Action) {
    let id = action.id();
    let settings = || action.get_settings().map(Value::Object);
    let face = match action.manifest_id() {
        CLOCK => settings().and_then(|s| clock_face(&s)),
        TIMER => settings().and_then(|s| {
            remember_file_timer(id, &s);
            write_timer_file(id, &s)?;
            timer_face(id, &s)
        }),
        POMODORO => settings().and_then(|s| {
            let cfg = PomoConfig::from_inputs(&s)?;
            let now = Instant::now();
            Ok(with_pomo(id, |p| {
                p.advance(&cfg, now);
                pomo_face(p, &cfg, now)
            }))
        }),
        STOPWATCH => Ok(stopwatch_face(id)),
        _ => return,
    }
    .unwrap_or_else(Face::error);
    let before = SHOWN.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.to_string(), face.clone());
    if before.as_ref() == Some(&face) {
        return;
    }
    let new_title = before.as_ref().is_none_or(|b| b.title != face.title);
    // The picture changes far less often than the time, so it is sent only when it does.
    let image = face.image.filter(|i| before.as_ref().is_none_or(|b| b.image != Some(i))).map(|i| format!("icons/keys/{i}"));
    if let Action::Key(key) = action {
        if new_title {
            key.set_title(Some(&face.title));
        }
        if let Some(image) = image {
            key.set_image(Some(&image));
        }
    }
}

/// Timers that write their countdown to a file, by action id: a stream overlay reads the file, so
/// it goes on while the key is not on screen.
static FILE_TIMERS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

fn remember_file_timer(id: &str, settings: &Value) {
    let mut timers = FILE_TIMERS.lock().unwrap();
    let timers = timers.get_or_insert_with(HashMap::new);
    if settings["to_file"] == true || settings["to_file"] == "true" {
        timers.insert(id.to_string(), settings.clone());
    } else {
        timers.remove(id);
    }
}

/// The files of the timers that are not on screen (the ones that are, are written as they draw).
fn write_hidden_timers() {
    let timers = FILE_TIMERS.lock().unwrap().clone().unwrap_or_default();
    for (id, settings) in timers.iter().filter(|(id, _)| actions::get_action_by_id(id).is_none()) {
        // A failure shows on the key when it is next drawn.
        let _ = write_timer_file(id, settings);
    }
}

/// Render as if nothing had been sent: the key just appeared, or its settings changed.
fn redraw(action: &Action) {
    if let Some(shown) = SHOWN.lock().unwrap().as_mut() {
        shown.remove(action.id());
    }
    render(action);
}

/// Redraw a placed key right after a press.
fn pressed(id: &str) {
    if let Some(action) = actions::get_action_by_id(id) {
        render(&action);
    }
}

/// The events every drawn action shares: draw on appearing and after a change of settings.
macro_rules! drawn {
    () => {
        fn on_will_appear(&self, ev: WillAppearEvent) {
            redraw(&ev.action);
        }
        fn on_did_receive_settings(&self, ev: DidReceiveSettingsEvent) {
            redraw(&ev.action);
        }
    };
}

/// Answer the inspector's time-zone list.
fn send_zones(ev: &SendToPluginEvent) {
    if ev.payload["event"] != "get-zones" {
        return;
    }
    let mut zones: Vec<String> = jiff::tz::db().available().map(|n| n.to_string()).filter(|n| n.contains('/') && !n.starts_with("Etc/")).collect();
    zones.sort();
    let mut items = vec![json!({"value": LOCAL, "label": "This computer's time zone"})];
    items.extend(zones.into_iter().map(|z| json!({"value": z, "label": z.replace('_', " ")})));
    ui::send_to_property_inspector(json!({"event": "get-zones", "items": items}));
}

struct Clock;

impl SingletonAction for Clock {
    fn manifest_id(&self) -> &str {
        CLOCK
    }
    drawn!();
    fn on_send_to_plugin(&self, ev: SendToPluginEvent) {
        send_zones(&ev);
    }
}

struct Timer;

impl SingletonAction for Timer {
    fn manifest_id(&self) -> &str {
        TIMER
    }
    drawn!();
    /// Press: start / pause; once it has run out, press resets it.
    fn on_key_down(&self, ev: KeyDownEvent) {
        let id = ev.action.id();
        let settings = Value::Object(ev.payload.settings);
        let Ok(done) = timer_done(id, &settings) else { return ev.action.show_alert() };
        let mut w = watch(id);
        if done {
            w = Watch::default();
        } else {
            w.toggle();
        }
        set_watch(id, w);
        pressed(id);
    }
}

struct PomodoroKey;

impl SingletonAction for PomodoroKey {
    fn manifest_id(&self) -> &str {
        POMODORO
    }
    drawn!();
    /// Press: start / pause; when a phase ended, start the next one.
    fn on_key_down(&self, ev: KeyDownEvent) {
        let id = ev.action.id();
        let Ok(cfg) = PomoConfig::from_inputs(&Value::Object(ev.payload.settings)) else { return ev.action.show_alert() };
        let now = Instant::now();
        with_pomo(id, |p| {
            p.advance(&cfg, now);
            p.press(now);
        });
        pressed(id);
    }
}

struct PomodoroControl;

impl SingletonAction for PomodoroControl {
    fn manifest_id(&self) -> &str {
        CONTROL
    }
    /// Skip or reset every placed Pomodoro with the same name.
    fn on_key_down(&self, ev: KeyDownEvent) {
        let name = |s: &JsonObject| s.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let wanted = name(&ev.payload.settings);
        let reset = ev.payload.settings.get("op").and_then(Value::as_str) == Some("reset");
        let now = Instant::now();
        let mut found = false;
        for action in actions::all().into_iter().filter(|a| a.manifest_id() == POMODORO) {
            let Ok(settings) = action.get_settings() else { continue };
            if name(&settings) != wanted {
                continue;
            }
            let Ok(cfg) = PomoConfig::from_inputs(&Value::Object(settings)) else { continue };
            found = true;
            with_pomo(action.id(), |p| {
                p.advance(&cfg, now);
                if reset {
                    *p = Pomo::default();
                } else {
                    p.skip(&cfg, now);
                }
            });
            render(&action);
        }
        if !found {
            ev.action.show_alert();
        }
    }
}

struct Stopwatch;

impl SingletonAction for Stopwatch {
    fn manifest_id(&self) -> &str {
        STOPWATCH
    }
    drawn!();
    /// Press: start → stop → reset.
    fn on_key_down(&self, ev: KeyDownEvent) {
        let id = ev.action.id();
        let mut w = watch(id);
        if !w.running() && !w.elapsed().is_zero() {
            w = Watch::default();
        } else {
            w.toggle();
        }
        set_watch(id, w);
        pressed(id);
    }
}

fn main() -> Result {
    actions::register_action(Clock)?;
    actions::register_action(Timer)?;
    actions::register_action(PomodoroKey)?;
    actions::register_action(PomodoroControl)?;
    actions::register_action(Stopwatch)?;
    stream_deck::connect()?;
    // Titles change at most once a second; only changes are sent.
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(250));
        actions::all().iter().for_each(render);
        write_hidden_timers();
    });
    stream_deck::wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("5m"), Some(Duration::from_secs(300)));
        assert_eq!(parse_duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("1h 30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("10:00"), Some(Duration::from_secs(600)));
        assert_eq!(parse_duration("1:30:00"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("2.5"), Some(Duration::from_secs(150)));
        for bad in ["", "0", "abc", "5x", "1:2:3:4", "5m3", "0:00"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
        assert_eq!(duration_text(Duration::from_secs(65)), "01:05");
        assert_eq!(duration_text(Duration::from_secs(3725)), "1:02:05");
    }

    #[test]
    fn zones_and_formats() {
        let t = jiff::civil::date(2026, 11, 3).at(21, 5, 0, 0).in_tz("Asia/Kolkata").unwrap();
        assert_eq!(clock_text(&t, false, false), "21:05");
        assert_eq!(clock_text(&t, true, true), "9:05 PM · Tue 3 Nov");
        assert_eq!(city("America/New_York"), "New York");
        assert!(now_in("Not/AZone").is_err());
        // DST: New York is UTC-4 in July and UTC-5 in January.
        let ny = |m| jiff::civil::date(2026, m, 1).at(12, 0, 0, 0).in_tz("America/New_York").unwrap().offset().seconds() / 3600;
        assert_eq!((ny(7), ny(1)), (-4, -5));
    }

    #[test]
    fn watch_pauses_and_resumes() {
        let mut w = Watch::default();
        assert!(!w.running() && w.elapsed().is_zero());
        w.toggle();
        std::thread::sleep(Duration::from_millis(30));
        w.toggle();
        let paused = w.elapsed();
        assert!(paused >= Duration::from_millis(30) && !w.running());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(w.elapsed(), paused, "a paused watch does not count");
    }

    fn cfg(auto: bool) -> PomoConfig {
        PomoConfig::from_inputs(&json!({"work": "10s", "short": "2s", "long": "5s", "every": "2", "auto": auto})).unwrap()
    }

    #[test]
    fn pomodoro_config() {
        let c = PomoConfig::from_inputs(&json!({})).unwrap();
        assert_eq!((c.work, c.short, c.long, c.every, c.auto), (Duration::from_secs(1500), Duration::from_secs(300), Duration::from_secs(900), 4, false));
        assert!(PomoConfig::from_inputs(&json!({"every": "0"})).is_err());
        assert!(PomoConfig::from_inputs(&json!({"work": "abc"})).is_err());
        assert_eq!(PomoConfig::from_inputs(&json!({"every": 3})).unwrap().every, 3);
    }

    #[test]
    fn pomodoro_phases_wait_for_a_press() {
        let c = cfg(false);
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        let mut p = Pomo::default();
        p.press(t0);
        assert!(!p.advance(&c, s(9)));
        assert!(p.advance(&c, s(11)));
        assert_eq!((p.phase, p.done, p.alert, p.watch.running()), (Phase::Short, 1, true, false));
        assert_eq!(pomo_face(&p, &c, s(11)).title, "Break time ✓1");
        p.press(s(12)); // start the break
        assert!(p.advance(&c, s(14)));
        assert_eq!((p.phase, p.alert), (Phase::Work, true));
        p.press(s(15));
        assert!(p.advance(&c, s(25)));
        // Second work session: a long break (every 2).
        assert_eq!((p.phase, p.done), (Phase::Long, 2));
    }

    #[test]
    fn pomodoro_auto_start_pause_skip() {
        let c = cfg(true);
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        let mut p = Pomo::default();
        p.press(t0);
        // Work ends at 10, the short break at 12: at 13 it is 1 s into the second work session.
        p.advance(&c, s(13));
        assert_eq!((p.phase, p.done, p.alert), (Phase::Work, 1, false));
        assert_eq!(p.watch.elapsed_at(s(13)), Duration::from_secs(1));
        p.press(s(13)); // pause
        assert!(!p.advance(&c, s(100)), "a paused phase never ends");
        assert!(pomo_face(&p, &c, s(100)).title.contains('⏸'));
        // Skip a paused work session: not counted, waits paused at the break's full length; it is
        // the 2nd in the cycle, so a long break.
        p.skip(&c, s(100));
        assert_eq!((p.phase, p.done, p.alert, p.watch.running()), (Phase::Long, 1, false, false));
        assert_eq!(pomo_face(&p, &c, s(100)).title, "Long break 00:05 ✓1");
    }

    #[test]
    fn countdown_file_text() {
        let d = Duration::from_secs;
        assert_eq!(file_text(d(5400), "", ""), "1:30:00");
        assert_eq!(file_text(d(5400), "mmss", ""), "90:00");
        assert_eq!(file_text(d(65), "hhmmss", ""), "00:01:05");
        assert_eq!(file_text(d(0), "mmss", ""), "00:00");
        assert_eq!(file_text(d(0), "mmss", "Starting!"), "Starting!");
    }
}
