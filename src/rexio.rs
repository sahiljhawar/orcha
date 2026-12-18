//! Talking to Rex: finding a session's pane, focusing it, opening a new tab.
use crate::types::*;
use crate::util::*;
use serde_json::Value;
use std::process::Command;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub fn rex(args: &[&str]) -> Out {
    run(Command::new("rex").args(args), Duration::from_secs(25), None)
}

fn srv_args(host: &str) -> Vec<String> {
    if host == "local" { vec![] } else { vec!["-S".into(), host.into()] }
}

fn rex_on(host: &str, args: &[&str]) -> Out {
    let mut v: Vec<String> = srv_args(host);
    v.extend(args.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = v.iter().map(|s| s.as_str()).collect();
    rex(&refs)
}

/// A pane found in Rex: its Rex session, its window and the block itself.
#[derive(Clone)]
pub struct Pane {
    pub session: String,
    pub window: String,
    pub block: String,
}

struct Snapshot {
    at: Instant,
    panes: Vec<Pane>,
}

// Rex calls cost about 50 ms locally and close to a second on a remote host, so
// the list of panes is shared between lookups for a few seconds.
static PANES: Mutex<Option<HashMap<String, Snapshot>>> = Mutex::new(None);
static PID_PANE: Mutex<Option<HashMap<(String, i64), String>>> = Mutex::new(None);
const PANES_TTL: Duration = Duration::from_secs(5);

fn json_of(o: &Out) -> Option<Value> {
    if o.ok { serde_json::from_str(&o.stdout).ok() } else { None }
}

/// Every pane on a host, across all its Rex sessions (one parallel round of calls).
fn list_panes(host: &str, fresh: bool) -> Vec<Pane> {
    if !fresh {
        if let Some(m) = PANES.lock().unwrap().as_ref() {
            if let Some(s) = m.get(host) {
                if s.at.elapsed() < PANES_TTL {
                    return s.panes.clone();
                }
            }
        }
    }
    let sessions: Vec<String> = json_of(&rex_on(host, &["ls", "--json"]))
        .and_then(|v| v["sessions"].as_array().map(|a| a.iter().filter_map(|x| x["session_id"].as_str().map(String::from)).collect()))
        .unwrap_or_default();
    let panes: Vec<Pane> = std::thread::scope(|sc| {
        let hs: Vec<_> = sessions
            .iter()
            .map(|sid| {
                sc.spawn(move || {
                    let mut v = Vec::new();
                    if let Some(j) = json_of(&rex_on(host, &["block", "ls", "-s", sid, "--json"])) {
                        for b in j["blocks"].as_array().into_iter().flatten() {
                            if let Some(id) = b["block_id"].as_str() {
                                v.push(Pane { session: sid.clone(), window: b["window_id"].as_str().unwrap_or("").to_string(), block: id.to_string() });
                            }
                        }
                    }
                    v
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    PANES.lock().unwrap().get_or_insert_with(HashMap::new).insert(host.to_string(), Snapshot { at: Instant::now(), panes: panes.clone() });
    panes
}

/// The Rex pane already running this session, if any.
pub fn find_pane(r: &Row) -> Option<Pane> {
    find_pane_in(r, list_panes(&r.host, false))
}

fn find_pane_in(r: &Row, panes: Vec<Pane>) -> Option<Pane> {
    if !r.block.is_empty() {
        if let Some(p) = panes.iter().find(|p| p.block == r.block) {
            return Some(p.clone());
        }
    }
    if r.pid <= 0 {
        return None;
    }
    // The pane may be a resumed session, so match on the running process. A
    // match is remembered, so the next lookup is a plain id comparison.
    let key = (r.host.clone(), r.pid);
    let known = PID_PANE.lock().unwrap().as_ref().and_then(|m| m.get(&key).cloned());
    if let Some(b) = known {
        if let Some(p) = panes.iter().find(|p| p.block == b) {
            return Some(p.clone());
        }
    }
    let host = r.host.as_str();
    let found = std::thread::scope(|sc| {
        let hs: Vec<_> = panes
            .iter()
            .map(|p| {
                sc.spawn(move || {
                    let d = json_of(&rex_on(host, &["block", "call", "-s", &p.session, "-b", &p.block, "process"]))?;
                    let hit = d["foreground"]["pid"].as_i64() == Some(r.pid) || d["child"]["pid"].as_i64() == Some(r.pid);
                    if hit { Some(p.clone()) } else { None }
                })
            })
            .collect();
        hs.into_iter().find_map(|h| h.join().ok().flatten())
    });
    if let Some(p) = &found {
        PID_PANE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, p.block.clone());
    }
    found
}

/// Bring a pane to the front: switch the Rex app to its session and window,
/// and focus the block. Focusing alone only changes focus inside a session the
/// app may not be showing. The two calls are independent, so they run together.
fn show_pane(host: &str, p: &Pane) -> bool {
    let client = app_client(host, &p.session);
    std::thread::scope(|sc| {
        if let Some(c) = &client {
            sc.spawn(move || {
                let sid = format!("session_id={}", p.session);
                let wid = format!("window_id={}", p.window);
                let mut a = vec!["do", "-C", c.as_str(), "session.select", sid.as_str()];
                if !p.window.is_empty() {
                    a.push(wid.as_str());
                }
                let _ = rex_on(host, &a);
            });
        }
        rex_on(host, &["focus", "-s", &p.session, &p.block]).ok
    })
}

static CLIENTS: Mutex<Option<HashMap<String, (Instant, Vec<(String, Vec<String>)>)>>> = Mutex::new(None);

/// The Rex app that is showing this session (or any app), by client id.
fn app_client(host: &str, session: &str) -> Option<String> {
    let cached = CLIENTS.lock().unwrap().as_ref().and_then(|m| m.get(host)).filter(|(t, _)| t.elapsed() < Duration::from_secs(60)).map(|(_, v)| v.clone());
    let apps = match cached {
        Some(a) => a,
        None => {
            let v = json_of(&rex_on(host, &["client", "ls", "--json"]))?;
            let apps: Vec<(String, Vec<String>)> = v["clients"]
                .as_array()?
                .iter()
                .filter(|c| c["info"]["kind"] == "app")
                .filter_map(|c| {
                    let id = c["client_id"].as_str()?.to_string();
                    let ss = c["session_ids"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
                    Some((id, ss))
                })
                .collect();
            CLIENTS.lock().unwrap().get_or_insert_with(HashMap::new).insert(host.to_string(), (Instant::now(), apps.clone()));
            apps
        }
    };
    apps.iter().find(|(_, ss)| ss.iter().any(|s| s == session)).or(apps.first()).map(|(id, _)| id.clone())
}

pub fn msg_of(o: &Out) -> String {
    let m = if o.stderr.trim().is_empty() { &o.stdout } else { &o.stderr };
    one_line(m, 140)
}

/// Focus the session's pane if it has one, else open it in a new tab.
pub fn open_session(r: &Row, force: bool) -> String {
    let title = trunc(if r.title.is_empty() { &r.id[..8] } else { &r.title }, 30);
    let local = r.host == "local";
    if r.live && !force {
        // A cached listing may be a few seconds old, so retry once with a fresh one.
        for fresh in [false, true] {
            if let Some(p) = find_pane_in(r, list_panes(&r.host, fresh)) {
                if show_pane(&r.host, &p) {
                    return format!("already open on {}, focused it", r.host);
                }
            }
        }
        return format!("already running on {} (not in a Rex pane); O forces a second copy", r.host);
    }
    let before: HashSet<String> = list_panes(&r.host, false).into_iter().map(|p| p.block).collect();
    if local {
        let o = rex(&["run", "-c", &r.cwd, "--label", &title, "--json", "--", "claude", "--resume", &r.id]);
        if !o.ok {
            return format!("failed: {}", msg_of(&o));
        }
        let hint = block_in(&o.stdout);
        reveal(&r.host, hint, &before);
        return "opened on local".into();
    }
    // Remote Rex servers did not run a command given after "--" (the tab came
    // up as a bare shell), so open a shell tab and type the command into it.
    let mut o = rex_on(&r.host, &["window", "new", &title, "-c", &r.cwd, "--json"]);
    let mut block: Option<String> = None;
    if o.ok {
        block = serde_json::from_str::<Value>(&o.stdout).ok().and_then(|v| v["block_ids"][0].as_str().map(String::from));
    } else if o.stderr.contains("no sessions") || o.stdout.contains("no sessions") {
        o = rex_on(&r.host, &["new", "orcha", "-c", &r.cwd, "--json"]);
        if o.ok {
            block = serde_json::from_str::<Value>(&o.stdout).ok().and_then(|v| v["initial_windows"][0]["block_ids"][0].as_str().map(String::from));
        }
    }
    let block = match block {
        Some(b) => b,
        None => return format!("failed: {}", msg_of(&o)),
    };
    let cmd = format!("claude --resume {}", r.id);
    let o = rex_on(&r.host, &["send", "--submit", "-b", &block, &cmd]);
    if !o.ok {
        return format!("failed to type command: {}", msg_of(&o));
    }
    reveal(&r.host, Some(block), &before);
    format!("opened on {}", r.host)
}

/// The block id in the JSON that `rex run` prints, whichever shape it has.
fn block_in(out: &str) -> Option<String> {
    let v: Value = serde_json::from_str(out).ok()?;
    [&v["block_id"], &v["block_ids"][0], &v["blocks"][0]["block_id"], &v["block"]["block_id"]].iter().find_map(|x| x.as_str().map(String::from))
}

/// Switch to a tab that was just opened: find it by id, or as the pane that was not there before.
fn reveal(host: &str, hint: Option<String>, before: &HashSet<String>) {
    let panes = list_panes(host, true);
    let p = hint.as_ref().and_then(|h| panes.iter().find(|p| &p.block == h)).or_else(|| panes.iter().find(|p| !before.contains(&p.block)));
    if let Some(p) = p {
        show_pane(host, p);
    }
}

const WAIT_MARKS: [&str; 5] = ["Esc to cancel", "esc to cancel", "Enter to select", "Enter to confirm", "❯ 1. "];

/// Last lines of the session's pane, with the pane id found on the way.
pub fn pane_tail(r: &Row, lines: usize) -> Option<(String, Vec<String>)> {
    let p = find_pane(r)?;
    let (sid, b) = (p.session, p.block);
    let o = rex_on(&r.host, &["capture", "-s", &sid, "-b", &b, "--trim"]);
    if !o.ok {
        return None;
    }
    let all: Vec<&str> = o.stdout.lines().collect();
    let tail = all[all.len().saturating_sub(lines)..].iter().map(|s| s.to_string()).collect();
    Some((b, tail))
}

pub fn is_waiting(tail: &[String]) -> bool {
    let text = tail[tail.len().saturating_sub(16)..].join("\n");
    WAIT_MARKS.iter().any(|m| text.contains(m))
}

/// Mark live sessions that sit on a permission or selection prompt, by reading
/// the bottom of their Rex pane. Sessions outside Rex stay unmarked.
pub fn detect_waiting(rows: &mut [Row]) {
    std::thread::scope(|s| {
        for r in rows.iter_mut().filter(|r| r.live) {
            s.spawn(move || {
                if let Some((b, tail)) = pane_tail(r, 18) {
                    r.block = b;
                    r.waiting = is_waiting(&tail);
                }
            });
        }
    });
}
