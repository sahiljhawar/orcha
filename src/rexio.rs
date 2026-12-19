//! Talking to Rex: finding a session's pane, focusing it, opening a new tab.
//! The work on the Rex side is in rex.lua, which `rex do` runs.
use crate::types::*;
use crate::util::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SCRIPT: &str = include_str!("rex.lua");

fn rex_on(host: &str, args: &[&str]) -> Out {
    let mut c = Command::new("rex");
    if host != "local" {
        c.args(["-S", host]);
    }
    run(c.args(args), Duration::from_secs(25), None)
}

/// Run one job of rex.lua on a host's Rex server.
fn lua(host: &str, args: Value) -> Out {
    rex_on(host, &["do", "-e", SCRIPT, "--args", &args.to_string()])
}

/// A pane found in Rex: where it is, and what Rex knows about the Claude in it.
#[derive(Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Pane {
    pub session: String,
    pub window: String,
    pub block: String,
    /// Claude session id, from the resume command Claude Code reports to Rex.
    /// Empty when nothing was reported (no Claude, or an older Rex server).
    claude: String,
    #[serde(deserialize_with = "lua_list")]
    pids: Vec<i64>,
    /// State Claude Code reported: idle, working, done, blocked or error.
    state: Option<String>,
}

/// Lua has one kind of table, so an empty list arrives as an empty object.
fn lua_list<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let v = Value::deserialize(d)?;
    if v.is_array() { serde_json::from_value(v).map_err(serde::de::Error::custom) } else { Ok(vec![]) }
}

#[derive(Deserialize)]
struct Panes {
    #[serde(deserialize_with = "lua_list")]
    panes: Vec<Pane>,
}

// The list of panes is shared between lookups for a few seconds.
static PANES: Mutex<Option<HashMap<String, (Instant, Vec<Pane>)>>> = Mutex::new(None);
const PANES_TTL: Duration = Duration::from_secs(5);

/// Every terminal pane on a host, across all its Rex sessions.
fn list_panes(host: &str, fresh: bool) -> Vec<Pane> {
    if !fresh {
        if let Some((at, p)) = PANES.lock().unwrap().as_ref().and_then(|m| m.get(host)) {
            if at.elapsed() < PANES_TTL {
                return p.clone();
            }
        }
    }
    let o = lua(host, json!({"cmd": "panes"}));
    let panes = if o.ok { serde_json::from_str::<Panes>(&o.stdout).map(|p| p.panes).unwrap_or_default() } else { vec![] };
    PANES.lock().unwrap().get_or_insert_with(HashMap::new).insert(host.to_string(), (Instant::now(), panes.clone()));
    panes
}

/// The pane running this session: by the session id Claude reported, else by
/// process id, else the pane it last ran in if no other Claude is there now.
fn find_pane<'a>(r: &Row, panes: &'a [Pane]) -> Option<&'a Pane> {
    panes
        .iter()
        .find(|p| p.claude == r.id)
        .or_else(|| panes.iter().find(|p| r.pid > 0 && p.pids.contains(&r.pid)))
        .or_else(|| panes.iter().find(|p| !r.block.is_empty() && p.block == r.block && p.claude.is_empty()))
}

pub fn msg_of(o: &Out) -> String {
    let m = if o.stderr.trim().is_empty() { &o.stdout } else { &o.stderr };
    one_line(m, 140)
}

/// Focus the session's pane if it has one, else open it in a new tab.
pub fn open_session(r: &Row, force: bool) -> String {
    if r.live && !force {
        // A cached listing may be a few seconds old, so retry once with a fresh one.
        for fresh in [false, true] {
            if let Some(p) = find_pane(r, &list_panes(&r.host, fresh)) {
                if lua(&r.host, json!({"cmd": "show", "session": p.session, "window": p.window, "block": p.block})).ok {
                    return format!("already open on {}, focused it", r.host);
                }
            }
        }
        return format!("already running on {} (not in a Rex pane); O forces a second copy", r.host);
    }
    let title = trunc(if r.title.is_empty() { &r.id[..8] } else { &r.title }, 30);
    let o = lua(&r.host, json!({"cmd": "open", "id": r.id, "cwd": r.cwd, "label": title, "typed": r.host != "local"}));
    if o.ok { format!("opened on {}", r.host) } else { format!("failed: {}", msg_of(&o)) }
}

// One `rex do` per host that prints a line when a Claude there changes state.
static WATCHERS: Mutex<Option<HashMap<String, Child>>> = Mutex::new(None);

/// Call `changed` whenever a Claude on this host changes state. Starts at most
/// one watcher per host; it ends by itself if the host goes away, and the next
/// call starts it again.
pub fn watch(host: &str, changed: impl Fn() + Send + 'static) {
    let mut guard = WATCHERS.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if map.contains_key(host) {
        return;
    }
    let mut c = Command::new("rex");
    if host != "local" {
        c.args(["-S", host]);
    }
    // --for bounds how long a watcher can outlive an orcha that was killed.
    c.args(["do", "--all", "--for", "10m", "-e", SCRIPT, "--args", r#"{"cmd":"watch"}"#]);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(mut child) = c.spawn() else { return };
    let out = child.stdout.take().unwrap();
    map.insert(host.to_string(), child);
    drop(guard);
    let host = host.to_string();
    std::thread::spawn(move || {
        for _ in BufReader::new(out).lines().map_while(Result::ok) {
            changed();
        }
        if let Some(mut c) = WATCHERS.lock().unwrap().as_mut().and_then(|m| m.remove(&host)) {
            let _ = c.kill();
            let _ = c.wait();
        }
    });
}

pub fn stop_watching() {
    for (_, mut c) in WATCHERS.lock().unwrap().take().into_iter().flatten() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

const WAIT_MARKS: [&str; 5] = ["Esc to cancel", "esc to cancel", "Enter to select", "Enter to confirm", "❯ 1. "];

/// Last lines of the session's pane, with the pane id found on the way.
pub fn pane_tail(r: &Row, lines: usize) -> Option<(String, Vec<String>)> {
    let panes = list_panes(&r.host, false);
    let p = find_pane(r, &panes)?;
    Some((p.block.clone(), capture(&r.host, p, lines)?))
}

fn capture(host: &str, p: &Pane, lines: usize) -> Option<Vec<String>> {
    let o = rex_on(host, &["capture", "-s", &p.session, "-b", &p.block, "--trim"]);
    if !o.ok {
        return None;
    }
    let all: Vec<&str> = o.stdout.lines().collect();
    Some(all[all.len().saturating_sub(lines)..].iter().map(|s| s.to_string()).collect())
}

pub fn is_waiting(tail: &[String]) -> bool {
    let text = tail[tail.len().saturating_sub(16)..].join("\n");
    WAIT_MARKS.iter().any(|m| text.contains(m))
}

/// Mark live sessions that sit on a permission or selection prompt. Claude Code
/// tells Rex its state; the screen is only read for panes where nothing was
/// reported (older versions). Sessions outside Rex stay unmarked.
pub fn detect_waiting(rows: &mut [Row]) {
    let hosts: HashSet<String> = rows.iter().filter(|r| r.live).map(|r| r.host.clone()).collect();
    let panes: HashMap<String, Vec<Pane>> = std::thread::scope(|s| {
        let hs: Vec<_> = hosts.into_iter().map(|h| s.spawn(move || (h.clone(), list_panes(&h, true)))).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    std::thread::scope(|s| {
        for r in rows.iter_mut().filter(|r| r.live) {
            let Some(p) = panes.get(&r.host).and_then(|ps| find_pane(r, ps)) else { continue };
            r.block = p.block.clone();
            match &p.state {
                Some(st) => r.waiting = st == "blocked",
                None => {
                    s.spawn(move || r.waiting = capture(&r.host, p, 18).is_some_and(|t| is_waiting(&t)));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panes(json: &str) -> Vec<Pane> {
        serde_json::from_str::<Panes>(json).unwrap().panes
    }

    #[test]
    fn reads_what_the_script_returns() {
        let p = panes(r#"{"panes":[{"session":"s","window":"w","block":"b","claude":"id1","pids":[7,8],"state":"blocked"},{"block":"c","pids":{}}]}"#);
        assert_eq!((p[0].claude.as_str(), p[0].pids.as_slice(), p[0].state.as_deref()), ("id1", &[7, 8][..], Some("blocked")));
        assert!(p[1].pids.is_empty() && p[1].state.is_none());
        assert!(panes(r#"{"panes":{}}"#).is_empty());
    }

    #[test]
    fn finds_a_pane_by_session_then_process_then_last_block() {
        let ps = panes(r#"{"panes":[{"block":"a","claude":"other","pids":[1]},{"block":"b","pids":[2]},{"block":"c","claude":"me","pids":[3]}]}"#);
        let find = |id: &str, pid: i64, block: &str| {
            let r = Row { id: id.into(), pid, block: block.into(), ..Default::default() };
            find_pane(&r, &ps).map(|p| p.block.clone())
        };
        assert_eq!(find("me", 1, "a").as_deref(), Some("c"));
        assert_eq!(find("x", 2, "").as_deref(), Some("b"));
        assert_eq!(find("x", 0, "b").as_deref(), Some("b"));
        assert_eq!(find("x", 0, "a"), None, "another Claude runs there now");
    }
}
