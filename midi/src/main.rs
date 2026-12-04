//! MIDI: send notes, control changes, program changes and raw messages to any MIDI port, turn a CC
//! on a dial, and show received CCs / notes on a key. macOS and Linux get a virtual "NerveDeck"
//! port pair other apps connect to; Windows has none (see `midi_io`), so there every action sends to
//! / listens on an existing port the user picks (loopMIDI, an interface).

use midi_io::msg::{self, Message};
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The name of NerveDeck's own virtual ports (an output others receive from, an input others send to).
const VIRTUAL: &str = "NerveDeck";
const POLL: Duration = Duration::from_millis(250);
/// After a port fails to open, wait this long before trying again (live tiles ask often).
const RETRY: Duration = Duration::from_secs(3);

/// Ports by the value their select holds: `""` is NerveDeck's virtual port.
static OUTPUTS: Mutex<Vec<(String, Arc<midi_io::Output>)>> = Mutex::new(Vec::new());
static INPUTS: Mutex<Vec<(String, midi_io::Input)>> = Mutex::new(Vec::new());
static FAILED: Mutex<Vec<(String, Instant, String)>> = Mutex::new(Vec::new());

/// The last value of each (direction, port, kind, channel, number) seen: what NerveDeck sent and
/// what came in. A dial / toggle shows whichever is newer.
static SEEN: Mutex<Option<HashMap<String, (u16, Instant)>>> = Mutex::new(None);
/// The last message received on each input, described ("CC 7 = 100 · ch 1").
static LAST: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn key(dir: &str, port: &str, kind: &str, ch: u8, num: u8) -> String {
    format!("{dir}|{port}|{kind}|{ch}|{num}")
}

fn remember(k: String, v: u16) {
    SEEN.lock().unwrap().get_or_insert_with(HashMap::new).insert(k, (v, Instant::now()));
}

fn seen(k: &str) -> Option<(u16, Instant)> {
    SEEN.lock().unwrap().as_ref().and_then(|m| m.get(k).copied())
}

fn recently_failed(port: &str, dir: &str) -> Option<String> {
    let id = format!("{dir}|{port}");
    let mut f = FAILED.lock().unwrap();
    f.retain(|(_, t, _)| t.elapsed() < RETRY);
    f.iter().find(|(p, _, _)| *p == id).map(|(_, _, e)| e.clone())
}

fn failed(port: &str, dir: &str, e: &str) {
    FAILED.lock().unwrap().push((format!("{dir}|{port}"), Instant::now(), e.to_string()));
}

fn output(port: &str) -> Result<Arc<midi_io::Output>> {
    if let Some((_, o)) = OUTPUTS.lock().unwrap().iter().find(|(p, _)| p == port) {
        return Ok(o.clone());
    }
    if let Some(e) = recently_failed(port, "out") {
        return Err(Error::msg(e));
    }
    let opened = if port.is_empty() { midi_io::Output::open_virtual(VIRTUAL, VIRTUAL) } else { midi_io::Output::connect(VIRTUAL, port) };
    match opened {
        Ok(o) => {
            let o = Arc::new(o);
            OUTPUTS.lock().unwrap().push((port.to_string(), o.clone()));
            Ok(o)
        }
        Err(e) => {
            failed(port, "out", &e);
            Err(Error::msg(e))
        }
    }
}

/// Send `messages` to `port`, and remember the channel values sent. A port that went away (an
/// interface unplugged) is opened again once.
fn send(port: &str, messages: &[&[u8]]) -> Result<()> {
    let attempt = || -> std::result::Result<(), String> {
        let o = output(port).map_err(|e| e.message().to_string())?;
        messages.iter().try_for_each(|m| o.send(m))
    };
    if let Err(e) = attempt() {
        if port.is_empty() {
            return Err(Error::msg(e));
        }
        OUTPUTS.lock().unwrap().retain(|(p, _)| p != port);
        attempt().map_err(Error::msg)?;
    }
    for m in messages {
        if let Some(parsed) = msg::parse(m) {
            note_value("out", port, parsed);
        }
    }
    Ok(())
}

/// Record a channel message's value under its key.
fn note_value(dir: &str, port: &str, m: Message) {
    match m {
        Message::Cc { ch, controller, value } => remember(key(dir, port, "cc", ch, controller), value as u16),
        Message::NoteOn { ch, note, velocity } => remember(key(dir, port, "note", ch, note), velocity as u16),
        Message::NoteOff { ch, note } => remember(key(dir, port, "note", ch, note), 0),
        Message::Program { ch, program } => remember(key(dir, port, "program", ch, 0), program as u16),
        Message::PitchBend { ch, value } => remember(key(dir, port, "pitch", ch, 0), value),
        _ => {}
    }
}

fn describe(m: &[u8]) -> String {
    let ch = |c: u8| format!(" · ch {}", c + 1);
    match msg::parse(m) {
        Some(Message::NoteOn { ch: c, note, velocity }) => format!("{} on {velocity}{}", msg::note_name(note), ch(c)),
        Some(Message::NoteOff { ch: c, note }) => format!("{} off{}", msg::note_name(note), ch(c)),
        Some(Message::Cc { ch: c, controller, value }) => format!("CC {controller} = {value}{}", ch(c)),
        Some(Message::Program { ch: c, program }) => format!("Program {}{}", program as u16 + 1, ch(c)),
        Some(Message::PitchBend { ch: c, value }) => format!("Bend {}{}", value as i32 - 8192, ch(c)),
        Some(Message::Aftertouch { ch: c, value }) => format!("Pressure {value}{}", ch(c)),
        Some(Message::PolyAftertouch { ch: c, note, value }) => format!("{} pressure {value}{}", msg::note_name(note), ch(c)),
        None if m.first() == Some(&0xF0) => format!("SysEx, {} bytes", m.len()),
        None => m.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "),
    }
}

/// Start listening on `port` (once; kept open while the plugin runs).
fn listen(port: &str) -> Result<()> {
    if INPUTS.lock().unwrap().iter().any(|(p, _)| p == port) {
        return Ok(());
    }
    if let Some(e) = recently_failed(port, "in") {
        return Err(Error::msg(e));
    }
    let name = port.to_string();
    let on_message = move |m: &[u8]| {
        if let Some(parsed) = msg::parse(m) {
            note_value("in", &name, parsed);
        }
        if !matches!(m.first(), Some(0xF8..=0xFF)) {
            LAST.lock().unwrap().get_or_insert_with(HashMap::new).insert(name.clone(), describe(m));
        }
    };
    let opened = if port.is_empty() { midi_io::Input::open_virtual(VIRTUAL, VIRTUAL, on_message) } else { midi_io::Input::connect(VIRTUAL, port, on_message) };
    match opened {
        Ok(i) => {
            INPUTS.lock().unwrap().push((port.to_string(), i));
            Ok(())
        }
        Err(e) => {
            failed(port, "in", &e);
            Err(Error::msg(e))
        }
    }
}

fn channel(ctx_inputs: &Value) -> u8 {
    ctx_inputs["channel"].as_str().and_then(|c| c.parse::<u8>().ok()).or_else(|| ctx_inputs["channel"].as_u64().map(|c| c as u8)).filter(|c| (1..=16).contains(c)).unwrap_or(1) - 1
}

fn port(inputs: &Value) -> String {
    inputs["port"].as_str().unwrap_or("").to_string()
}

/// A 0–127 number input (`what` names it in the error).
fn byte(inputs: &Value, key: &str, default: u8, what: &str) -> Result<u8> {
    let raw = input_str(inputs, key);
    if raw.trim().is_empty() {
        return Ok(default);
    }
    raw.trim().parse::<u8>().ok().filter(|v| *v <= 127).ok_or_else(|| Error::msg(format!("{what} must be 0–127")))
}

/// An input as text ("" when absent), numbers included.
fn input_str(inputs: &Value, key: &str) -> String {
    match &inputs[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn ensure_port(p: &str) -> Result<()> {
    if p.is_empty() && !midi_io::HAS_VIRTUAL {
        return Err(Error::msg(midi_io::NO_VIRTUAL_ON_WINDOWS));
    }
    Ok(())
}

/// The value of a controller: the newer of what NerveDeck sent and what came back on `feedback`.
fn cc_value(inputs: &Value, controller: u8) -> Option<u16> {
    let ch = channel(inputs);
    let sent = seen(&key("out", &port(inputs), "cc", ch, controller));
    let fb = inputs["feedback"].as_str().filter(|f| *f != "none" && !f.is_empty()).map(|f| f.trim_start_matches("in:").to_string());
    let back = fb.and_then(|f| {
        let _ = listen(&f);
        seen(&key("in", &f, "cc", ch, controller))
    });
    match (sent, back) {
        (Some(a), Some(b)) => Some(if b.1 >= a.1 { b.0 } else { a.0 }),
        (a, b) => a.or(b).map(|v| v.0),
    }
}

/// The ports to pick from, the plugin's own virtual one first where there is one.
fn port_options(list: midi_io::Result<Vec<String>>) -> Result<Vec<(String, String)>> {
    let list = list.map_err(Error::msg)?;
    let own = [VIRTUAL.to_string(), format!("{VIRTUAL}:{VIRTUAL}")];
    let mut options = vec![];
    if midi_io::HAS_VIRTUAL {
        options.push((String::new(), format!("{VIRTUAL} (virtual port)")));
    }
    options.extend(list.into_iter().filter(|p| !own.contains(p)).map(|p| (p.clone(), p)));
    if options.is_empty() {
        return Err(Error::msg("No MIDI ports: Windows has no virtual ones, so create one with loopMIDI (or Windows MIDI Services) or connect an interface"));
    }
    Ok(options)
}

fn feedback_options() -> Vec<(String, String)> {
    let mut options = vec![("none".to_string(), "Nothing (show what was sent)".to_string())];
    options.extend(port_options(midi_io::inputs()).unwrap_or_default().into_iter().map(|(v, l)| (format!("in:{v}"), l)));
    options
}

fn received(inputs: &Value) -> Result<Show> {
    let p = inputs["port"].as_str().unwrap_or("").to_string();
    ensure_port(&p)?;
    listen(&p)?;
    let kind = inputs["kind"].as_str().filter(|k| !k.is_empty()).unwrap_or("cc");
    if kind == "any" {
        let last = LAST.lock().unwrap().as_ref().and_then(|m| m.get(&p).cloned());
        return Ok(Show::title(last.unwrap_or_else(|| "Waiting…".into())));
    }
    let raw_ch = inputs["channel"].as_str().unwrap_or("any");
    let num = match kind {
        "cc" => byte(inputs, "number", 7, "Controller")?,
        "note" => {
            let t = input_str(inputs, "number");
            if t.trim().is_empty() {
                60
            } else {
                msg::parse_note(&t).ok_or_else(|| Error::msg("Note must be 0–127 or a name like C4"))?
            }
        }
        _ => 0,
    };
    // "Any channel": the newest value on any channel.
    let chans: Vec<u8> = if raw_ch == "any" || raw_ch.is_empty() { (0..16).collect() } else { vec![channel(inputs)] };
    let newest = chans.iter().filter_map(|c| seen(&key("in", &p, kind, *c, num))).max_by_key(|v| v.1).map(|v| v.0);
    let name = match kind {
        "cc" => format!("CC {num}"),
        "note" => msg::note_name(num),
        "program" => "Program".into(),
        _ => "Bend".into(),
    };
    let value = match (kind, newest) {
        (_, None) => "—".to_string(),
        ("note", Some(0)) => "off".into(),
        ("note", Some(v)) => format!("on {v}"),
        ("program", Some(v)) => (v + 1).to_string(),
        ("pitch", Some(v)) => (v as i32 - 8192).to_string(),
        (_, Some(v)) => v.to_string(),
    };
    let lit = matches!((kind, newest), ("note", Some(v)) if v > 0);
    let icon = if lit { "icons/keys/circle-dot" } else { "icons/keys/activity" };
    Ok(Show { image: Some(icon.into()), ..Show::title(format!("{name}\n{value}")) })
}

/// The port an action sends to, checked.
fn target(s: &Value) -> Result<String> {
    let p = port(s);
    ensure_port(&p)?;
    Ok(p)
}

fn note_settings(s: &Value) -> Result<(String, u8, u8, u8)> {
    let p = target(s)?;
    let t = input_str(s, "note");
    let note = if t.trim().is_empty() { 60 } else { msg::parse_note(&t).ok_or_else(|| Error::msg("Note must be 0–127 or a name like C4"))? };
    let velocity = byte(s, "velocity", 100, "Velocity")?;
    Ok((p, channel(s), note, velocity))
}

/// A note, on while the key is down.
fn note() -> Act {
    Act::default()
        .press(|s| {
            let (p, ch, note, velocity) = note_settings(s)?;
            send(&p, &[&msg::note_on(ch, note, velocity.max(1))])
        })
        .release(|s| {
            let (p, ch, note, _) = note_settings(s)?;
            send(&p, &[&msg::note_off(ch, note)])
        })
}

fn control_change(s: &Value) -> Result {
    let p = target(s)?;
    let cc = byte(s, "controller", 7, "Controller")?;
    let value = byte(s, "value", 127, "Value")?;
    send(&p, &[&msg::cc(channel(s), cc, value)])
}

fn cc_toggle() -> Act {
    Act::default()
        .press(|s| {
            let p = target(s)?;
            let cc = byte(s, "controller", 64, "Controller")?;
            let on = byte(s, "on", 127, "On value")?;
            let off = byte(s, "off", 0, "Off value")?;
            let now_on = cc_value(s, cc).is_some_and(|v| v != off as u16);
            send(&p, &[&msg::cc(channel(s), cc, if now_on { off } else { on })])
        })
        .show(POLL, |s| {
            let cc = byte(s, "controller", 64, "Controller")?;
            let off = byte(s, "off", 0, "Off value")? as u16;
            Ok(Show { state: cc_value(s, cc).map(|v| u32::from(v != off)), ..Default::default() })
        })
}

fn cc_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let p = target(s)?;
            let cc = byte(s, "controller", 1, "Controller")?;
            let step = s["step"].as_f64().or_else(|| input_str(s, "step").trim().parse().ok()).filter(|v| *v > 0.0).unwrap_or(1.0);
            let now = cc_value(s, cc).map(f64::from).unwrap_or(0.0);
            send(&p, &[&msg::cc(channel(s), cc, (now + step * ticks as f64).round().clamp(0.0, 127.0) as u8)])
        })
        .show(POLL, |s| {
            let cc = byte(s, "controller", 1, "Controller")?;
            let value = cc_value(s, cc);
            Ok(Show {
                level: value.map(|v| v as f64 / 127.0 * 100.0),
                ..Show::value(value.map_or_else(|| "—".to_string(), |v| v.to_string()))
            })
        })
}

fn program_change(s: &Value) -> Result {
    let p = target(s)?;
    let ch = channel(s);
    let typed = input_str(s, "program");
    let Some(program) = (if typed.trim().is_empty() { Some(1) } else { typed.trim().parse::<u16>().ok() }).filter(|v| (1..=128).contains(v)) else {
        return Err(Error::msg("Program must be 1–128"));
    };
    let pc = msg::program(ch, (program - 1) as u8);
    let bank = input_str(s, "bank");
    if bank.trim().is_empty() {
        return send(&p, &[&pc]);
    }
    let Some(b) = bank.trim().parse::<u16>().ok().filter(|v| (1..=16384).contains(v)).map(|b| b - 1) else {
        return Err(Error::msg("Bank must be 1–16384"));
    };
    send(&p, &[&msg::cc(ch, 0, (b >> 7) as u8), &msg::cc(ch, 32, (b & 0x7F) as u8), &pc])
}

fn raw(s: &Value) -> Result {
    let p = target(s)?;
    let Some(bytes) = msg::parse_hex(&input_str(s, "bytes")) else {
        return Err(Error::msg("Enter bytes in hex, like 90 3C 64"));
    };
    let messages = msg::split(&bytes).map_err(Error::msg)?;
    let parts: Vec<&[u8]> = messages.iter().map(Vec::as_slice).collect();
    send(&p, &parts)
}

fn main() -> Result {
    if midi_io::HAS_VIRTUAL {
        // The virtual ports exist from the start, so apps can be connected to them before a key is used.
        std::thread::spawn(|| {
            let _ = output("");
            let _ = listen("");
        });
    }
    Plugin::new("com.nervedeck.midi", include_str!("../defaults.json"))
        .action("note", note())
        .action("cc", Act::default().press(control_change))
        .action("cc-toggle", cc_toggle())
        .action("cc-value-dial", cc_dial())
        .action("program", Act::default().press(program_change))
        .action("raw", Act::default().press(raw))
        .action("received", Act::default().show(POLL, received))
        .list("outputs", |_| port_options(midi_io::outputs()))
        .list("inputs", |_| port_options(midi_io::inputs()))
        .list("feedback", |_| Ok(feedback_options()))
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn describes_messages() {
        assert_eq!(describe(&[0xB0, 7, 100]), "CC 7 = 100 · ch 1");
        assert_eq!(describe(&[0x91, 60, 90]), "C4 on 90 · ch 2");
        assert_eq!(describe(&[0x90, 60, 0]), "C4 off · ch 1");
        assert_eq!(describe(&[0xC0, 4]), "Program 5 · ch 1");
        assert_eq!(describe(&[0xE0, 0, 0x40]), "Bend 0 · ch 1");
        assert_eq!(describe(&[0xF0, 1, 2, 0xF7]), "SysEx, 4 bytes");
    }

    #[test]
    fn channel_and_bytes_from_inputs() {
        assert_eq!(channel(&json!({"channel": "10"})), 9);
        assert_eq!(channel(&json!({})), 0);
        assert_eq!(channel(&json!({"channel": "99"})), 0);
        assert_eq!(byte(&json!({"v": "64"}), "v", 0, "V").unwrap(), 64);
        assert_eq!(byte(&json!({}), "v", 5, "V").unwrap(), 5);
        assert!(byte(&json!({"v": "128"}), "v", 0, "V").is_err());
    }

    /// Linux, real ALSA: a key's CC goes out of the virtual port, and a CC sent into the virtual
    /// input shows on a Received Value tile.
    #[cfg(target_os = "linux")]
    #[test]
    fn virtual_ports_round_trip() {
        if midi_io::outputs().is_err() {
            eprintln!("no ALSA sequencer here: skipped");
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        output("").unwrap();
        let _tap = midi_io::Input::connect("test tap", "NerveDeck:NerveDeck", move |m| tx.send(m.to_vec()).unwrap()).unwrap();
        send("", &[&msg::cc(0, 7, 100)]).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), vec![0xB0, 7, 100]);
        assert_eq!(cc_value(&json!({"port": "", "channel": "1"}), 7), Some(100));

        let tile = json!({"port": "", "kind": "cc", "channel": "any", "number": "11"});
        received(&tile).unwrap(); // starts listening
        let into = midi_io::Output::connect("test source", "NerveDeck:NerveDeck").unwrap();
        into.send(&msg::cc(4, 11, 42)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let v = received(&tile).unwrap().title.unwrap_or_default();
            if v.contains("CC 11\n42") {
                break;
            }
            assert!(Instant::now() < deadline, "the tile never showed the CC: {v}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
