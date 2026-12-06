//! Linux Tools: window management, workspaces, audio and system actions on **KDE Plasma 6** and
//! **GNOME 45+** (Wayland and X11). The Linux counterpart of Win Tools and Mac Tools.
//!
//! Windows go through the compositor (`linux-desktop`: KWin scripting, the GNOME Shell extension);
//! system actions through D-Bus (KGlobalAccel, KRunner, logind, NetworkManager, BlueZ,
//! power-profiles-daemon); audio through `pactl`. Nothing here presses a shortcut.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("linux-tools only runs on Linux");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "linux")]
mod brightness;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod stats;
#[cfg(target_os = "linux")]
mod system;

#[cfg(target_os = "linux")]
fn main() -> nervedeck_sdk::Result {
    app::plugin().run()
}

#[cfg(target_os = "linux")]
mod app {
    use crate::{audio, brightness, stats, system};
    use nervedeck_sdk::stream_deck;
    use linux_desktop::wm::{self, Output, Rect, Window};
    use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// How often a key re-reads the window, the mixer or a radio.
    const POLL: Duration = Duration::from_secs(2);
    /// Reading a window means asking the compositor: less often.
    const WINDOW_POLL: Duration = Duration::from_secs(3);

    fn log(message: impl AsRef<str>) {
        stream_deck::logger().info(message.as_ref());
    }

    // ── Settings ────────────────────────────────────────────────────────────

    fn parse_int(text: &str) -> Option<i64> {
        let t = text.trim();
        let end = t.char_indices().take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+'))).last().map(|(i, c)| i + c.len_utf8())?;
        t[..end].parse().ok()
    }

    const BRIGHTNESS_ALL: &str = "__all__";

    /// The displays a brightness action changes: one, or every one with a brightness control.
    fn brightness_targets(inputs: &Value) -> Result<Vec<String>> {
        let pick = inputs["display"].as_str().unwrap_or(BRIGHTNESS_ALL);
        if !pick.is_empty() && pick != BRIGHTNESS_ALL {
            return Ok(vec![pick.to_string()]);
        }
        let all: Vec<String> = brightness::monitors()?.into_iter().map(|m| m.id).collect();
        if all.is_empty() {
            return Err(Error::msg("No display with a brightness control found"));
        }
        Ok(all)
    }

    /// Brightness of the first targeted display (what a slider for "All displays" shows).
    fn brightness_first(inputs: &Value) -> Result<f64> {
        brightness::get(&brightness_targets(inputs)?[0])
    }

    fn input_int(inputs: &Value, key: &str) -> Option<i64> {
        match &inputs[key] {
            Value::String(s) => parse_int(s),
            Value::Number(n) => n.as_i64(),
            _ => None,
        }
    }

    fn str_input(inputs: &Value, key: &str) -> String {
        inputs[key].as_str().unwrap_or("").to_string()
    }

    fn number(inputs: &Value, key: &str) -> Option<f64> {
        inputs[key].as_f64().or_else(|| inputs[key].as_str()?.trim().parse().ok())
    }

    fn flag(inputs: &Value, key: &str) -> bool {
        inputs[key] == true || inputs[key] == "true"
    }

    // ── Geometry ────────────────────────────────────────────────────────────

    #[derive(Clone, Copy)]
    struct Region {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    const fn reg(x: f64, y: f64, w: f64, h: f64) -> Region {
        Region { x, y, w, h }
    }

    fn region_rect(work: Rect, r: Region) -> Rect {
        let x0 = (work.x + work.w * r.x).round();
        let y0 = (work.y + work.h * r.y).round();
        let x1 = (work.x + work.w * (r.x + r.w)).round();
        let y1 = (work.y + work.h * (r.y + r.h)).round();
        Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }

    /// The output picked by the `monitor` input: "current" (the window's) or an index.
    fn resolve_output(w: &Window, inputs: &Value) -> Result<Output> {
        let outs = wm::outputs()?;
        if outs.is_empty() {
            return Err(Error::msg("No displays found"));
        }
        let pick = str_input(inputs, "monitor");
        let idx = match pick.parse::<usize>() {
            Ok(i) if i < outs.len() => i,
            Ok(_) => return Err(Error::msg("That display is no longer connected")),
            Err(_) => wm::output_of(w, &outs).unwrap_or(0),
        };
        Ok(outs[idx].clone())
    }

    fn snap(id: Option<&str>, inputs: &Value, region: Region) -> Result {
        let w = wm::info(id)?;
        let out = resolve_output(&w, inputs)?;
        wm::move_to(Some(&w.id), region_rect(out.work, region))
    }

    fn center(id: Option<&str>, inputs: &Value) -> Result {
        let w = wm::info(id)?;
        let work = resolve_output(&w, inputs)?.work;
        let (cw, ch) = (w.frame.w.min(work.w), w.frame.h.min(work.h));
        wm::move_to(Some(&w.id), Rect { x: work.x + (work.w - cw) / 2.0, y: work.y + (work.h - ch) / 2.0, w: cw, h: ch })
    }

    fn move_to_next_output(id: Option<&str>) -> Result {
        let w = wm::info(id)?;
        let outs = wm::outputs()?;
        if outs.len() < 2 {
            return Err(Error::msg("Only one display is connected"));
        }
        let cur = wm::output_of(&w, &outs).unwrap_or(0);
        wm::to_output(Some(&w.id), (cur + 1) % outs.len())
    }

    /// X/Y relative to the chosen display's work area; blank or invalid keeps the current value.
    fn apply_custom_position(id: Option<&str>, inputs: &Value) -> Result {
        let w = wm::info(id)?;
        let work = resolve_output(&w, inputs)?.work;
        let x = input_int(inputs, "x").map_or(w.frame.x, |v| work.x + v as f64);
        let y = input_int(inputs, "y").map_or(w.frame.y, |v| work.y + v as f64);
        let width = input_int(inputs, "w").filter(|v| *v > 0).map_or(w.frame.w, |v| v as f64);
        let height = input_int(inputs, "h").filter(|v| *v > 0).map_or(w.frame.h, |v| v as f64);
        wm::move_to(Some(&w.id), Rect { x, y, w: width, h: height })
    }

    fn region_of(name: &str) -> Option<Region> {
        Some(match name {
            "left-half" => reg(0.0, 0.0, 0.5, 1.0),
            "right-half" => reg(0.5, 0.0, 0.5, 1.0),
            "top-half" => reg(0.0, 0.0, 1.0, 0.5),
            "bottom-half" => reg(0.0, 0.5, 1.0, 0.5),
            "top-left" => reg(0.0, 0.0, 0.5, 0.5),
            "top-right" => reg(0.5, 0.0, 0.5, 0.5),
            "bottom-left" => reg(0.0, 0.5, 0.5, 0.5),
            "bottom-right" => reg(0.5, 0.5, 0.5, 0.5),
            "left-third" => reg(0.0, 0.0, 1.0 / 3.0, 1.0),
            "center-third" => reg(1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
            "right-third" => reg(2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
            "fill" => reg(0.0, 0.0, 1.0, 1.0),
            _ => return None,
        })
    }


    // ── Window actions ──────────────────────────────────────────────────────

    fn window_key(cmd: &'static str) -> Act {
        Act::default().press(move |_| wm::op(cmd, None))
    }

    /// A key whose state follows the focused window.
    fn window_toggle(get: fn(&Window) -> bool, cmd: &'static str) -> Act {
        Act::default()
            .press(move |_| wm::toggle(cmd, None).map(|_| ()))
            .show(WINDOW_POLL, move |_| Ok(Show::state(get(&wm::active()?))))
    }

    fn snap_key(region: Region) -> Act {
        Act::default().press(move |s| snap(None, s, region))
    }

    fn move_app_window(s: &Value) -> Result {
        let app = str_input(s, "app");
        if app.is_empty() {
            return Err(Error::msg("Choose an app first"));
        }
        let Some(w) = wm::list()?.into_iter().find(|w| wm::app_matches(w, &app)) else {
            return Err(Error::msg(format!("{app} has no open window")));
        };
        let id = Some(w.id.as_str());
        let position = str_input(s, "position");
        match position.as_str() {
            "minimize" => return wm::op("minimize", id),
            "maximize" => wm::op("maximize", id)?,
            "center" => center(id, s)?,
            "custom" => apply_custom_position(id, s)?,
            "front" => {}
            region => match region_of(region) {
                Some(r) => snap(id, s, r)?,
                None => return Err(Error::msg("Choose a position")),
            },
        }
        if flag(s, "focus") || position == "front" {
            wm::op("activate", id)?;
        }
        Ok(())
    }

    /// The window "Get current" reads: the focused one, which is the app showing the settings page
    /// when its button is clicked. The user puts that window where they want, then captures it.
    fn settings_window() -> Result<Window> {
        let active = wm::call("active", json!({}))?;
        wm::info(active["id"].as_str())
    }

    /// One "Get current" answer.
    fn captured(value: f64) -> Result<Vec<(String, String)>> {
        let text = (value.round() as i64).to_string();
        Ok(vec![(text.clone(), text)])
    }

    // ── Opacity ─────────────────────────────────────────────────────────────

    fn preset_percent(inputs: &Value) -> Option<i64> {
        let raw = if inputs["preset"] == "__custom__" { str_input(inputs, "custom") } else { str_input(inputs, "preset") };
        parse_int(&raw).filter(|p| (0..=100).contains(p))
    }

    /// Flip between opaque and the chosen opacity; returns the new state.
    /// Window opacity is a KWin window property. GNOME only fades the drawn window, and its own
    /// animations reset that, so opacity is offered on Plasma only.
    fn set_opacity(id: Option<&str>, value: f64) -> Result {
        system::not_on_gnome("window opacity setting")?;
        wm::set_opacity(id, value)
    }

    fn toggle_transparency(id: Option<&str>, inputs: &Value) -> Result<&'static str> {
        system::not_on_gnome("window opacity setting")?;
        let w = wm::info(id)?;
        if w.opacity < 0.995 {
            set_opacity(Some(&w.id), 1.0)?;
            Ok("opaque")
        } else {
            set_opacity(Some(&w.id), input_int(inputs, "opacity").unwrap_or(75) as f64 / 100.0)?;
            Ok("transparent")
        }
    }

    // ── Audio ───────────────────────────────────────────────────────────────

    /// The `app` input as a stream target (default: the focused window's app).
    fn resolve_app(inputs: &Value) -> Result<audio::Target> {
        match inputs["app"].as_str() {
            Some(a) if !a.is_empty() && a != "__foreground__" => Ok(audio::Target::App(a.to_string())),
            _ => {
                let w = wm::active()?;
                Ok(audio::Target::Window { pid: w.pid, class: if w.desktop_file.is_empty() { w.app } else { w.desktop_file } })
            }
        }
    }

    fn no_stream(inputs: &Value) -> String {
        match inputs["app"].as_str() {
            Some(a) if !a.is_empty() && a != "__foreground__" => format!("\"{a}\" is not playing audio"),
            _ => "The focused app is not playing audio".into(),
        }
    }

    fn is_input(inputs: &Value) -> bool {
        inputs["flow"] == "input"
    }

    fn step(s: &Value) -> f64 {
        input_int(s, "step").unwrap_or(5) as f64
    }

    fn app_volume_key(sign: f64) -> Act {
        Act::default().press(move |s| match audio::adjust_app_volume(&resolve_app(s)?, step(s) * sign)? {
            Some(_) => Ok(()),
            None => Err(Error::msg(no_stream(s))),
        })
    }

    fn toggle_app_mute(s: &Value) -> Result {
        match audio::toggle_app_mute(&resolve_app(s)?)? {
            Some(_) => Ok(()),
            None => Err(Error::msg(no_stream(s))),
        }
    }

    /// Put the snippet on the clipboard and paste it.
    fn text_snippet(s: &Value) -> Result {
        // Placeholders ({selection}, {clipboard}, {date}…) are read before anything is copied, so
        // `{clipboard}` is the user's clipboard, not the snippet.
        let raw = s["text"].as_str().unwrap_or("");
        let text = nervedeck_sdk::os::expand(raw, nervedeck_sdk::os::placeholders::Escape::Raw).map_err(|e| Error::msg(e.to_string()))?;
        if text.is_empty() {
            return Err(Error::msg("Add the snippet's text first"));
        }
        // Typing through a virtual keyboard depends on the layout and can't produce most non-ASCII
        // text, so the snippet always goes through the clipboard.
        crate::clipboard::set_text(&text)?;
        crate::clipboard::paste()
    }

    fn set_app_volume(s: &Value) -> Result {
        let pct = preset_percent(s).ok_or_else(|| Error::msg("Volume must be a number between 0 and 100"))?;
        if audio::set_app_volume(&resolve_app(s)?, pct as f64)? == 0 {
            return Err(Error::msg(no_stream(s)));
        }
        Ok(())
    }

    fn app_volume_dial() -> Act {
        Act::default()
            .press(toggle_app_mute)
            .turn(|s, ticks| match audio::adjust_app_volume(&resolve_app(s)?, step(s) * ticks as f64)? {
                Some(_) => Ok(()),
                None => Err(Error::msg(no_stream(s))),
            })
            .show(POLL, |s| {
                let state = resolve_app(s).ok().and_then(|t| audio::app_state(&t).ok().flatten());
                let title = nervedeck_sdk::fit(app_title(s, state.as_ref().map(|a| a.name.as_str())), 12);
                Ok(match state {
                    Some(a) if a.muted => Show { value: Some("Muted".into()), ..Show::percent(a.volume as f64) },
                    Some(a) => Show::percent(a.volume as f64),
                    // Nothing playing: the bar is empty and the title still says whose volume it would be.
                    None => Show { level: Some(0.0), ..Show::value("—") },
                }
                .titled(title))
            })
    }

    /// The name of the app a per-app action works on: the picked app, or the focused window's.
    /// A desktop entry's name ("Firefox Web Browser" reads better than "firefox"), else the
    /// stream's own name, else the class.
    fn app_title(inputs: &Value, stream: Option<&str>) -> String {
        match inputs["app"].as_str() {
            Some(a) if !a.is_empty() && a != "__foreground__" => stream.map(str::to_string).unwrap_or_else(|| a.to_string()),
            _ => match wm::active() {
                Ok(w) => linux_desktop::apps::find(&w.desktop_file, &w.app).map(|e| e.name).or_else(|| stream.map(str::to_string)).unwrap_or(w.app),
                Err(_) => stream.unwrap_or("App Volume").to_string(),
            },
        }
    }

    fn device_volume_dial() -> Act {
        Act::default()
            .press(|s| audio::toggle_device_mute(is_input(s), &str_input(s, "device")).map(|_| ()))
            .turn(|s, ticks| audio::adjust_device_volume(is_input(s), &str_input(s, "device"), step(s) * ticks as f64).map(|_| ()))
            .show(POLL, |s| {
                let (input, id) = (is_input(s), str_input(s, "device"));
                let volume = audio::device_volume(input, &id)?;
                // The picked device's name; "Output" / "Microphone" for whatever is the default now.
                let title = if id.is_empty() || id == audio::DEFAULT_DEVICE {
                    (if input { "Microphone" } else { "Output" }).to_string()
                } else {
                    let name = audio::devices(input).ok().and_then(|l| l.into_iter().find(|d| d.id == id)).map(|d| d.name);
                    nervedeck_sdk::fit(name.unwrap_or_else(|| id.clone()), 12)
                };
                Ok(match audio::device_muted(input, &id) {
                    Ok(true) => Show { value: Some("Muted".into()), ..Show::percent(volume as f64) },
                    _ => Show::percent(volume as f64),
                }
                .titled(title))
            })
    }

    fn set_audio_device() -> Act {
        Act::default()
            .press(|s| {
                let id = str_input(s, "device");
                if id.is_empty() {
                    return Err(Error::msg("Choose a device first"));
                }
                audio::set_default(is_input(s), &id)
            })
            .show(POLL, |s| {
                let id = str_input(s, "device");
                Ok(Show::state(!id.is_empty() && audio::default_device(is_input(s)).as_deref() == Some(id.as_str())))
            })
    }

    fn toggle_audio_device() -> Act {
        Act::default()
            .press(|s| {
                let (a, b) = (str_input(s, "device"), str_input(s, "device_b"));
                if a.is_empty() || b.is_empty() {
                    return Err(Error::msg("Choose both devices first"));
                }
                let input = is_input(s);
                // From A (or anything else) go to B; from B go back to A.
                let to_b = audio::default_device(input).as_deref() != Some(b.as_str());
                audio::set_default(input, if to_b { &b } else { &a })
            })
            .show(POLL, |s| Ok(Show::state(audio::default_device(is_input(s)).as_deref() == Some(str_input(s, "device_b").as_str()))))
    }

    fn device_list(s: &Value, with_default: bool) -> Result<Vec<(String, String)>> {
        let mut list = vec![];
        if with_default {
            list.push((audio::DEFAULT_DEVICE.to_string(), "Default device".to_string()));
        }
        list.extend(audio::devices(is_input(s))?.into_iter().map(|d| (d.id, d.name)));
        Ok(list)
    }

    // ── Brightness ──────────────────────────────────────────────────────────

    fn set_brightness(s: &Value, percent: f64) -> Result {
        for id in brightness_targets(s)? {
            brightness::set(&id, percent.round().clamp(0.0, 100.0))?;
        }
        Ok(())
    }

    fn brightness_dial() -> Act {
        Act::default()
            .turn(|s, ticks| set_brightness(s, brightness_first(s)? + number(s, "step").filter(|v| *v > 0.0).unwrap_or(5.0) * ticks as f64))
            .show(Duration::from_secs(5), |s| {
                // One display is named; "All displays" is just "Brightness".
                let title = match brightness_targets(s)?.as_slice() {
                    [one] if s["display"].as_str().is_some_and(|d| d != BRIGHTNESS_ALL && !d.is_empty()) => {
                        let name = brightness::monitors().ok().and_then(|m| m.into_iter().find(|m| &m.id == one)).map(|m| m.name);
                        nervedeck_sdk::fit(name.unwrap_or_else(|| one.clone()), 12)
                    }
                    _ => "Brightness".to_string(),
                };
                Ok(Show::percent(brightness_first(s)?).titled(title))
            })
    }

    // ── System ──────────────────────────────────────────────────────────────

    /// CPU use is the change since the previous reading, so every key shares one reading a second.
    fn stat(stat: &str, gpu: &str) -> Result<(&'static str, Option<f64>)> {
        static CPU: Mutex<Option<(Instant, Option<f64>)>> = Mutex::new(None);
        if stat != "cpu" && !stat.is_empty() {
            return stats::read(stat, gpu);
        }
        let mut last = CPU.lock().unwrap();
        if let Some((at, value)) = *last {
            if at.elapsed() < Duration::from_millis(900) {
                return Ok(("CPU", value));
            }
        }
        let (name, value) = stats::read("cpu", gpu)?;
        *last = Some((Instant::now(), value));
        Ok((name, value))
    }

    fn system_stats() -> Act {
        Act::default().press(|_| system::system_monitor()).show(Duration::from_secs(1), |s| {
            let (name, percent) = stat(&str_input(s, "stat"), &str_input(s, "gpu"))?;
            Ok(match percent {
                Some(p) => Show { image: Some(stats::gauge(p)), ..Show::title(format!("{name} {p:.0}%")) },
                None if name == "CPU" => Show::title(format!("{name} …")),
                None => Show::title(format!("{name} n/a")),
            })
        })
    }

    fn radio_of(s: &Value) -> &'static str {
        if s["radio"] == "bluetooth" {
            "bluetooth"
        } else {
            "wifi"
        }
    }

    fn ping_label(host: &str) -> String {
        match system::ping(host, 2000) {
            Ok(Some(ms)) => format!("{ms} ms"),
            Ok(None) => "Timeout".into(),
            Err(e) => nervedeck_sdk::fit(e.message(), 12),
        }
    }

    fn key(run: fn() -> Result) -> Act {
        Act::default().press(move |_| run())
    }

    /// GNOME needs the NerveDeck Shell extension; install or update it in the background.
    fn prepare_gnome() {
        if linux_desktop::desktop() != linux_desktop::Desktop::Gnome {
            return;
        }
        std::thread::spawn(|| match linux_desktop::gnome::ensure_installed() {
            Ok(linux_desktop::gnome::Install::Running) => log("GNOME extension running"),
            Ok(linux_desktop::gnome::Install::NeedsRelogin) => log("GNOME extension installed; it starts at the next login"),
            Err(e) => log(format!("GNOME extension: {}", e.message())),
        });
    }

    // ── The plugin ──────────────────────────────────────────────────────────

    pub fn plugin() -> Plugin {
        log(format!("desktop: {:?}", linux_desktop::desktop()));
        prepare_gnome();
        let mute = |s: &Value| audio::toggle_device_mute(is_input(s), &str_input(s, "device")).map(|_| ());
        let mut p = Plugin::new("com.nervedeck.linux-tools", include_str!("../defaults.json"))
            // Current window
            .action("minimize", window_key("minimize"))
            .action("maximize", window_key("maximize"))
            .action("restore", window_key("restore"))
            .action("close-window", window_key("close"))
            .action("send-to-back", window_key("lower"))
            .action("toggle-max-restore", window_toggle(|w| w.maximized, "toggle-maximize"))
            .action("toggle-fullscreen", window_toggle(|w| w.fullscreen, "toggle-fullscreen"))
            .action("toggle-always-on-top", window_toggle(|w| w.above, "toggle-above"))
            // GNOME doesn't let anyone remove a window's border; the action reports that there.
            .action("toggle-borderless", window_toggle(|w| w.no_border, "toggle-border"))
            .action(
                "toggle-transparency",
                Act::default().press(|s| toggle_transparency(None, s).map(|_| ())).show(WINDOW_POLL, |_| Ok(Show::state(wm::active()?.opacity < 0.995))),
            )
            .action(
                "set-opacity",
                Act::default().press(|s| match preset_percent(s) {
                    Some(pct) => set_opacity(None, pct as f64 / 100.0),
                    None => Err(Error::msg("Opacity must be a number between 10 and 100")),
                }),
            )
            // Position
            .action("move-next-monitor", Act::default().press(|_| move_to_next_output(None)))
            .action("center-window", Act::default().press(|s| center(None, s)))
            .action("custom-position", Act::default().press(|s| apply_custom_position(None, s)))
            .action("move-app-window", Act::default().press(move_app_window));
        for (name, region) in [
            ("move-left-half", "left-half"),
            ("move-right-half", "right-half"),
            ("move-top-half", "top-half"),
            ("move-bottom-half", "bottom-half"),
            ("move-top-left", "top-left"),
            ("move-top-right", "top-right"),
            ("move-bottom-left", "bottom-left"),
            ("move-bottom-right", "bottom-right"),
            ("move-left-third", "left-third"),
            ("move-center-third", "center-third"),
            ("move-right-third", "right-third"),
            ("fill-display", "fill"),
        ] {
            p = p.action(name, snap_key(region_of(region).expect("a named region")));
        }
        p
            // Workspaces and desktop
            .action("desktop-previous", key(|| system::desktop_switch("prev")))
            .action("desktop-next", key(|| system::desktop_switch("next")))
            .action("desktop-new", key(|| system::desktop_switch("new")))
            .action("desktop-close", key(|| system::desktop_switch("close")))
            .action("overview", key(system::overview))
            .action("present-windows", key(system::present_windows))
            .action("app-launcher", key(system::app_launcher))
            .action("search", key(system::search))
            .action("show-desktop", key(system::show_desktop))
            .action("screen-snip", key(system::screenshot))
            .action("emoji-panel", key(system::emoji_picker))
            .action("file-manager", key(system::file_manager))
            .action("open-settings", key(system::settings))
            .action("system-monitor", key(system::system_monitor))
            .action("system-stats", system_stats())
            .action("lock-screen", key(system::lock_screen))
            .action("sleep-display", key(system::sleep_display))
            .action(
                "radio-toggle",
                Act::default()
                    .press(|s| system::set_radio(radio_of(s), !system::radio_on(radio_of(s))?).map(|_| ()))
                    .show(POLL, |s| Ok(Show::state(system::radio_on(radio_of(s))?))),
            )
            .action(
                "power-profile",
                Act::default()
                    .press(|s| system::set_profile(&str_input(s, "profile")))
                    .show(POLL, |s| Ok(Show::state(system::active_profile()? == str_input(s, "profile")))),
            )
            // Pressing it re-reads at once, as every press does.
            .action("ping", Act::default().show(Duration::from_secs(5), |s| Ok(Show::title(ping_label(&str_input(s, "host"))))))
            // Audio
            .action("text-snippet", Act::default().press(text_snippet))
            .action("set-app-volume", Act::default().press(set_app_volume))
            .action("app-volume-up", app_volume_key(1.0))
            .action("app-volume-down", app_volume_key(-1.0))
            .action(
                "toggle-app-mute",
                Act::default().press(toggle_app_mute).show(POLL, |s| {
                    let state = resolve_app(s).ok().and_then(|t| audio::app_state(&t).ok().flatten());
                    // The key says whose sound it mutes, which is what "Current Window" can't.
                    let title = nervedeck_sdk::fit(app_title(s, state.as_ref().map(|a| a.name.as_str())), 10);
                    Ok(Show { title: Some(title), ..Show::state(state.is_some_and(|a| a.muted)) })
                }),
            )
            .action("app-volume-dial", app_volume_dial())
            .action(
                "toggle-mic-mute",
                Act::default()
                    .press(|_| audio::toggle_device_mute(true, audio::DEFAULT_DEVICE).map(|_| ()))
                    .show(POLL, |_| Ok(Show::state(audio::device_muted(true, audio::DEFAULT_DEVICE)?))),
            )
            .action(
                "push-to-talk",
                Act::default()
                    .press(|_| audio::set_device_mute(true, audio::DEFAULT_DEVICE, false))
                    .release(|_| audio::set_device_mute(true, audio::DEFAULT_DEVICE, true))
                    .show(POLL, |_| Ok(Show::state(!audio::device_muted(true, audio::DEFAULT_DEVICE)?))),
            )
            .action("set-audio-device", set_audio_device())
            .action("toggle-audio-device", toggle_audio_device())
            .action("device-mute", Act::default().press(mute).show(POLL, |s| Ok(Show::state(audio::device_muted(is_input(s), &str_input(s, "device"))?))))
            .action("device-volume-dial", device_volume_dial())
            // Display brightness
            .action("brightness-dial", brightness_dial())
            .action(
                "set-brightness",
                Act::default().press(|s| match number(s, "value").filter(|v| (0.0..=100.0).contains(v)) {
                    Some(v) => set_brightness(s, v),
                    None => Err(Error::msg("Brightness must be 0–100")),
                }),
            )
            // Lists for the settings pages
            .list("brightness-displays", |_| {
                let mut list = vec![(BRIGHTNESS_ALL.to_string(), "All displays".to_string())];
                list.extend(brightness::monitors()?.into_iter().map(|m| {
                    let name = if m.internal { format!("{} (built-in)", m.name) } else { m.name };
                    (m.id, name)
                }));
                Ok(list)
            })
            // One GPU: just "Automatic". Several: pick one, or follow the busiest.
            .list("get-gpus", |_| {
                let all = stats::gpus();
                let mut list = vec![("auto".to_string(), if all.len() > 1 { "Busiest GPU" } else { "Automatic" }.to_string())];
                if all.len() > 1 {
                    list.extend(all.into_iter().map(|g| (g.id, g.name)));
                }
                Ok(list)
            })
            .list("get-monitors", |_| {
                let mut list = vec![("current".to_string(), "Current Monitor (where window is)".to_string())];
                for o in wm::outputs()? {
                    let name = if o.name.is_empty() { String::new() } else { format!(" ({})", o.name) };
                    let primary = if o.primary { " Primary" } else { "" };
                    list.push((o.index.to_string(), format!("Monitor {}{name}{primary} — {}×{}", o.index + 1, o.frame.w, o.frame.h)));
                }
                Ok(list)
            })
            .list("get-window-x", |s| {
                let w = settings_window()?;
                captured(w.frame.x - resolve_output(&w, s)?.work.x)
            })
            .list("get-window-y", |s| {
                let w = settings_window()?;
                captured(w.frame.y - resolve_output(&w, s)?.work.y)
            })
            .list("get-window-w", |_| captured(settings_window()?.frame.w))
            .list("get-window-h", |_| captured(settings_window()?.frame.h))
            .list("get-open-apps", |_| {
                let mut seen: Vec<(String, String)> = vec![];
                for w in wm::list()? {
                    let key = if w.desktop_file.is_empty() { w.app.clone() } else { w.desktop_file.clone() };
                    if !key.is_empty() && !seen.iter().any(|(k, _)| k.eq_ignore_ascii_case(&key)) {
                        seen.push((key, w.app_name()));
                    }
                }
                Ok(seen)
            })
            .list("get-audio-apps", |_| {
                let mut list = vec![("__foreground__".to_string(), "Current Window (focused app)".to_string())];
                list.extend(audio::stream_apps()?);
                Ok(list)
            })
            .list("get-audio-devices", |s| device_list(s, true))
            .list("get-audio-devices-fixed", |s| device_list(s, false))
            .list("get-power-profiles", |_| Ok(system::power_profiles()?.into_iter().map(|id| (id.clone(), system::profile_label(&id))).collect()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn regions_snap_to_whole_pixels_without_gaps() {
            let work = Rect { x: 0.0, y: 32.0, w: 2560.0, h: 1354.0 };
            let left = region_rect(work, reg(0.0, 0.0, 1.0 / 3.0, 1.0));
            let mid = region_rect(work, reg(1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0));
            let right = region_rect(work, reg(2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0));
            assert_eq!(left.x + left.w, mid.x);
            assert_eq!(mid.x + mid.w, right.x);
            assert_eq!(right.x + right.w, 2560.0);
            assert_eq!(region_rect(work, reg(0.0, 0.5, 0.5, 0.5)), Rect { x: 0.0, y: 709.0, w: 1280.0, h: 677.0 });
        }

        #[test]
        fn parse_int_takes_leading_number() {
            assert_eq!(parse_int(" 120px"), Some(120));
            assert_eq!(parse_int("-5"), Some(-5));
            assert_eq!(parse_int("x"), None);
        }

        #[test]
        fn every_named_region_resolves() {
            for r in ["left-half", "right-half", "top-half", "bottom-half", "top-left", "top-right", "bottom-left", "bottom-right", "left-third", "center-third", "right-third", "fill"] {
                assert!(region_of(r).is_some(), "{r}");
            }
            assert!(region_of("custom").is_none());
        }

        /// Every action in the manifest has behaviour, and nothing else does.
        #[test]
        fn the_manifest_and_the_code_name_the_same_actions() {
            let manifest: Value = plugin_kit::serde_json::from_str(include_str!("../manifest.json")).unwrap();
            let mut listed: Vec<&str> = manifest["Actions"].as_array().unwrap().iter().filter_map(|a| a["UUID"].as_str()?.strip_prefix("com.nervedeck.linux-tools.")).collect();
            listed.sort_unstable();
            assert_eq!(plugin().names(), listed);
        }
    }
}
