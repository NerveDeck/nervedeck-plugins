//! The menu's conversation: what NerveDeck asks for, what the page shows and what the user does with it.
//! NerveDeck and the window are traits, so every opening runs in a test.
//!
//! One thread does all of it, one message after the other, so an opening is never half over. Rules that
//! are easy to break:
//!
//! - **A refused open is never shown**, and every `dismiss` is answered with a close: NerveDeck restarts
//!   a plugin that leaves one unanswered.
//! - **A choice that closes the menu** first takes the window away and gives the focus back, and is only
//!   then sent: it may type.
//! - **The page has to answer.** One that does not has hung, and its window would lie over the screen:
//!   the plugin ends, and NerveDeck starts it again.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use nervedeck_sdk::protocol::device::{on_demand as wire, DeviceEvent};
use serde::Deserialize;
use serde_json::{json, Value};

/// The ring: slot 0 is at the top, the others follow clockwise.
pub const PLACES: usize = 8;

/// How long the page has to say that it has loaded.
const LOAD: Duration = Duration::from_secs(20);
/// How long it has to draw, and to say what a released shortcut chose.
const ANSWER: Duration = Duration::from_millis(1500);
/// A web page keeps some of what every opening used. After this many, and then this long without one, the
/// window is made anew (WebKitGTK only: see [`Screen::GROWS`]).
const REBUILD_AFTER: u32 = 40;
const REBUILD_IDLE: Duration = Duration::from_secs(120);

const VK_BACK: u32 = 0x08;

/// What the page says.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "say", rename_all = "lowercase")]
pub enum Said {
    /// It has loaded and can draw.
    Ready,
    /// The menu of `session` is on the screen.
    Drawn { session: u64 },
    /// A click (its release) on a slot.
    Pick { session: u64, place: usize },
    /// The answer to `release`: the slot the pointer is towards, if any.
    Release { session: u64, place: Option<usize> },
    /// A click outside, on the middle, or with the right button.
    Leave { session: u64 },
    /// The wheel over a dial: positive is right.
    Turn { session: u64, place: usize, ticks: i32 },
    /// The middle button on a dial.
    Press { session: u64, place: usize, down: bool },
    /// Something is wrong in the page.
    Problem { text: String },
}

pub enum Msg {
    Host(DeviceEvent),
    Page(Said),
    /// The user moved the focus the menu had taken to another window. (It never takes it on macOS.)
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    FocusLost,
}

/// NerveDeck, as far as the menu needs it.
pub trait Host {
    fn attach(&self) -> Result<(), String>;
    fn command(&self, cmd: &str, params: Value) -> Result<Value, String>;
    fn log(&self, text: &str);
}

/// Where the menu opens on its display, as parts of it (0 to 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The pointer, or the middle where nobody knows it.
    pub at: (f64, f64),
    /// The pointer really is there: from there on, every movement is the user's.
    pub known: bool,
    /// A place the page may hear of first, although the pointer is not there.
    pub stale: Option<(f64, f64)>,
}

/// The menu's window, which covers the work area of one display.
pub trait Screen {
    /// Its page grows with every opening, so it is made anew now and then.
    const GROWS: bool;
    /// Make the window and its page (again). The page says [`Said::Ready`].
    fn build(&mut self) -> Result<(), String>;
    /// Put it on the display the pointer is on, nothing shown yet.
    fn place(&mut self) -> Place;
    /// Show it. Clicks still go through to the window below.
    fn show(&mut self);
    /// The page has drawn: clicks are the menu's.
    fn take_clicks(&mut self);
    /// Where the pointer is on it now, when the page may not have heard yet and asking is cheap.
    fn pointer(&self) -> Option<(f64, f64)>;
    /// Take it off the screen. `refocus`: the window below gets the focus back that the menu took.
    fn hide(&mut self, refocus: bool);
    fn tell(&self, what: Value);
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Slot {
    kind: String,
    /// It shows an error: pressing it clears that.
    error: bool,
}

impl Slot {
    fn read(tile: &Value) -> Slot {
        Slot { kind: tile["kind"].as_str().unwrap_or_default().to_owned(), error: !tile["error"].is_null() }
    }
}

/// The menu that is on the screen.
struct Open {
    session: u64,
    rev: u64,
    slots: Vec<Slot>,
    /// The dial that is held down.
    pressed: Option<usize>,
    /// When it was summoned.
    since: Instant,
}

impl Open {
    fn kind(&self, place: usize) -> &str {
        self.slots.get(place).map_or("", |s| &s.kind)
    }
}

/// What the page still has to say.
#[derive(Default)]
struct Owed {
    ready: bool,
    drawn: bool,
    release: bool,
}

pub struct Session<H: Host, S: Screen> {
    host: H,
    screen: S,
    attached: bool,
    open: Option<Open>,
    /// Summoned while the page was being made, and whether the shortcut was released since.
    early: Option<(wire::Summon, bool)>,
    owed: Owed,
    /// When the page's answer is overdue, or (nothing owed) the window is made anew.
    due: Option<Instant>,
    /// Keys that are down, so holding one down picks once.
    keys: HashSet<u32>,
    openings: u32,
}

/// The plugin can't go on; NerveDeck starts it again.
#[derive(Debug, PartialEq)]
pub struct Broken(pub String);

impl<H: Host, S: Screen> Session<H, S> {
    pub fn new(host: H, screen: S) -> Self {
        Session { host, screen, attached: false, open: None, early: None, owed: Owed::default(), due: None, keys: HashSet::new(), openings: 0 }
    }

    /// Runs until the plugin ends.
    pub fn run(mut self, messages: Receiver<Msg>) -> Broken {
        if let Err(broken) = self.build() {
            return broken;
        }
        loop {
            let got = match self.due {
                Some(due) => messages.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let done = match got {
                Ok(message) => {
                    self.on(message);
                    Ok(())
                }
                Err(RecvTimeoutError::Timeout) => self.overdue(),
                Err(RecvTimeoutError::Disconnected) => Err(Broken("nothing left to listen to".into())),
            };
            if let Err(broken) = done {
                self.screen.hide(true);
                return broken;
            }
        }
    }

    fn build(&mut self) -> Result<(), Broken> {
        self.openings = 0;
        self.owed = Owed { ready: true, ..Owed::default() };
        self.due = Some(Instant::now() + LOAD);
        self.screen.build().map_err(|e| Broken(format!("the menu's window can't be made: {e}")))
    }

    fn overdue(&mut self) -> Result<(), Broken> {
        let Owed { ready, drawn, release } = self.owed;
        if ready || drawn || release {
            return Err(Broken(format!("the menu's page does not answer (loaded: {}, drawn: {}, released: {})", !ready, !drawn, !release)));
        }
        self.build()
    }

    fn owe(&mut self) {
        self.due = Some(Instant::now() + ANSWER);
    }

    /// The page has answered: the clock stops once it owes nothing.
    fn settled(&mut self) {
        if !self.owed.ready && !self.owed.drawn && !self.owed.release {
            self.due = None;
        }
    }

    fn on(&mut self, message: Msg) {
        match message {
            Msg::Host(event) => self.on_host(event),
            Msg::Page(said) => self.on_page(said),
            Msg::FocusLost => self.end(false),
        }
    }

    // ── NerveDeck ───────────────────────────────────────────────────────────

    fn on_host(&mut self, event: DeviceEvent) {
        let p = event.payload;
        match event.event.as_str() {
            wire::SUMMON => {
                if let Ok(summon) = serde_json::from_value::<wire::Summon>(p) {
                    if self.owed.ready {
                        self.early = Some((summon, false));
                    } else {
                        self.summon(summon);
                    }
                }
            }
            wire::TRIGGER_UP => {
                let session = p["session"].as_u64();
                if let Some((_, released)) = self.early.as_mut().filter(|(s, _)| Some(s.session) == session) {
                    *released = true;
                } else if self.is(session) {
                    self.released();
                }
            }
            wire::DISMISS => {
                let session = p["session"].as_u64();
                self.early.take_if(|(s, _)| Some(s.session) == session);
                if self.is(session) {
                    self.end(true);
                } else if let Some(session) = session {
                    self.close(session);
                }
            }
            wire::KEY => {
                if let Ok(key) = serde_json::from_value::<wire::Key>(p) {
                    if self.is(Some(key.session)) {
                        self.key(key.key, key.down);
                    }
                }
            }
            "deck-view" => self.show_view(&p),
            "deck-tiles" => self.show_tiles(&p),
            "assets" => {
                if self.open.is_some() {
                    let images: serde_json::Map<_, _> = event.assets.into_iter().map(|a| (a.id, format!("data:{};base64,{}", a.mime, a.data).into())).collect();
                    self.screen.tell(json!({ "do": "images", "images": images }));
                }
            }
            _ => {}
        }
    }

    fn is(&self, session: Option<u64>) -> bool {
        self.open.as_ref().is_some_and(|o| Some(o.session) == session)
    }

    fn summon(&mut self, summon: wire::Summon) {
        let (session, since) = (summon.session, Instant::now());
        // NerveDeck closes one before it opens the next; never two at once.
        self.end(true);
        let place = self.screen.place();
        let view = match self.ask_open(session, Some(place.at)) {
            Ok(view) => view,
            Err(e) => {
                self.host.log(&format!("not opened: {e}"));
                self.screen.hide(true);
                return;
            }
        };
        self.keys.clear();
        self.open = Some(Open { session, rev: view["rev"].as_u64().unwrap_or(0), slots: slots(&view), pressed: None, since });
        self.screen.show();
        self.screen.tell(json!({ "do": "open", "session": session, "hold": summon.hold, "at": place.at, "known": place.known, "stale": place.stale, "view": view }));
        self.owed.drawn = true;
        self.owe();
    }

    fn ask_open(&self, session: u64, pointer: Option<(f64, f64)>) -> Result<Value, String> {
        let mut params = serde_json::to_value(wire::Open { session, pointer }).unwrap_or_default();
        params["cols"] = PLACES.into();
        params["rows"] = 1.into();
        self.host.command("deck_view_open", params)
    }

    /// The shortcut was let go of: what the pointer is towards is chosen. The page knows best.
    fn released(&mut self) {
        let session = self.open.as_ref().map(|o| o.session);
        self.screen.tell(json!({ "do": "release", "session": session, "at": self.screen.pointer() }));
        self.owed.release = true;
        self.owe();
    }

    fn key(&mut self, key: u32, down: bool) {
        if !down {
            self.keys.remove(&key);
            return;
        }
        if !self.keys.insert(key) {
            return;
        }
        match key {
            // 1 to 8, in the row and on the number pad.
            0x31..=0x38 => self.choose((key - 0x31) as usize),
            0x61..=0x68 => self.choose((key - 0x61) as usize),
            VK_BACK if self.open.as_ref().is_some_and(|o| o.kind(0) == "back") => self.choose(0),
            _ => {}
        }
    }

    /// The whole view, as an event or as the answer to something the user did.
    fn show_view(&mut self, view: &Value) {
        let Some(open) = &mut self.open else { return };
        let rev = view["rev"].as_u64().unwrap_or(0);
        // An answer overtakes the events sent before it.
        if !view["tiles"].is_array() || rev < open.rev {
            return;
        }
        open.rev = rev;
        open.slots = slots(view);
        self.screen.tell(json!({ "do": "view", "view": view }));
    }

    /// The slots that changed.
    fn show_tiles(&mut self, p: &Value) {
        let Some(open) = &mut self.open else { return };
        let (rev, base) = (p["rev"].as_u64().unwrap_or(0), p["base"].as_u64());
        if rev <= open.rev {
            return;
        }
        if base != Some(open.rev) {
            // Something was lost: ask for all of it again.
            let session = open.session;
            match self.ask_open(session, None) {
                Ok(view) => self.show_view(&view),
                Err(e) => self.host.log(&format!("the menu could not be brought up to date: {e}")),
            }
            return;
        }
        open.rev = rev;
        for tile in p["tiles"].as_array().into_iter().flatten() {
            if let Some(slot) = tile["col"].as_u64().and_then(|c| open.slots.get_mut(c as usize)) {
                *slot = Slot::read(tile);
            }
        }
        self.screen.tell(json!({ "do": "tiles", "tiles": p["tiles"] }));
    }

    // ── The page ────────────────────────────────────────────────────────────

    fn on_page(&mut self, said: Said) {
        match said {
            Said::Ready => {
                self.owed.ready = false;
                self.settled();
                self.screen.hide(false);
                if !self.attached {
                    match self.host.attach() {
                        Ok(()) => self.attached = true,
                        Err(e) => self.host.log(&format!("NerveDeck does not take the menu: {e}")),
                    }
                }
                if let Some((summon, released)) = self.early.take() {
                    self.summon(summon);
                    if released && self.open.is_some() {
                        self.released();
                    }
                }
            }
            Said::Drawn { session } if self.is(Some(session)) => {
                self.owed.drawn = false;
                self.settled();
                self.screen.take_clicks();
                if let Some(open) = &self.open {
                    self.host.log(&format!("on the screen {} ms after the summon", open.since.elapsed().as_millis()));
                }
            }
            Said::Problem { text } => self.host.log(&format!("the page: {text}")),
            Said::Release { session, place } if self.is(Some(session)) => {
                self.owed.release = false;
                self.settled();
                match place {
                    Some(place) if !matches!(self.kind(place), "" | "empty" | "dial") => self.choose(place),
                    _ => self.end(true),
                }
            }
            Said::Pick { session, place } if self.is(Some(session)) => self.choose(place),
            Said::Leave { session } if self.is(Some(session)) => self.end(true),
            Said::Turn { session, place, ticks } if self.is(Some(session)) && self.kind(place) == "dial" => self.ask("dialRotate", place, ticks),
            Said::Press { session, place, down } if self.is(Some(session)) => self.press(place, down),
            // About an opening that is over.
            _ => {}
        }
    }

    fn kind(&self, place: usize) -> &str {
        self.open.as_ref().map_or("", |o| o.kind(place))
    }

    fn press(&mut self, place: usize, down: bool) {
        let Some(open) = &mut self.open else { return };
        if down && open.pressed.is_none() && open.kind(place) == "dial" {
            open.pressed = Some(place);
            self.ask("dialDown", place, 0);
        } else if !down {
            if let Some(held) = open.pressed.take() {
                self.ask("dialUp", held, 0);
            }
        }
    }

    /// The user wants slot `place`.
    fn choose(&mut self, place: usize) {
        let Some(slot) = self.open.as_ref().and_then(|o| o.slots.get(place)).cloned() else { return };
        match slot.kind.as_str() {
            "key" | "multi" if !slot.error => self.run_and_close(place, slot.kind == "key"),
            // NerveDeck clears an error, or answers with what is shown next.
            "key" | "multi" | "folder" | "link" | "back" => self.ask("keyDown", place, 0),
            "dial" => {
                self.ask("dialDown", place, 0);
                self.ask("dialUp", place, 0);
            }
            _ => {}
        }
    }

    fn run_and_close(&mut self, place: usize, up: bool) {
        let Some(session) = self.take_away(true) else { return };
        let _ = self.send("keyDown", place, 0);
        if up {
            let _ = self.send("keyUp", place, 0);
        }
        self.close(session);
    }

    /// Tell NerveDeck what the user did, and show what comes of it.
    fn ask(&mut self, event: &str, place: usize, ticks: i32) {
        if let Some(answer) = self.send(event, place, ticks) {
            let view = if answer["view"].is_object() { &answer["view"] } else { &answer };
            self.show_view(view);
        }
    }

    fn send(&self, event: &str, place: usize, ticks: i32) -> Option<Value> {
        let mut payload = json!({ "region": "keys", "coordinates": { "column": place, "row": 0 } });
        if ticks != 0 {
            payload["ticks"] = ticks.into();
        }
        self.host.command("deck_view_intent", json!({ "event": event, "payload": payload })).map_err(|e| self.host.log(&format!("{event}: {e}"))).ok()
    }

    // ── The end of an opening ───────────────────────────────────────────────

    fn end(&mut self, refocus: bool) {
        if let Some(session) = self.take_away(refocus) {
            self.close(session);
        }
    }

    /// The menu leaves the screen and the page. Returns the opening that is over.
    fn take_away(&mut self, refocus: bool) -> Option<u64> {
        // A dial that is held down is let go of first.
        self.press(0, false);
        let open = self.open.take()?;
        self.screen.hide(refocus);
        self.screen.tell(json!({ "do": "close" }));
        self.owed = Owed::default();
        self.openings += 1;
        self.due = (S::GROWS && self.openings >= REBUILD_AFTER).then(|| Instant::now() + REBUILD_IDLE);
        Some(open.session)
    }

    fn close(&self, session: u64) {
        if let Err(e) = self.host.command("deck_view_close", serde_json::to_value(wire::Close { session }).unwrap_or_default()) {
            self.host.log(&format!("deck_view_close: {e}"));
        }
    }
}

fn slots(view: &Value) -> Vec<Slot> {
    let mut slots = vec![Slot::default(); PLACES];
    for tile in view["tiles"].as_array().into_iter().flatten() {
        if let Some(slot) = tile["col"].as_u64().and_then(|c| slots.get_mut(c as usize)) {
            *slot = Slot::read(tile);
        }
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;
    use nervedeck_sdk::protocol::device::DeviceAsset;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// NerveDeck and the window, writing down what they are asked in the order it happens.
    #[derive(Clone, Default)]
    struct Fake {
        did: Rc<RefCell<Vec<String>>>,
        told: Rc<RefCell<Vec<Value>>>,
        answers: Rc<RefCell<Vec<Result<Value, String>>>>,
        refuse_open: Rc<Cell<bool>>,
    }

    impl Host for Fake {
        fn attach(&self) -> Result<(), String> {
            self.did.borrow_mut().push("attach".into());
            Ok(())
        }
        fn command(&self, cmd: &str, params: Value) -> Result<Value, String> {
            let what = match cmd {
                "deck_view_intent" => {
                    assert_eq!(params["payload"]["region"], "keys");
                    let ticks = params["payload"]["ticks"].as_i64().map(|t| format!(" {t:+}")).unwrap_or_default();
                    format!("{} {}{ticks}", params["event"].as_str().unwrap(), params["payload"]["coordinates"]["column"])
                }
                "deck_view_open" => {
                    assert_eq!((&params["cols"], &params["rows"]), (&json!(8), &json!(1)));
                    format!("open {}", params["session"])
                }
                "deck_view_close" => format!("close {}", params["session"]),
                other => panic!("{other}"),
            };
            let opens = what.starts_with("open");
            self.did.borrow_mut().push(what);
            if opens && self.refuse_open.get() {
                return Err("this opening is over".into());
            }
            let mut answers = self.answers.borrow_mut();
            if answers.is_empty() { Ok(Value::Null) } else { answers.remove(0) }
        }
        fn log(&self, _: &str) {}
    }

    impl Screen for Fake {
        const GROWS: bool = true;
        fn build(&mut self) -> Result<(), String> {
            self.did.borrow_mut().push("build".into());
            Ok(())
        }
        fn place(&mut self) -> Place {
            self.did.borrow_mut().push("place".into());
            Place { at: (0.25, 0.5), known: true, stale: Some((0.5, 0.75)) }
        }
        fn show(&mut self) {
            self.did.borrow_mut().push("show".into());
        }
        fn take_clicks(&mut self) {
            self.did.borrow_mut().push("clicks".into());
        }
        fn pointer(&self) -> Option<(f64, f64)> {
            None
        }
        fn hide(&mut self, refocus: bool) {
            self.did.borrow_mut().push(if refocus { "hide" } else { "hide, focus stays" }.into());
        }
        fn tell(&self, what: Value) {
            self.told.borrow_mut().push(what);
        }
    }

    type Menu = Session<Fake, Fake>;

    fn view(rev: u64, kinds: &[&str]) -> Value {
        let tiles: Vec<Value> = kinds.iter().enumerate().map(|(i, k)| match k.strip_suffix('!') {
            Some(kind) => json!({ "col": i, "row": 0, "kind": kind, "error": "broken" }),
            None => json!({ "col": i, "row": 0, "kind": k }),
        }).collect();
        json!({ "rev": rev, "tiles": tiles })
    }

    const RING: [&str; 8] = ["key", "multi", "folder", "link", "dial", "empty", "key!", "key"];

    impl Menu {
        fn event(&mut self, event: &str, payload: Value) {
            self.on(Msg::Host(DeviceEvent { device_id: "radial".into(), event: event.into(), payload, assets: vec![] }));
        }
        fn answer(&self, v: Value) {
            self.host.answers.borrow_mut().push(Ok(v));
        }
        /// What was done since the last call.
        fn did(&self) -> Vec<String> {
            self.host.did.borrow_mut().drain(..).collect()
        }
        fn told(&self) -> Vec<Value> {
            self.host.told.borrow_mut().drain(..).collect()
        }
        fn tap(&mut self, session: u64, key: u32) {
            self.event("key", json!({ "session": session, "key": key, "down": true }));
            self.event("key", json!({ "session": session, "key": key, "down": false }));
        }
    }

    fn ready() -> Menu {
        let both = Fake::default();
        let mut m = Session::new(both.clone(), both);
        m.build().unwrap();
        m.on(Msg::Page(Said::Ready));
        assert_eq!(m.did(), ["build", "hide, focus stays", "attach"], "NerveDeck only hears of a menu that can open");
        assert!(m.due.is_none());
        m
    }

    /// Opened as session 7 and drawn.
    fn opened(hold: bool) -> Menu {
        let mut m = ready();
        m.answer(view(3, &RING));
        m.event("summon", json!({ "session": 7, "hold": hold }));
        assert_eq!(m.did(), ["place", "open 7", "show"]);
        assert_eq!(m.told(), [json!({ "do": "open", "session": 7, "hold": hold, "at": [0.25, 0.5], "known": true, "stale": [0.5, 0.75], "view": view(3, &RING) })]);
        assert!(m.due.is_some(), "the page has to draw it");
        m.on(Msg::Page(Said::Drawn { session: 7 }));
        assert_eq!(m.did(), ["clicks"], "only once there is something to click on");
        assert!(m.due.is_none());
        m
    }

    #[test]
    fn a_choice_runs_after_the_focus_is_back_and_before_the_close() {
        let mut m = opened(false);
        m.on(Msg::Page(Said::Pick { session: 7, place: 0 }));
        assert_eq!(m.did(), ["hide", "keyDown 0", "keyUp 0", "close 7"]);
        assert_eq!(m.told(), [json!({ "do": "close" })]);
        // Whatever else the page had to say about it comes too late.
        m.on(Msg::Page(Said::Pick { session: 7, place: 0 }));
        m.on(Msg::Page(Said::Leave { session: 7 }));
        assert!(m.did().is_empty());

        let mut m = opened(false);
        m.on(Msg::Page(Said::Pick { session: 7, place: 1 }));
        assert_eq!(m.did(), ["hide", "keyDown 1", "close 7"], "only a key has a release");
    }

    #[test]
    fn folders_links_and_back_stay_open_and_show_what_comes() {
        let mut m = opened(false);
        let inside = view(4, &["back", "key"]);
        m.answer(json!({ "view": inside }));
        m.on(Msg::Page(Said::Pick { session: 7, place: 2 }));
        assert_eq!(m.did(), ["keyDown 2"]);
        assert_eq!(m.told(), [json!({ "do": "view", "view": inside })]);
        m.answer(json!({ "view": view(5, &RING) }));
        m.tap(7, VK_BACK);
        assert_eq!(m.did(), ["keyDown 0"], "Backspace goes back in a folder");
        m.tap(7, VK_BACK);
        assert!(m.did().is_empty(), "and does nothing at the top");
        m.on(Msg::Page(Said::Pick { session: 7, place: 3 }));
        assert_eq!(m.did(), ["keyDown 3"]);
        m.on(Msg::Page(Said::Pick { session: 7, place: 6 }));
        assert_eq!(m.did(), ["keyDown 6"], "an error is cleared, not run");
        m.on(Msg::Page(Said::Pick { session: 7, place: 5 }));
        m.on(Msg::Page(Said::Pick { session: 7, place: 99 }));
        assert!(m.did().is_empty(), "nothing is there");
    }

    #[test]
    fn number_keys_pick_once_however_long_they_are_held() {
        let mut m = opened(false);
        m.answer(json!({ "view": view(4, &["back", "key", "folder"]) }));
        for _ in 0..3 {
            m.event("key", json!({ "session": 7, "key": 0x33, "down": true }));
        }
        assert_eq!(m.did(), ["keyDown 2"], "the folder in the third slot, not what is third inside it");
        m.event("key", json!({ "session": 6, "key": 0x32, "down": true }));
        assert!(m.did().is_empty(), "of another opening");
        m.tap(7, 0x62);
        assert_eq!(m.did(), ["hide", "keyDown 1", "keyUp 1", "close 7"], "the number pad");
    }

    #[test]
    fn a_dial_turns_and_is_pressed_with_the_menu_open() {
        let mut m = opened(false);
        m.on(Msg::Page(Said::Turn { session: 7, place: 4, ticks: -2 }));
        m.on(Msg::Page(Said::Turn { session: 7, place: 0, ticks: 1 }));
        m.on(Msg::Page(Said::Press { session: 7, place: 4, down: true }));
        m.on(Msg::Page(Said::Press { session: 7, place: 0, down: false }));
        assert_eq!(m.did(), ["dialRotate 4 -2", "dialDown 4", "dialUp 4"], "only the dial, and the one that was pressed is let go of");
        m.on(Msg::Page(Said::Pick { session: 7, place: 4 }));
        assert_eq!(m.did(), ["dialDown 4", "dialUp 4"]);
        // Closed while it is held down.
        m.on(Msg::Page(Said::Press { session: 7, place: 4, down: true }));
        m.event("dismiss", json!({ "session": 7 }));
        assert_eq!(m.did(), ["dialDown 4", "dialUp 4", "hide", "close 7"]);
    }

    #[test]
    fn letting_go_of_the_shortcut_chooses_or_closes() {
        for (place, then) in [
            (Some(0), vec!["hide", "keyDown 0", "keyUp 0", "close 7"]),
            (Some(2), vec!["keyDown 2"]),
            (Some(4), vec!["hide", "close 7"]),
            (Some(5), vec!["hide", "close 7"]),
            (None, vec!["hide", "close 7"]),
        ] {
            let mut m = opened(true);
            m.event("trigger-up", json!({ "session": 7 }));
            assert_eq!(m.told(), [json!({ "do": "release", "session": 7, "at": null })]);
            assert!(m.due.is_some());
            m.on(Msg::Page(Said::Release { session: 7, place }));
            assert_eq!(m.did(), then, "{place:?}");
            assert!(m.due.is_none());
        }
    }

    #[test]
    fn an_opening_that_is_over_is_never_shown_and_every_dismiss_is_answered() {
        let mut m = ready();
        m.host.refuse_open.set(true);
        m.event("summon", json!({ "session": 8, "hold": false }));
        assert_eq!(m.did(), ["place", "open 8", "hide"], "the focus goes back if it was taken");
        assert!(m.told().is_empty());
        m.event("dismiss", json!({ "session": 8 }));
        assert_eq!(m.did(), ["close 8"]);
        m.event("trigger-up", json!({ "session": 8 }));
        assert!(m.told().is_empty());
    }

    #[test]
    fn closing_from_every_side() {
        let mut m = opened(false);
        m.event("dismiss", json!({ "session": 7 }));
        assert_eq!(m.did(), ["hide", "close 7"]);
        let mut m = opened(false);
        m.on(Msg::Page(Said::Leave { session: 7 }));
        assert_eq!(m.did(), ["hide", "close 7"]);
        let mut m = opened(false);
        m.on(Msg::FocusLost);
        assert_eq!(m.did(), ["hide, focus stays", "close 7"], "it is where the user put it");
        m.on(Msg::FocusLost);
        assert!(m.did().is_empty());
        // The next shortcut before the dismiss was seen.
        let mut m = opened(false);
        m.event("summon", json!({ "session": 9, "hold": false }));
        assert_eq!(m.did(), ["hide", "close 7", "place", "open 9", "show"]);
    }

    #[test]
    fn a_page_that_does_not_answer_ends_the_plugin() {
        let mut m = ready();
        m.event("summon", json!({ "session": 1, "hold": true }));
        m.event("trigger-up", json!({ "session": 1 }));
        m.on(Msg::Page(Said::Drawn { session: 1 }));
        assert!(m.due.is_some(), "it still has to say what was chosen");
        assert!(m.overdue().is_err());
    }

    #[test]
    fn the_window_is_made_anew_after_many_openings_and_a_summon_meanwhile_waits() {
        let mut m = ready();
        for session in 0..u64::from(REBUILD_AFTER) {
            assert!(m.due.is_none());
            m.event("summon", json!({ "session": session, "hold": false }));
            m.event("dismiss", json!({ "session": session }));
        }
        assert!(m.due.is_some());
        m.did();
        m.overdue().unwrap();
        m.event("summon", json!({ "session": 50, "hold": true }));
        m.event("trigger-up", json!({ "session": 50 }));
        assert_eq!(m.did(), ["build"]);
        m.told();
        m.on(Msg::Page(Said::Ready));
        assert_eq!(m.did(), ["hide, focus stays", "place", "open 50", "show"], "attached once only");
        assert_eq!(m.told().iter().map(|t| t["do"].clone()).collect::<Vec<_>>(), ["open", "release"]);

        m.event("dismiss", json!({ "session": 50 }));
        m.build().unwrap();
        m.did();
        m.event("summon", json!({ "session": 51, "hold": false }));
        m.event("dismiss", json!({ "session": 51 }));
        m.on(Msg::Page(Said::Ready));
        assert_eq!(m.did(), ["close 51", "hide, focus stays"], "over before the page was there");
    }

    #[test]
    fn changes_are_shown_in_order() {
        let mut m = opened(false);
        // On the way since before the view was asked for.
        m.event("deck-view", view(2, &["key"]));
        m.event("deck-tiles", json!({ "rev": 3, "base": 2, "tiles": [] }));
        assert!(m.told().is_empty());
        let tiles = json!([{ "col": 5, "row": 0, "kind": "folder" }]);
        m.event("deck-tiles", json!({ "rev": 4, "base": 3, "tiles": tiles }));
        assert_eq!(m.told(), [json!({ "do": "tiles", "tiles": tiles })]);
        assert_eq!(m.kind(5), "folder");
        // One is missing: all of it, for the same opening.
        m.answer(view(9, &["multi"]));
        m.event("deck-tiles", json!({ "rev": 7, "base": 6, "tiles": [] }));
        assert_eq!(m.did(), ["open 7"]);
        assert_eq!(m.told(), [json!({ "do": "view", "view": view(9, &["multi"]) })]);
        assert_eq!((m.kind(0), m.kind(5)), ("multi", ""));
    }

    #[test]
    fn images_go_to_the_page_only_while_it_shows_something() {
        let mut m = opened(false);
        let event = || Msg::Host(DeviceEvent { device_id: "radial".into(), event: "assets".into(), payload: Value::Null, assets: vec![DeviceAsset { id: "a".into(), mime: "image/png".into(), data: "AA==".into() }] });
        m.on(event());
        assert_eq!(m.told(), [json!({ "do": "images", "images": { "a": "data:image/png;base64,AA==" } })]);
        m.event("dismiss", json!({ "session": 7 }));
        m.told();
        m.on(event());
        assert!(m.told().is_empty());
    }

    #[test]
    fn the_page_is_understood() {
        let said = |v: Value| serde_json::from_value::<Said>(v).unwrap();
        assert_eq!(said(json!({ "say": "ready" })), Said::Ready);
        assert_eq!(said(json!({ "say": "release", "session": 1, "place": null })), Said::Release { session: 1, place: None });
        assert_eq!(said(json!({ "say": "turn", "session": 1, "place": 4, "ticks": -1 })), Said::Turn { session: 1, place: 4, ticks: -1 });
    }
}
