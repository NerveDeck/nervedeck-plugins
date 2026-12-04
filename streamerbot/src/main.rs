//! Streamer.bot: run actions (with arguments) and code triggers, and show a global variable on a
//! key, over Streamer.bot's own WebSocket server. Streamer.bot then reaches Twitch, YouTube, Kick,
//! OBS and the rest.

mod sb;

use nervedeck_sdk::os::{expand, placeholders::Escape};
use plugin_kit::{json, Act, Error, Plugin, Result, Show, Value};
use sb::Endpoint;
use std::time::Duration;

fn endpoint() -> Endpoint {
    let or = |value: String, default: &str| if value.is_empty() { default.to_string() } else { value };
    Endpoint {
        host: or(plugin_kit::global("host"), "127.0.0.1"),
        port: or(plugin_kit::global("port"), "8080"),
        password: nervedeck_sdk::secrets::get("STREAMERBOT_PASSWORD").unwrap_or_default(),
    }
}

fn call(request: &str, body: Value) -> Result<Value> {
    sb::call(&endpoint(), request, body).map_err(Error::msg)
}

fn text<'a>(settings: &'a Value, key: &str) -> &'a str {
    settings[key].as_str().unwrap_or("").trim()
}

fn args(settings: &Value) -> Result<Value> {
    let raw = expand(text(settings, "args"), Escape::Raw).map_err(|e| Error::msg(e.to_string()))?;
    sb::parse_args(&raw).map_err(Error::msg)
}

/// Every action as a choice, by group then name.
fn action_list(reply: &Value) -> Vec<(String, String)> {
    let mut list: Vec<(String, String, String, bool)> = reply["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some((
                a["group"].as_str().unwrap_or_default().to_string(),
                a["name"].as_str().unwrap_or_default().to_string(),
                a["id"].as_str()?.to_string(),
                a["enabled"].as_bool().unwrap_or(true),
            ))
        })
        .collect();
    list.sort();
    list.into_iter()
        .map(|(group, name, id, enabled)| {
            let label = if group.is_empty() { name } else { format!("{group} / {name}") };
            (id, if enabled { label } else { format!("{label} (disabled)") })
        })
        .collect()
}

fn trigger_list(reply: &Value) -> Vec<(String, String)> {
    reply["triggers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let name = t["name"].as_str()?;
            let label = match t["category"].as_str().filter(|c| !c.is_empty()) {
                Some(c) => format!("{c} / {name}"),
                None => name.to_string(),
            };
            Some((name.to_string(), label))
        })
        .collect()
}

fn shown(value: &Value) -> String {
    match value {
        Value::Null => "—".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn main() -> Result {
    Plugin::new("com.nervedeck.streamerbot", include_str!("../defaults.json"))
        .secret("password", "STREAMERBOT_PASSWORD")
        .action(
            "run-action",
            Act::default().press(|s| match text(s, "action") {
                "" => Err(Error::msg("Choose a Streamer.bot action")),
                id => call("DoAction", json!({"action": {"id": id}, "args": args(s)?})).map(|_| ()),
            }),
        )
        .action(
            "code-trigger",
            Act::default().press(|s| match text(s, "trigger") {
                "" => Err(Error::msg("Enter the trigger name")),
                name => call("ExecuteCodeTrigger", json!({"triggerName": name, "args": args(s)?})).map(|_| ()),
            }),
        )
        .action(
            "global",
            Act::default().show(Duration::from_secs(2), |s| {
                let name = text(s, "variable");
                if name.is_empty() {
                    return Err(Error::msg("Enter a variable name"));
                }
                let reply = call("GetGlobal", json!({"variable": name, "persisted": s["persisted"].as_bool().unwrap_or(true)}))?;
                Ok(Show::title(format!("{name}\n{}", shown(&reply["variable"]["value"]))))
            }),
        )
        .list("actions", |_| Ok(action_list(&call("GetActions", json!({}))?)))
        .list("code-triggers", |_| Ok(trigger_list(&call("GetCodeTriggers", json!({}))?)))
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_read_by_group_and_name() {
        let reply = json!({"actions": [{"id": "2", "name": "Wave", "group": "Chat", "enabled": false}, {"id": "1", "name": "Hi", "group": ""}]});
        assert_eq!(action_list(&reply), [("1".to_string(), "Hi".to_string()), ("2".to_string(), "Chat / Wave (disabled)".to_string())]);
        assert_eq!(trigger_list(&json!({"triggers": [{"name": "t", "category": "C"}]})), [("t".to_string(), "C / t".to_string())]);
        assert_eq!(shown(&json!(null)), "—");
        assert_eq!(shown(&json!(3)), "3");
    }
}
