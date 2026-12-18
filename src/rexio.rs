//! Talking to Rex: finding a session's pane, focusing it, opening a new tab.
use crate::types::*;
use crate::util::*;
use serde_json::Value;
use std::process::Command;
use std::time::Duration;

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

/// The Rex pane already running this session, if any, as (rex session, block).
/// Panes in every Rex session are searched, not just the one orcha runs in.
pub fn find_pane(r: &Row) -> Option<(String, String)> {
    let o = rex_on(&r.host, &["ls", "--json"]);
    if !o.ok {
        return None;
    }
    let v: Value = serde_json::from_str(&o.stdout).ok()?;
    let sessions: Vec<String> = v["sessions"].as_array()?.iter().filter_map(|x| x["session_id"].as_str().map(String::from)).collect();
    let mut panes: Vec<(String, String)> = Vec::new();
    for sid in &sessions {
        let o = rex_on(&r.host, &["block", "ls", "-s", sid, "--json"]);
        if !o.ok {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&o.stdout) {
            if let Some(bs) = v["blocks"].as_array() {
                panes.extend(bs.iter().filter_map(|b| b["block_id"].as_str().map(|b| (sid.clone(), b.to_string()))));
            }
        }
    }
    if !r.block.is_empty() {
        if let Some(p) = panes.iter().find(|(_, b)| *b == r.block) {
            return Some(p.clone());
        }
    }
    if r.pid > 0 {
        // The pane may be a resumed session, so match on the running process.
        for (sid, b) in &panes {
            let q = rex_on(&r.host, &["block", "call", "-s", sid, "-b", b, "process"]);
            if !q.ok {
                continue;
            }
            if let Ok(d) = serde_json::from_str::<Value>(&q.stdout) {
                if d["foreground"]["pid"].as_i64() == Some(r.pid) || d["child"]["pid"].as_i64() == Some(r.pid) {
                    return Some((sid.clone(), b.clone()));
                }
            }
        }
    }
    None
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
        if let Some((sid, b)) = find_pane(r) {
            if rex_on(&r.host, &["focus", "-s", &sid, &b]).ok {
                return format!("already open on {}, focused it", r.host);
            }
        }
        return format!("already running on {} (not in a Rex pane); O forces a second copy", r.host);
    }
    if local {
        let o = rex(&["run", "-c", &r.cwd, "--label", &title, "--json", "--", "claude", "--resume", &r.id]);
        return if o.ok { "opened on local".into() } else { format!("failed: {}", msg_of(&o)) };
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
    if o.ok { format!("opened on {}", r.host) } else { format!("failed to type command: {}", msg_of(&o)) }
}

const WAIT_MARKS: [&str; 5] = ["Esc to cancel", "esc to cancel", "Enter to select", "Enter to confirm", "❯ 1. "];

/// Last lines of the session's pane, with the pane id found on the way.
pub fn pane_tail(r: &Row, lines: usize) -> Option<(String, Vec<String>)> {
    let (sid, b) = find_pane(r)?;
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
