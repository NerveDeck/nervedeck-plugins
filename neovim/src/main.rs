//! Neovim: run Ex commands and Lua, save, switch buffers, toggle options and show the mode and file,
//! over Neovim's own msgpack-RPC API on its `--listen` address. Every Neovim (0.9+) listens by
//! default, so running ones are found without setup.

mod rpc;

use nervedeck_sdk::os::placeholders::Escape;
use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use rmpv::Value as Mp;
use rpc::{Addr, Client};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(1500);
const AUTO: &str = "__auto__";

/// Settings in `.env`: an address to try before the discovered ones.
const ENV_ADDR: &str = "NVIM_ADDRESS";

/// Every reachable Neovim: the configured address, then discovered ones, newest first.
fn servers() -> Vec<Addr> {
    let mut list: Vec<Addr> = std::env::var(ENV_ADDR).ok().as_deref().and_then(rpc::parse_addr).into_iter().collect();
    for a in rpc::discover() {
        if !list.contains(&a) {
            list.push(a);
        }
    }
    list
}

/// The Neovim an action talks to: the one chosen (or typed) in the action, else the newest that
/// answers.
fn client(inputs: &Value) -> Result<Client> {
    let pick = inputs["server"].as_str().unwrap_or(AUTO).trim();
    if !pick.is_empty() && pick != AUTO {
        let addr = rpc::parse_addr(pick).ok_or_else(|| Error::msg("Choose a Neovim"))?;
        return Client::open(&addr);
    }
    for a in servers() {
        if let Ok(c) = Client::open(&a) {
            return Ok(c);
        }
    }
    Err(Error::msg("No Neovim is running (NerveDeck finds Neovim 0.9+ by its server socket)"))
}

const DESCRIBE: &str = "return { vim.fn.fnamemodify(vim.fn.getcwd(), ':~'), vim.fn.expand('%:t') }";

fn describe(addr: &Addr) -> Option<String> {
    let mut c = Client::open(addr).ok()?;
    let (_, blocking) = c.mode().ok()?;
    let pid = rpc::pid_of(addr).map(|p| format!(" · pid {p}")).unwrap_or_default();
    if blocking {
        return Some(format!("Neovim{pid} (waiting for input)"));
    }
    let v = c.lua(DESCRIBE, vec![]).ok()?;
    let cwd = v[0].as_str().unwrap_or("").to_string();
    let file = v[1].as_str().unwrap_or("");
    Some(if file.is_empty() { format!("{cwd}{pid}") } else { format!("{cwd} — {file}{pid}") })
}

/// Each line is one Ex command; a leading ':' is dropped.
fn command_lines(text: &str) -> Vec<String> {
    text.lines().map(|l| l.trim().trim_start_matches(':').trim()).filter(|l| !l.is_empty() && !l.starts_with('"')).map(String::from).collect()
}

/// A Lua result as short text for a toast; nothing for nil.
fn show(v: &Mp) -> Option<String> {
    match v {
        Mp::Nil => None,
        Mp::String(s) => Some(s.as_str().unwrap_or("").to_string()),
        Mp::Boolean(b) => Some(b.to_string()),
        Mp::Integer(i) => Some(i.to_string()),
        Mp::F32(f) => Some(f.to_string()),
        Mp::F64(f) => Some(f.to_string()),
        other => Some(other.to_string()),
    }
}


fn option_name(ctx_inputs: &Value) -> Result<String> {
    let pick = ctx_inputs["option"].as_str().unwrap_or("wrap");
    let name = if pick == "custom" { ctx_inputs["custom"].as_str().unwrap_or("").trim().to_string() } else { pick.to_string() };
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(Error::msg("Enter an option name, such as wrap"));
    }
    Ok(name)
}

/// `vim.o` sets an option the way `:set` does (window-local ones for the current window).
const OPTION_GET: &str = "local n = ...\nlocal v = vim.o[n]\nif type(v) ~= 'boolean' then error(n .. ' is not an on/off option', 0) end\nreturn v";
const OPTION_TOGGLE: &str = "local n = ...\nlocal v = vim.o[n]\nif type(v) ~= 'boolean' then error(n .. ' is not an on/off option', 0) end\nvim.o[n] = not v\nreturn vim.o[n]";

/// Listed buffers: current index, count, current name.
const BUFFERS: &str = "local cur = vim.api.nvim_get_current_buf()\nlocal ids, at = {}, 0\nfor _, b in ipairs(vim.api.nvim_list_bufs()) do\n  if vim.bo[b].buflisted then\n    ids[#ids + 1] = b\n    if b == cur then at = #ids end\n  end\nend\nlocal name = vim.fn.fnamemodify(vim.api.nvim_buf_get_name(cur), ':t')\nif name == '' then name = '[No Name]' end\nreturn { at, ids, name }";

struct Buffers {
    /// 1-based; 0 when the current buffer isn't listed.
    at: usize,
    ids: Vec<i64>,
    name: String,
}

fn buffers(c: &mut Client) -> Result<Buffers> {
    let v = c.lua(BUFFERS, vec![])?;
    Ok(Buffers {
        at: v[0].as_u64().unwrap_or(0) as usize,
        ids: v[1].as_array().map(|a| a.iter().filter_map(|i| i.as_i64()).collect()).unwrap_or_default(),
        name: v[2].as_str().unwrap_or("").to_string(),
    })
}

fn share(b: &Buffers) -> f64 {
    match b.ids.len() {
        0 | 1 => 0.0,
        n => ((b.at.max(1) - 1) as f64 / (n - 1) as f64 * 100.0).round(),
    }
}

const STATUS: &str = "local name = vim.fn.expand('%:t')\nif name == '' then name = '[No Name]' end\nreturn { name, vim.bo.modified }";

fn status_label(mode: &str, file: &str, modified: bool) -> String {
    format!("{}\n{}{}", rpc::mode_name(mode), nervedeck_sdk::fit(file, 11), if modified { " ●" } else { "" })
}

fn flag(s: &Value, key: &str) -> bool {
    s[key] == true || s[key] == "true"
}

/// A setting's text with its placeholders filled in.
fn expanded(s: &Value, key: &str) -> Result<String> {
    nervedeck_sdk::os::expand(s[key].as_str().unwrap_or(""), Escape::Raw).map_err(|e| Error::msg(e.to_string()))
}

/// A client that can take a command now (not waiting at a prompt).
fn ready(s: &Value) -> Result<Client> {
    let mut c = client(s)?;
    c.ready()?;
    Ok(c)
}

fn run_commands(s: &Value) -> Result {
    let lines = command_lines(&expanded(s, "command")?);
    if lines.is_empty() {
        return Err(Error::msg("Enter a command, such as :write"));
    }
    let mut c = ready(s)?;
    for l in lines {
        c.command(&l)?;
    }
    Ok(())
}

fn run_lua(s: &Value) -> Result {
    let code = expanded(s, "code")?;
    if code.trim().is_empty() {
        return Err(Error::msg("Enter some Lua"));
    }
    let result = ready(s)?.lua(&code, vec![])?;
    if flag(s, "show") {
        if let Some(text) = show(&result) {
            nervedeck_sdk::notify("Neovim", &text);
        }
    }
    Ok(())
}

fn buffers_dial() -> Act {
    Act::default()
        .turn(|s, ticks| ready(s)?.command(&format!("{}{}", ticks.abs(), if ticks > 0 { "bnext" } else { "bprevious" })))
        .show(POLL, |s| {
            let Ok(mut c) = client(s) else { return Ok(Show::value("No Neovim")) };
            if c.mode().is_ok_and(|(_, blocking)| blocking) {
                return Ok(Show::default());
            }
            let b = buffers(&mut c)?;
            Ok(Show { level: Some(share(&b)), ..Show::value(format!("{} ({}/{})", b.name, b.at, b.ids.len())) })
        })
}

fn toggle_option() -> Act {
    Act::default()
        .press(|s| {
            let name = option_name(s)?;
            ready(s)?.lua(OPTION_TOGGLE, vec![Mp::from(name.as_str())]).map(|_| ())
        })
        .show(POLL, |s| {
            let Ok(name) = option_name(s) else { return Ok(Show::default()) };
            let Ok(mut c) = client(s) else { return Ok(Show::default()) };
            if c.mode().is_ok_and(|(_, blocking)| blocking) {
                return Ok(Show::default());
            }
            Ok(Show::state(c.lua(OPTION_GET, vec![Mp::from(name.as_str())])?.as_bool().unwrap_or(false)))
        })
}

fn status() -> Act {
    Act::default()
        .press(|s| if flag(s, "save") { ready(s)?.command("write") } else { Ok(()) })
        .show(POLL, |s| {
            let Ok(mut c) = client(s) else { return Ok(Show::title("No Neovim")) };
            let (mode, blocking) = c.mode()?;
            if blocking {
                return Ok(Show::title(format!("{}\nwaiting", rpc::mode_name(&mode))));
            }
            let v = c.lua(STATUS, vec![])?;
            Ok(Show::title(status_label(&mode, v[0].as_str().unwrap_or(""), v[1].as_bool().unwrap_or(false))))
        })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.neovim", include_str!("../defaults.json"))
        .action("command", Act::default().press(run_commands))
        .action("lua", Act::default().press(run_lua))
        .action("save-all", Act::default().press(|s| ready(s)?.command("wall")))
        .action("buffers-dial", buffers_dial())
        .action("toggle-option", toggle_option())
        .action("status", status())
        .list("servers", |_| {
            let mut list = vec![(AUTO.to_string(), "Newest Neovim".to_string())];
            list.extend(servers().into_iter().filter_map(|a| describe(&a).map(|label| (a.to_string(), label))));
            Ok(list)
        })
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn lines() {
        assert_eq!(command_lines(":w\n\n  :set wrap  \n\" comment\nbnext"), vec!["w", "set wrap", "bnext"]);
    }

    #[test]
    fn options() {
        assert_eq!(option_name(&json!({"option": "spell"})).unwrap(), "spell");
        assert_eq!(option_name(&json!({"option": "custom", "custom": " cursorcolumn "})).unwrap(), "cursorcolumn");
        assert!(option_name(&json!({"option": "custom", "custom": "wrap | !rm"})).is_err());
    }

    #[test]
    fn buffer_shares() {
        let b = Buffers { at: 3, ids: vec![1, 4, 7], name: "a".into() };
        assert_eq!(share(&b), 100.0);
        assert_eq!(status_label("i", "main.rs", true), "INSERT\nmain.rs ●");
    }
}
