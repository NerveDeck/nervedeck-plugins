//! DAW Control (Mackie): a Mackie Control surface any DAW that supports one can use (Logic, Cubase,
//! Studio One, REAPER, Ableton Live, Bitwig, Ardour, FL Studio…). Transport, jog wheel, faders,
//! V-Pots, banks and the strip buttons, with the LEDs, fader positions, track names and time display
//! the DAW sends back. macOS and Linux get a virtual "NerveDeck Mackie" port pair; Windows has no
//! virtual ports, so the settings page names two existing ones (a loopMIDI pair).

mod mcu;

use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PORT: &str = "NerveDeck Mackie";
const POLL: Duration = Duration::from_millis(200);
/// A fader stays touched this long after its last move, so the DAW doesn't snap it back between
/// dial ticks (and records automation as one touch).
const TOUCH_HOLD: Duration = Duration::from_millis(400);

static MODEL: Mutex<Option<mcu::Model>> = Mutex::new(None);
static LINK: Mutex<Option<Link>> = Mutex::new(None);
static LAST_TRY: Mutex<Option<(Instant, String)>> = Mutex::new(None);
/// When each touched fader (0–7, master) was last moved.
static TOUCHED: Mutex<[Option<Instant>; 9]> = Mutex::new([None; 9]);

struct Link {
    ports: (String, String),
    out: Arc<midi_io::Output>,
    _input: midi_io::Input,
}

fn with_model<T>(f: impl FnOnce(&mcu::Model) -> T) -> T {
    let mut m = MODEL.lock().unwrap();
    f(m.get_or_insert_with(mcu::Model::default))
}

/// The settings page's value, else the environment's (the tests use it).
fn setting(key: &str, env: &str) -> String {
    Some(plugin_kit::global(key)).filter(|v| !v.is_empty()).or_else(|| std::env::var(env).ok()).unwrap_or_default().trim().to_string()
}

/// The configured ports: (to the DAW, from the DAW); empty = NerveDeck's virtual port.
fn ports() -> (String, String) {
    (setting("output", "DAW_MACKIE_OUTPUT"), setting("input", "DAW_MACKIE_INPUT"))
}

fn open() -> std::result::Result<Link, String> {
    let (to_daw, from_daw) = ports();
    if !midi_io::HAS_VIRTUAL && (to_daw.is_empty() || from_daw.is_empty()) {
        return Err("Name the two MIDI ports (Windows has no virtual ports: create a pair with loopMIDI)".into());
    }
    let out = Arc::new(if to_daw.is_empty() { midi_io::Output::open_virtual(PORT, PORT)? } else { midi_io::Output::connect(PORT, &to_daw)? });
    let reply_to = out.clone();
    let on_message = move |m: &[u8]| {
        let reply = MODEL.lock().unwrap().get_or_insert_with(mcu::Model::default).apply(m);
        if let Some(r) = reply {
            let _ = reply_to.send(&r);
        }
    };
    let input = if from_daw.is_empty() { midi_io::Input::open_virtual(PORT, PORT, on_message)? } else { midi_io::Input::connect(PORT, &from_daw, on_message)? };
    Ok(Link { ports: ports(), out, _input: input })
}

/// The way to the DAW, opened on first use (and again a few seconds after a failure).
fn output() -> Result<Arc<midi_io::Output>> {
    let mut link = LINK.lock().unwrap();
    if let Some(l) = link.as_ref() {
        if l.ports == ports() {
            return Ok(l.out.clone());
        }
        *link = None; // other ports were named in the settings page
    }
    let mut last = LAST_TRY.lock().unwrap();
    if let Some((t, e)) = last.as_ref() {
        if t.elapsed() < Duration::from_secs(3) {
            return Err(Error::msg(e.clone()));
        }
    }
    match open() {
        Ok(l) => {
            let out = l.out.clone();
            *link = Some(l);
            *last = None;
            Ok(out)
        }
        Err(e) => {
            *last = Some((Instant::now(), e.clone()));
            Err(Error::msg(e))
        }
    }
}

fn send(messages: &[&[u8]]) -> Result<()> {
    let out = output()?;
    for m in messages {
        if let Err(e) = out.send(m) {
            // An existing port that went away: open it again next time.
            *LINK.lock().unwrap() = None;
            return Err(Error::msg(e));
        }
    }
    Ok(())
}

/// Press and release a button, as a surface does.
fn tap(note: u8) -> Result<()> {
    send(&[&mcu::button(note, true)])?;
    std::thread::sleep(Duration::from_millis(30));
    send(&[&mcu::button(note, false)])
}

fn strip(inputs: &Value) -> usize {
    match inputs["strip"].as_str().unwrap_or("1") {
        "master" => mcu::MASTER,
        s => s.parse::<usize>().ok().filter(|s| (1..=8).contains(s)).unwrap_or(1) - 1,
    }
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| text(s, key).trim().parse().ok())
}

fn step(s: &Value, default: f64) -> f64 {
    number(s, "step").filter(|v| *v > 0.0).unwrap_or(default)
}

/// The track name the LCD shows over a strip, as a second line.
fn with_name(base: &str, s: usize) -> String {
    let name = if s == mcu::MASTER { String::new() } else { with_model(|m| m.strip_name(s)) };
    if name.is_empty() {
        base.to_string()
    } else {
        format!("{base}\n{name}")
    }
}

/// Keep the link open (the DAW can only find the virtual ports while they exist).
fn alive() -> Result<()> {
    output().map(|_| ())
}

/// Releases fader touches once a fader has been still for [`TOUCH_HOLD`].
fn touch_watcher() {
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let due: Vec<usize> = {
            let mut t = TOUCHED.lock().unwrap();
            (0..9)
                .filter(|&i| match t[i] {
                    Some(at) if at.elapsed() >= TOUCH_HOLD => {
                        t[i] = None;
                        true
                    }
                    _ => false,
                })
                .collect()
        };
        for s in due {
            let _ = send(&[&mcu::touch(s, false)]);
        }
    }
}

fn move_fader(s: usize, value: u16) -> Result<()> {
    let first = TOUCHED.lock().unwrap()[s].replace(Instant::now()).is_none();
    if first {
        send(&[&mcu::touch(s, true)])?;
    }
    send(&[&mcu::fader(s, value)])?;
    // The DAW doesn't echo a touched fader: keep what was sent.
    MODEL.lock().unwrap().get_or_insert_with(mcu::Model::default).faders[s] = Some(value);
    Ok(())
}

fn bank_note(choice: &str) -> u8 {
    match choice {
        "bank-left" => mcu::BANK_LEFT,
        "channel-right" => mcu::CHANNEL_RIGHT,
        "channel-left" => mcu::CHANNEL_LEFT,
        _ => mcu::BANK_RIGHT,
    }
}

/// A key whose state is a DAW LED: transport keys (fixed note) and strip keys (note + strip).
fn led(note: u8, per_strip: bool, off: &'static str, on: &'static str) -> Act {
    let note_of = move |s: &Value| if per_strip { note + strip(s) as u8 } else { note };
    Act::default()
        .press(move |s| {
            let n = note_of(s);
            let before = with_model(|m| m.lit(n));
            tap(n)?;
            // The DAW answers with the LED; show it as soon as it does.
            let deadline = Instant::now() + Duration::from_millis(300);
            while with_model(|m| m.lit(n)) == before && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(15));
            }
            Ok(())
        })
        .show(POLL, move |s| {
            alive()?;
            let lit = with_model(|m| m.lit(note_of(s)));
            Ok(Show { title: per_strip.then(|| with_name(if lit { on } else { off }, strip(s))), ..Show::state(lit) })
        })
}

/// Turn ticks as the DAW gets them.
fn turned(s: &Value, ticks: i64) -> i32 {
    (step(s, 1.0) * ticks as f64).round() as i32
}

fn fader_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let at = strip(s);
            let now = with_model(|m| m.faders[at]).map(mcu::fader_to_pct).unwrap_or(0.0);
            move_fader(at, mcu::pct_to_fader((now + step(s, 2.0) * ticks as f64).clamp(0.0, 100.0)))
        })
        .show(POLL, |s| {
            alive()?;
            let at = strip(s);
            let pct = with_model(|m| m.faders[at]).map(mcu::fader_to_pct);
            Ok(Show {
                title: Some(with_name(if at == mcu::MASTER { "Master" } else { "Fader" }, at)),
                value: Some(pct.map_or_else(|| "—".to_string(), |p| format!("{p:.0}%"))),
                level: pct,
                ..Default::default()
            })
        })
}

fn vpot_dial() -> Act {
    Act::default()
        .turn(|s, ticks| match mcu::vpot(strip(s), turned(s, ticks)) {
            Some(m) => send(&[&m]),
            None => Ok(()),
        })
        .show(POLL, |s| {
            alive()?;
            let at = strip(s);
            let ring = with_model(|m| m.rings[at]).map(f64::from);
            Ok(Show {
                title: Some(with_name("V-Pot", at)),
                value: Some(ring.map_or_else(|| "—".to_string(), |r| format!("{r:.0}"))),
                level: ring.map(|r| r / 11.0 * 100.0),
                ..Default::default()
            })
        })
}

fn jog_dial() -> Act {
    Act::default()
        .turn(|s, ticks| match mcu::jog(turned(s, ticks)) {
            Some(m) => send(&[&m]),
            None => Ok(()),
        })
        .show(POLL, |_| {
            alive()?;
            let time = with_model(|m| m.time());
            Ok(Show::value(if time.is_empty() { "Jog".to_string() } else { time }))
        })
}

fn bank_scroll_dial() -> Act {
    Act::default().turn(|s, ticks| {
        let n = turned(s, ticks).clamp(-8, 8);
        let note = match (text(s, "by") == "bank", n > 0) {
            (true, true) => mcu::BANK_RIGHT,
            (true, false) => mcu::BANK_LEFT,
            (false, true) => mcu::CHANNEL_RIGHT,
            (false, false) => mcu::CHANNEL_LEFT,
        };
        for _ in 0..n.abs() {
            tap(note)?;
        }
        Ok(())
    })
}

/// The button number picked in the settings page.
fn picked(s: &Value) -> Option<u8> {
    number(s, "note").map(|n| n as u8)
}

/// Any Mackie button, down while the key is down.
fn button() -> Act {
    let hold = |down: bool| {
        move |s: &Value| match picked(s) {
            Some(n) => send(&[&mcu::button(n, down)]),
            None => Err(Error::msg("Choose a button")),
        }
    };
    Act::default().press(hold(true)).release(hold(false)).show(POLL, |s| {
        alive()?;
        let Some(n) = picked(s) else { return Ok(Show::default()) };
        let name = mcu::BUTTONS.iter().find(|(b, _)| *b == n).map(|(_, l)| l.to_string()).unwrap_or_else(|| format!("Button {n}"));
        let icon = if with_model(|m| m.lit(n)) { "icons/keys/square-check" } else { "icons/keys/square" };
        Ok(Show { image: Some(icon.into()), ..Show::title(name) })
    })
}

fn time_key() -> Act {
    Act::default().press(|_| tap(mcu::SMPTE_BEATS)).show(POLL, |_| {
        alive()?;
        let (time, heard) = with_model(|m| (m.time(), m.heard));
        Ok(Show::title(if !time.is_empty() {
            time
        } else if heard {
            "—".into()
        } else {
            "No DAW yet".into()
        }))
    })
}

fn main() -> Result {
    std::thread::spawn(|| {
        // The settings arrive just after the start; then the virtual ports exist for the DAW to find.
        std::thread::sleep(Duration::from_secs(1));
        let _ = output();
        touch_watcher();
    });
    Plugin::new("com.nervedeck.daw-mackie", include_str!("../defaults.json"))
        .action("play", led(mcu::PLAY, false, "Play", "Playing"))
        .action("stop", led(mcu::STOP, false, "Stop", "Stopped"))
        .action("record", led(mcu::RECORD, false, "Record", "Recording"))
        .action("rewind", led(mcu::REWIND, false, "Rewind", "Rewinding"))
        .action("fast-forward", led(mcu::FAST_FORWARD, false, "Fast Forward", "Forwarding"))
        .action("cycle", led(mcu::CYCLE, false, "Loop Off", "Loop On"))
        .action("mute", led(mcu::MUTE, true, "Mute", "Muted"))
        .action("solo", led(mcu::SOLO, true, "Solo", "Solo On"))
        .action("rec-arm", led(mcu::REC, true, "Arm", "Armed"))
        .action("select", led(mcu::SELECT, true, "Select", "Selected"))
        .action("fader-dial", fader_dial())
        .action("vpot-dial", vpot_dial())
        .action("jog-dial", jog_dial())
        .action("bank", Act::default().press(|s| tap(bank_note(text(s, "move")))))
        .action("bank-scroll-dial", bank_scroll_dial())
        .action("button", button())
        .action("time", time_key())
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn strips_from_inputs() {
        assert_eq!(strip(&json!({"strip": "3"})), 2);
        assert_eq!(strip(&json!({"strip": "master"})), mcu::MASTER);
        assert_eq!(strip(&json!({})), 0);
        assert_eq!(strip(&json!({"strip": "12"})), 0);
    }

    /// Linux, real ALSA: a stand-in DAW on the other end of the "NerveDeck Mackie" ports. It sees the
    /// surface's presses and fader moves, and its LEDs, fader, LCD and time reach the model; the
    /// handshake is answered.
    #[cfg(target_os = "linux")]
    #[test]
    fn fake_daw_over_virtual_ports() {
        use std::sync::mpsc::channel;
        if midi_io::outputs().is_err() {
            eprintln!("no ALSA sequencer here: skipped");
            return;
        }
        std::env::remove_var("DAW_MACKIE_OUTPUT");
        std::env::remove_var("DAW_MACKIE_INPUT");
        output().unwrap();
        let name = format!("{PORT}:{PORT}");
        let (tx, rx) = channel();
        let _daw_in = midi_io::Input::connect("Fake DAW", &name, move |m| tx.send(m.to_vec()).unwrap()).unwrap();
        let daw_out = midi_io::Output::connect("Fake DAW", &name).unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Surface → DAW.
        tap(mcu::PLAY).unwrap();
        assert_eq!(next(), vec![0x90, 0x5E, 0x7F]);
        assert_eq!(next(), vec![0x90, 0x5E, 0x00]);
        move_fader(2, 9000).unwrap();
        assert_eq!(next(), vec![0x90, 0x6A, 0x7F], "touch first");
        assert_eq!(next(), mcu::fader(2, 9000).to_vec());
        std::thread::spawn(touch_watcher);
        assert_eq!(next(), vec![0x90, 0x6A, 0x00], "touch released after the fader rests");
        send(&[&mcu::jog(-3).unwrap()]).unwrap();
        assert_eq!(next(), vec![0xB0, 0x3C, 0x43]);

        // DAW → surface.
        daw_out.send(&[0xF0, 0, 0, 0x66, 0x14, 0x00, 0xF7]).unwrap();
        let reply = next();
        assert_eq!(&reply[..6], &[0xF0, 0, 0, 0x66, 0x14, 0x01], "handshake answered");
        daw_out.send(&[0x90, mcu::MUTE + 1, 0x7F]).unwrap();
        daw_out.send(&mcu::fader(0, 16383)).unwrap();
        let mut lcd = vec![0xF0, 0, 0, 0x66, 0x14, 0x12, 7];
        lcd.extend(b"Guitar ");
        lcd.push(0xF7);
        daw_out.send(&lcd).unwrap();
        daw_out.send(&[0xB0, 0x40, b'7']).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !with_model(|m| m.lit(mcu::MUTE + 1) && m.faders[0] == Some(16383) && m.strip_name(1) == "Guitar" && m.time() == "7") {
            assert!(Instant::now() < deadline, "the DAW's state never reached the model");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(with_name("Muted", 1), "Muted\nGuitar");
    }
}
