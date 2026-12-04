//! Slides: run a slide show: next / previous slide, start, end, go to a slide, black or white screen
//! and a slide counter. PowerPoint (Windows, macOS), Keynote (macOS) and LibreOffice Impress (every
//! OS), each through its own automation interface.

mod impress;
mod office;

use office::Op;
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
enum App {
    PowerPoint,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Keynote,
    Impress,
}

/// Apps on this OS, in the order Auto looks for them.
fn apps() -> Vec<App> {
    if cfg!(target_os = "macos") {
        vec![App::PowerPoint, App::Keynote, App::Impress]
    } else if cfg!(windows) {
        vec![App::PowerPoint, App::Impress]
    } else {
        vec![App::Impress]
    }
}

#[allow(unused_variables)]
fn show_running(app: App) -> bool {
    match app {
        #[cfg(any(windows, target_os = "macos"))]
        App::PowerPoint => office::powerpoint::show_running(),
        #[cfg(target_os = "macos")]
        App::Keynote => office::keynote::show_running(),
        App::Impress => impress::running(),
        #[allow(unreachable_patterns)]
        _ => false,
    }
}

#[allow(unused_variables)]
fn app_running(app: App) -> bool {
    match app {
        #[cfg(any(windows, target_os = "macos"))]
        App::PowerPoint => office::powerpoint::running(),
        #[cfg(target_os = "macos")]
        App::Keynote => office::keynote::running(),
        App::Impress => impress::show().is_ok(),
        #[allow(unreachable_patterns)]
        _ => false,
    }
}

/// The app a key drives: the one chosen, or (Auto) the one presenting, else the one open.
fn pick(s: &Value) -> Result<App> {
    let chosen = match s["app"].as_str().unwrap_or("auto") {
        "powerpoint" => Some(App::PowerPoint),
        "keynote" => Some(App::Keynote),
        "impress" => Some(App::Impress),
        _ => None,
    };
    if let Some(a) = chosen.filter(|a| apps().contains(a)) {
        return Ok(a);
    }
    let all = apps();
    if let Some(a) = all.iter().copied().find(|a| show_running(*a)) {
        return Ok(a);
    }
    // Nothing presenting: an open app (so Start works). LibreOffice is last: it needs pairing.
    if let Some(a) = all.iter().copied().find(|a| *a != App::Impress && app_running(*a)) {
        return Ok(a);
    }
    match impress::show() {
        Ok(_) => Ok(App::Impress),
        // A pairing prompt is worth showing; "not reachable" is not, when other apps exist.
        Err(e) if e.message() != impress::NOT_LISTENING || all.len() == 1 => Err(e),
        Err(_) => Err(Error::msg(if cfg!(target_os = "macos") { "Open a presentation in PowerPoint, Keynote or LibreOffice Impress" } else { "Open a presentation in PowerPoint or LibreOffice Impress" })),
    }
}

fn run(app: App, op: Op) -> Result<()> {
    match app {
        #[cfg(any(windows, target_os = "macos"))]
        App::PowerPoint => office::powerpoint::run(op),
        #[cfg(target_os = "macos")]
        App::Keynote => office::keynote::run(op),
        App::Impress => {
            let n = match op {
                Op::Goto(n) => (n - 1).max(0).to_string(),
                _ => String::new(),
            };
            let cmd: &[&str] = match op {
                Op::Next => &["transition_next"],
                Op::Previous => &["transition_previous"],
                Op::Start => &["presentation_start"],
                Op::Stop => &["presentation_stop"],
                Op::Goto(_) => &["goto_slide", &n],
                // LibreOffice blanks to black only.
                Op::Black | Op::White => &["presentation_blank_screen"],
                Op::Resume => &["presentation_resume"],
            };
            if !matches!(op, Op::Start) && !impress::show()?.running {
                return Err(Error::msg(office::NO_SHOW));
            }
            impress::send(cmd)
        }
        #[allow(unreachable_patterns)]
        _ => Err(Error::msg("This app isn't available on this computer")),
    }
}

/// (current slide, slide count), 1-based, while a show runs.
fn position(app: App) -> Result<Option<(i64, i64)>> {
    match app {
        #[cfg(any(windows, target_os = "macos"))]
        App::PowerPoint => office::powerpoint::position(),
        #[cfg(target_os = "macos")]
        App::Keynote => office::keynote::position(),
        App::Impress => {
            let s = impress::show()?;
            Ok(s.running.then_some((s.slide + 1, s.count)))
        }
        #[allow(unreachable_patterns)]
        _ => Ok(None),
    }
}

/// The screen that was blanked last: (app, black).
static BLANK: Mutex<Option<(App, bool)>> = Mutex::new(None);

/// PowerPoint reports whether the screen is blanked; the others don't, so the plugin remembers.
#[allow(unused_variables)]
fn blanked(app: App, black: bool) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    if app == App::PowerPoint {
        if let Ok(b) = office::powerpoint::blank() {
            return b == Some(black);
        }
    }
    *BLANK.lock().unwrap() == Some((app, black))
}

fn step(op: Op) -> Act {
    Act::default().press(move |s| run(pick(s)?, op))
}

fn blank(black: bool) -> Act {
    Act::default()
        .press(move |s| {
            let app = pick(s)?;
            let was = blanked(app, black);
            run(app, if was { Op::Resume } else if black { Op::Black } else { Op::White })?;
            *BLANK.lock().unwrap() = (!was).then_some((app, black));
            Ok(())
        })
        .show(Duration::from_secs(60), move |s| {
            // Only what is remembered: asking every app which is presenting is a press's job.
            let chosen = s["app"].as_str().unwrap_or("auto");
            let on = BLANK.lock().unwrap().is_some_and(|(app, b)| b == black && (chosen == "auto" || chosen == app.id()));
            Ok(Show::state(on))
        })
}

impl App {
    /// Its value in the settings page.
    fn id(self) -> &'static str {
        match self {
            App::PowerPoint => "powerpoint",
            App::Keynote => "keynote",
            App::Impress => "impress",
        }
    }
}

fn counter_text(p: Option<(i64, i64)>) -> String {
    match p {
        Some((cur, total)) if total > 0 => format!("{cur} / {total}"),
        Some((cur, _)) => cur.to_string(),
        None => "No show".into(),
    }
}

fn goto(s: &Value) -> Result {
    let typed = s["slide"].as_f64().or_else(|| s["slide"].as_str()?.trim().parse().ok());
    let Some(n) = typed.filter(|n| *n >= 1.0) else { return Err(Error::msg("Slide number must be 1 or more")) };
    run(pick(s)?, Op::Goto(n as i64))
}

fn counter() -> Act {
    Act::default()
        .press(|s| {
            let app = pick(s)?;
            run(app, Op::Next)?;
            if app == App::Impress {
                impress::settle(300);
            }
            Ok(())
        })
        .show(Duration::from_secs(1), |s| {
            let app = match pick(s) {
                Ok(a) => a,
                // While LibreOffice waits for pairing, show the PIN to type there.
                Err(e) if e.message().starts_with("Pair NerveDeck") => return Ok(Show::title(format!("PIN {}", impress::pin()))),
                Err(_) => return Ok(Show::title("No show")),
            };
            Ok(Show::title(counter_text(position(app).unwrap_or(None))))
        })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.slides", include_str!("../defaults.json"))
        .action("next", step(Op::Next))
        .action("previous", step(Op::Previous))
        .action("start", step(Op::Start))
        .action("end", step(Op::Stop))
        .action("goto", Act::default().press(goto))
        .action("black", blank(true))
        .action("white", blank(false))
        .action("counter", counter())
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_shows_the_place() {
        assert_eq!(counter_text(Some((3, 12))), "3 / 12");
        assert_eq!(counter_text(None), "No show");
        assert!(apps().contains(&App::Impress));
    }
}
