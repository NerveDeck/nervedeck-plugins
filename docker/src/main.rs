//! Docker: start, stop and restart containers and Compose projects, and show their state, through the
//! Docker Engine API (Docker Desktop, Docker Engine, rootless Docker, Colima, OrbStack and Podman all
//! serve it on a local socket).

mod engine;

use engine::{Container, Endpoint, Engine};
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::sync::Mutex;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(3);

/// The engine that answered last; searched again when it stops answering.
static ENDPOINT: Mutex<Option<Endpoint>> = Mutex::new(None);

fn engine() -> Result<Engine> {
    if let Some(ep) = ENDPOINT.lock().unwrap().clone() {
        return Ok(Engine { endpoint: ep });
    }
    let e = Engine::find()?;
    *ENDPOINT.lock().unwrap() = Some(e.endpoint.clone());
    Ok(e)
}

/// Run `f` against the engine; when the remembered socket fails, search once more.
fn with_engine<T>(f: impl Fn(&Engine) -> Result<T>) -> Result<T> {
    let e = engine()?;
    match f(&e) {
        Err(err) if err.message().starts_with("Could not reach") => {
            *ENDPOINT.lock().unwrap() = None;
            f(&engine()?)
        }
        r => r,
    }
}

fn containers() -> Result<Vec<Container>> {
    with_engine(|e| e.containers())
}

fn find(name: &str) -> Result<Container> {
    if name.is_empty() {
        return Err(Error::msg("Choose a container"));
    }
    containers()?.into_iter().find(|c| c.name == name || c.id.starts_with(name)).ok_or_else(|| Error::msg(format!("No container named {name}")))
}

fn project(name: &str) -> Result<Vec<Container>> {
    if name.is_empty() {
        return Err(Error::msg("Choose a Compose project"));
    }
    let list: Vec<Container> = containers()?.into_iter().filter(|c| c.project.as_deref() == Some(name)).collect();
    if list.is_empty() {
        return Err(Error::msg(format!("No containers in project {name}")));
    }
    Ok(list)
}

/// Short text for a key: "Up 3 hours", "healthy", "Exited (0)".
fn status_label(c: &Container) -> String {
    let s = c.status.split(" (").next().unwrap_or(&c.status).to_string();
    let name = nervedeck_sdk::fit(&c.name, 12);
    match (c.running(), c.health()) {
        (true, Some(h)) => format!("{name}\n{h}"),
        (true, None) => format!("{name}\n{}", nervedeck_sdk::fit(&s, 12)),
        (false, _) => format!("{name}\n{}", if c.state == "exited" { "Stopped" } else { &c.state }),
    }
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

/// A key that runs `verb` on its container.
fn verb(verb: &'static str) -> Act {
    Act::default().press(move |s| {
        let c = find(text(s, "container"))?;
        with_engine(|e| e.act(verb, &c.name))
    })
}

fn container() -> Act {
    Act::default()
        .press(|s| {
            let c = find(text(s, "container"))?;
            let verb = if c.running() { "stop" } else { "start" };
            with_engine(|e| e.act(verb, &c.name))
        })
        .show(POLL, |s| Ok(Show::state(find(text(s, "container"))?.running())))
}

fn status() -> Act {
    Act::default().show(POLL, |s| {
        let c = find(text(s, "container"))?;
        let icon = match (c.running(), c.health()) {
            (true, Some("unhealthy")) => "heart-crack",
            (true, _) => "circle-check",
            (false, _) => "circle-stop",
        };
        Ok(Show { image: Some(format!("icons/keys/{icon}")), ..Show::title(status_label(&c)) })
    })
}

fn compose() -> Act {
    Act::default()
        .press(|s| {
            let list = project(text(s, "project"))?;
            // Any container up: stop them all; none up: start them all.
            let verb = if list.iter().any(Container::running) { "stop" } else { "start" };
            let mut failed = vec![];
            for c in &list {
                if let Err(e) = with_engine(|en| en.act(verb, &c.name)) {
                    failed.push(format!("{}: {}", c.name, e.message()));
                }
            }
            if failed.is_empty() {
                Ok(())
            } else {
                Err(Error::msg(failed.join("; ")))
            }
        })
        .show(POLL, |s| {
            let list = project(text(s, "project"))?;
            let up = list.iter().filter(|c| c.running()).count();
            Ok(Show { state: Some(u32::from(up > 0)), ..Show::title(format!("{}\n{up}/{} up", text(s, "project"), list.len())) })
        })
}

fn running_count() -> Act {
    Act::default().show(POLL, |_| {
        let list = containers()?;
        Ok(Show::title(format!("{} / {}\nrunning", list.iter().filter(|c| c.running()).count(), list.len())))
    })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.docker", include_str!("../defaults.json"))
        .action("container", container())
        .action("start", verb("start"))
        .action("stop", verb("stop"))
        .action("restart", verb("restart"))
        .action("status", status())
        .action("project", compose())
        .action("running-count", running_count())
        .list("containers", |_| Ok(containers()?.into_iter().map(|c| (c.name.clone(), format!("{} ({})", c.name, c.image))).collect()))
        .list("projects", |_| {
            let mut names: Vec<String> = containers()?.into_iter().filter_map(|c| c.project).collect();
            names.sort();
            names.dedup();
            Ok(names.into_iter().map(|n| (n.clone(), n)).collect())
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        let c = Container { id: "a".into(), name: "db".into(), state: "running".into(), status: "Up 3 hours".into(), image: "pg".into(), project: None };
        assert_eq!(status_label(&c), "db\nUp 3 hours");
        let c = Container { status: "Up 3 hours (unhealthy)".into(), ..c };
        assert_eq!(status_label(&c), "db\nunhealthy");
        let c = Container { state: "exited".into(), status: "Exited (0) 2 days ago".into(), ..c };
        assert_eq!(status_label(&c), "db\nStopped");
    }
}
