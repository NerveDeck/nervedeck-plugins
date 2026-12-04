//! Game Launcher: launch installed games (Steam, Epic, GOG Galaxy, Ubisoft Connect, Heroic, Lutris),
//! open the launchers' pages, and close a running game.

mod launchers;
mod library;
mod procs;

use nervedeck_sdk::stream_deck;
use library::Game;
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Reading every manifest is quick, but keys share one scan for a little while.
static GAMES: Mutex<Option<(Instant, Vec<Game>)>> = Mutex::new(None);

fn games() -> Vec<Game> {
    if let Some((at, g)) = GAMES.lock().unwrap().as_ref() {
        if at.elapsed() < Duration::from_secs(20) {
            return g.clone();
        }
    }
    let g = library::all_games();
    *GAMES.lock().unwrap() = Some((Instant::now(), g.clone()));
    g
}

fn launch(key: &str) -> Result<()> {
    if let Some(id) = key.strip_prefix("gog:") {
        return launchers::launch_gog(id);
    }
    let url = library::launch_url(key).ok_or_else(|| Error::msg("Choose a game"))?;
    stream_deck::system::open_url(&url);
    Ok(())
}

fn store_label(store: &str) -> &'static str {
    match store {
        "epic" => "Epic",
        "gog" => "GOG",
        "ubisoft" => "Ubisoft",
        "heroic" => "Heroic",
        "lutris" => "Lutris",
        _ => "Steam",
    }
}

/// Launcher pages: (value, label, URL, OSes).
const PAGES: &[(&str, &str, &str, &[&str])] = &[
    ("steam-library", "Steam ▸ Library", "steam://open/games", &["windows", "macos", "linux"]),
    ("steam-store", "Steam ▸ Store", "steam://store", &["windows", "macos", "linux"]),
    ("steam-friends", "Steam ▸ Friends", "steam://open/friends", &["windows", "macos", "linux"]),
    ("steam-downloads", "Steam ▸ Downloads", "steam://open/downloads", &["windows", "macos", "linux"]),
    ("steam-settings", "Steam ▸ Settings", "steam://open/settings", &["windows", "macos", "linux"]),
    ("steam-bigpicture", "Steam ▸ Big Picture", "steam://open/bigpicture", &["windows", "macos", "linux"]),
    ("epic-store", "Epic Games ▸ Store", "com.epicgames.launcher://store", &["windows", "macos"]),
];

const RUNNING: &str = "__running__";

/// Close Game: ask the game's processes (or every known game's) to close, and terminate the
/// ones still running after `grace` (none: only ask).
fn close_game(key: &str, grace: Option<Duration>) -> Result<String> {
    let all = games();
    let picked: Vec<&Game> = if key == RUNNING || key.is_empty() { all.iter().collect() } else { all.iter().filter(|g| g.key == key).collect() };
    if picked.is_empty() {
        return Err(Error::msg("This game isn't installed any more"));
    }
    let owners: Vec<procs::Owner> = picked.iter().filter_map(|g| procs::Owner::of(g)).collect();
    if owners.is_empty() {
        return Err(Error::msg("The launcher doesn't say where this game is installed"));
    }
    let found = procs::find(&owners);
    if found.is_empty() {
        return Err(Error::msg(if key == RUNNING || key.is_empty() { "No game is running" } else { "The game isn't running" }));
    }
    let name = picked.iter().find(|g| procs::Owner::of(g).is_some_and(|o| found.iter().any(|(_, e)| o.owns(e)))).map(|g| g.name.clone()).unwrap_or_default();
    let pids: Vec<u32> = found.iter().map(|p| p.0).collect();
    procs::close(&pids);
    if let Some(grace) = grace {
        std::thread::spawn(move || {
            let until = Instant::now() + grace;
            while Instant::now() < until {
                std::thread::sleep(Duration::from_millis(250));
                // Still running, and still the same program (a pid can be reused).
                if !procs::find(&owners).iter().any(|(p, _)| pids.contains(p)) {
                    return;
                }
            }
            let left: Vec<u32> = procs::find(&owners).into_iter().map(|p| p.0).filter(|p| pids.contains(p)).collect();
            procs::kill(&left);
        });
    }
    Ok(name)
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

fn installed() -> Vec<Game> {
    let mut v = games();
    v.sort_by_key(|g| g.name.to_lowercase());
    v
}

fn option(g: Game) -> (String, String) {
    let label = format!("{} · {}", g.name, store_label(g.store));
    (g.key, label)
}

/// The game's icon and name, refreshed now and then (the library cache can change).
fn launch_key() -> Act {
    Act::default().press(|s| launch(text(s, "game"))).show(Duration::from_secs(300), |s| {
        let key = text(s, "game");
        let Some(g) = games().into_iter().find(|g| g.key == key) else { return Ok(Show::default()) };
        let image = g.icon.as_deref().and_then(library::icon_uri);
        let title = (s["show_name"] != false && s["show_name"] != "false").then_some(g.name);
        Ok(Show { image, title, ..Default::default() })
    })
}

fn open_page(s: &Value) -> Result {
    let want = Some(text(s, "page")).filter(|p| !p.is_empty()).unwrap_or("steam-library");
    let page = PAGES.iter().find(|p| p.0 == want).ok_or_else(|| Error::msg("Choose a page"))?;
    stream_deck::system::open_url(page.2);
    Ok(())
}

fn close(s: &Value) -> Result {
    let grace = match text(s, "force") {
        "never" => None,
        v => Some(Duration::from_secs(v.parse().unwrap_or(5))),
    };
    close_game(text(s, "game"), grace).map(|_| ())
}

fn main() -> Result {
    Plugin::new("com.nervedeck.game-launcher", include_str!("../defaults.json"))
        .action("launch", launch_key())
        .action("open-page", Act::default().press(open_page))
        .action("close", Act::default().press(close))
        .list("games", |_| match installed() {
            v if v.is_empty() => Err(Error::msg("No installed games found")),
            v => Ok(v.into_iter().map(option).collect()),
        })
        .list("running-games", |_| {
            let mut list = vec![(RUNNING.to_string(), "Any running game".to_string())];
            list.extend(installed().into_iter().filter(|g| procs::Owner::of(g).is_some()).map(option));
            Ok(list)
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_urls() {
        assert!(PAGES.iter().any(|p| p.0 == "steam-library"));
        assert_eq!(store_label("epic"), "Epic");
        assert_eq!(store_label("steam"), "Steam");
    }
}
