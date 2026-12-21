//! Hosts, remote calls over ssh, per-host cache, and the overlay state
//! (names, pins) that orcha keeps itself.
use crate::scan;
use crate::types::*;
use crate::util::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::time::Duration;

pub const REMOTE_BIN: &str = "~/.local/bin/orcha";

/// (label, ssh target) for every host in `rex hosts`.
pub fn rex_hosts() -> Vec<(String, String)> {
    let o = run(Command::new("rex").args(["hosts", "--json"]), Duration::from_secs(10), None);
    let v: Value = serde_json::from_str(&o.stdout).unwrap_or(Value::Null);
    let mut out = Vec::new();
    if let Some(hs) = v["hosts"].as_array() {
        for h in hs {
            let h = &h["host"];
            if let Some(eps) = h["endpoints"].as_array() {
                for ep in eps {
                    if let Some(t) = ep.as_str().and_then(|e| e.strip_prefix("ssh://")) {
                        out.push((h["label"].as_str().filter(|l| !l.is_empty()).unwrap_or(t).to_string(), t.to_string()));
                        break;
                    }
                }
            }
        }
    }
    out
}

pub fn host_target(label: &str) -> String {
    rex_hosts().into_iter().find(|(l, _)| l == label).map(|(_, t)| t).unwrap_or_else(|| label.to_string())
}

/// Run `orcha <args>` on a host over ssh and parse its JSON output.
pub fn run_remote(target: &str, args: &[&str], timeout: u64) -> Result<Value, String> {
    let cmd = format!("{} {}", REMOTE_BIN, args.iter().map(|a| shq(a)).collect::<Vec<_>>().join(" "));
    let o = run(
        Command::new("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", target, &cmd]),
        Duration::from_secs(timeout),
        None,
    );
    if !o.ok {
        let err = o.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ssh failed").to_string();
        let low = o.stderr.to_lowercase();
        if low.contains("orcha") && (low.contains("not found") || low.contains("no such file")) {
            return Err("orcha is not installed there (run: orcha deploy)".into());
        }
        return Err(trunc(&err, 100));
    }
    serde_json::from_str(&o.stdout).map_err(|e| format!("bad reply: {}", e))
}

#[derive(Serialize, Deserialize, Default)]
struct HostCache {
    rows: Vec<Row>,
    time: i64,
    error: String,
}

fn cache_path(label: &str) -> std::path::PathBuf {
    let safe: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' { c } else { '_' }).collect();
    data_dir().join(format!("host-{}.json", safe))
}

fn load_cache(label: &str) -> HostCache {
    // Falls back to the cache the earlier Python version wrote, so remote
    // sessions are listed (as stale) even before orcha is installed on the host.
    let legacy = data_dir().join(format!("{}.json", label));
    [cache_path(label), legacy]
        .iter()
        .find_map(|p| fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()))
        .unwrap_or_default()
}

fn refresh_host(label: &str, target: &str) -> HostCache {
    let _ = fs::create_dir_all(data_dir());
    let old = load_cache(label);
    let c = match run_remote(target, &["x-scan"], 45).and_then(|v| serde_json::from_value::<Vec<Row>>(v).map_err(|e| e.to_string())) {
        Ok(rows) => HostCache { rows, time: now(), error: String::new() },
        Err(e) => HostCache { rows: old.rows, time: old.time, error: e },
    };
    if let Ok(s) = serde_json::to_string(&c) {
        let _ = fs::write(cache_path(label), s);
    }
    c
}

// ---- overlay state, compatible with the earlier Python version's file

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct State {
    pub names: HashMap<String, String>,
    pub pinned: Vec<String>,
    /// Also write renames into Claude's own transcript (shown by /resume).
    pub claude_titles: bool,
    /// The host each session was last seen running on, for hosts that share
    /// a home folder and so all report it.
    pub last_host: HashMap<String, String>,
}

pub fn load_state() -> State {
    fs::read_to_string(data_dir().join("state.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_state(st: &State) {
    let _ = fs::create_dir_all(data_dir());
    let tmp = data_dir().join("state.json.tmp");
    if let Ok(s) = serde_json::to_string(st) {
        if fs::write(&tmp, s).is_ok() {
            let _ = fs::rename(&tmp, data_dir().join("state.json"));
        }
    }
}

pub fn apply_state(rows: &mut [Row]) {
    let st = load_state();
    for r in rows.iter_mut() {
        if r.orig.is_empty() {
            r.orig = r.title.clone();
        }
        r.title = st.names.get(&r.id).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| r.orig.clone());
        r.pin = st.pinned.contains(&r.id);
    }
}

/// Local sessions plus remote ones (cached, or freshly scanned when `refresh`).
/// Hosts that share a home directory report the same transcripts, so there is
/// one row per session id, preferring the host where it is actually running.
pub fn all_rows(refresh: bool, hosts: &[(String, String)]) -> (Vec<Row>, HashMap<String, HostNote>) {
    let mut rows: Vec<Row> = scan::scan_here().into_iter().map(|mut r| { r.host = "local".into(); r }).collect();
    let mut notes = HashMap::new();
    let caches: Vec<(String, HostCache)> = if refresh {
        std::thread::scope(|s| {
            let hs: Vec<_> = hosts.iter().map(|(l, t)| s.spawn(move || (l.clone(), refresh_host(l, t)))).collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect()
        })
    } else {
        hosts.iter().map(|(l, _)| (l.clone(), load_cache(l))).collect()
    };
    for (label, c) in caches {
        notes.insert(label.clone(), HostNote { error: c.error.clone(), time: c.time });
        for mut r in c.rows {
            r.host = label.clone();
            if !c.error.is_empty() {
                // Host unreachable: its live flags are stale.
                r.live = false;
                r.status.clear();
            }
            rows.push(r);
        }
    }
    let mut st = load_state();
    let mut rows = one_per_session(rows, &st.last_host);
    let mut seen = false;
    for r in rows.iter().filter(|r| r.live) {
        if st.last_host.get(&r.id) != Some(&r.host) {
            st.last_host.insert(r.id.clone(), r.host.clone());
            seen = true;
        }
    }
    if seen {
        save_state(&st);
    }
    apply_state(&mut rows);
    rows.sort_by_key(|r| (!r.pin, -r.last));
    (rows, notes)
}

/// Keep one row per session id. Hosts that share a home folder all report its
/// sessions, so the host is picked: the one it runs on, else the only one where
/// its folder exists, else the one it was last seen running on, else the first.
fn one_per_session(rows: Vec<Row>, last_host: &HashMap<String, String>) -> Vec<Row> {
    let rank = |r: &Row| (r.live, r.cwd_here == Some(true), last_host.get(&r.id) == Some(&r.host));
    let mut best: HashMap<String, Row> = HashMap::new();
    let mut order = Vec::new();
    for r in rows {
        match best.get(&r.id) {
            Some(cur) if rank(&r) <= rank(cur) => {}
            Some(_) => {
                best.insert(r.id.clone(), r);
            }
            None => {
                order.push(r.id.clone());
                best.insert(r.id.clone(), r);
            }
        }
    }
    order.into_iter().filter_map(|id| best.remove(&id)).collect()
}

/// Ids of sessions containing `q` on this machine and every host, plus the
/// labels of hosts that could not be searched. Hosts are searched in parallel.
pub fn search_all(q: &str, hosts: &[(String, String)]) -> (std::collections::HashSet<String>, Vec<String>) {
    let (mut ids, mut failed) = (std::collections::HashSet::new(), Vec::new());
    std::thread::scope(|s| {
        let hs: Vec<_> = hosts
            .iter()
            .map(|(l, t)| s.spawn(move || (l.clone(), run_remote(t, &["x-search", q], 60))))
            .collect();
        ids.extend(crate::search::search_here(q));
        for h in hs {
            if let Ok((l, r)) = h.join() {
                match r {
                    Ok(v) => ids.extend(v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from))),
                    Err(_) => failed.push(l),
                }
            }
        }
    });
    (ids, failed)
}

/// Write a title into Claude's own transcript on the host that holds it.
pub fn set_claude_title(r: &Row, title: &str) -> Result<(), String> {
    if r.host == "local" {
        return crate::search::set_title_here(&r.id, title);
    }
    let v = run_remote(&host_target(&r.host), &["x-title", &r.id, title], 40).map_err(|e| format!("{} (try: orcha deploy)", e))?;
    match v["error"].as_str() {
        Some(e) => Err(e.to_string()),
        None => Ok(()),
    }
}

pub fn get_preview(r: &Row, q: &str) -> Preview {
    if r.host == "local" {
        return crate::search::preview_here(&r.id, q);
    }
    match run_remote(&host_target(&r.host), &["x-preview", &r.id, q], 40) {
        Ok(v) => serde_json::from_value(v).unwrap_or_default(),
        Err(e) => Preview { error: Some(format!("preview failed: {}", e)), ..Default::default() },
    }
}

/// Copy the embedded Linux build to the hosts (scp to ~/.local/bin/orcha).
pub fn deploy(hosts: &[(String, String)], only: &[String]) {
    // The macOS and Linux arm64 builds embed the Linux x86_64 build. The Linux
    // x86_64 build is that build, so it installs itself.
    let own: Vec<u8>;
    let bytes: &[u8] = if !crate::LINUX_BIN.is_empty() {
        crate::LINUX_BIN
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        own = std::env::current_exe().ok().and_then(|p| fs::read(p).ok()).unwrap_or_default();
        &own
    } else {
        &[]
    };
    if bytes.is_empty() {
        eprintln!("this build has no Linux x86_64 binary to install on hosts (use the macOS or Linux x86_64 release)");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("orcha-linux-{}", std::process::id()));
    if fs::write(&tmp, bytes).is_err() {
        eprintln!("cannot write temporary file");
        return;
    }
    let mut done: Vec<String> = Vec::new();
    for (label, target) in hosts {
        if !only.is_empty() && !only.contains(label) {
            continue;
        }
        // Only a Linux x86_64 build is embedded, so check the host before copying.
        let o = run(Command::new("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", target, "uname -sm && mkdir -p ~/.local/bin"]), Duration::from_secs(30), None);
        if !o.ok {
            println!("{:<8} unreachable: {}", label, trunc(o.stderr.trim().lines().last().unwrap_or(""), 100));
            continue;
        }
        if !o.stdout.trim().eq_ignore_ascii_case("Linux x86_64") {
            println!("{:<8} skipped: this build is for Linux x86_64, host is {}", label, o.stdout.trim());
            continue;
        }
        let o = run(Command::new("scp").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-q", tmp.to_str().unwrap(), &format!("{}:.local/bin/orcha.new", target)]), Duration::from_secs(120), None);
        if !o.ok {
            println!("{:<8} failed: {}", label, trunc(o.stderr.trim(), 100));
            continue;
        }
        let o = run(Command::new("ssh").args(["-o", "BatchMode=yes", target, "chmod +x ~/.local/bin/orcha.new && mv ~/.local/bin/orcha.new ~/.local/bin/orcha && ~/.local/bin/orcha x-version"]), Duration::from_secs(30), None);
        if o.ok {
            println!("{:<8} installed ({})", label, o.stdout.trim());
            done.push(label.clone());
        } else {
            println!("{:<8} copied but did not run: {}", label, trunc(o.stderr.trim(), 100));
        }
    }
    let _ = fs::remove_file(&tmp);
    if done.is_empty() {
        println!("nothing installed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, host: &str, live: bool, here: Option<bool>) -> Row {
        Row { id: id.into(), host: host.into(), live, cwd_here: here, ..Default::default() }
    }

    fn hosts(rows: Vec<Row>, last: &[(&str, &str)]) -> Vec<String> {
        let last = last.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        one_per_session(rows, &last).into_iter().map(|r| format!("{}={}", r.id, r.host)).collect()
    }

    #[test]
    fn picks_one_host_for_a_shared_session() {
        let yes = Some(true);
        // running wins over everything
        assert_eq!(hosts(vec![row("a", "FLAG1", false, yes), row("a", "NG", true, Some(false))], &[("a", "FLAG1")]), ["a=NG"]);
        // then the only host where the folder exists
        assert_eq!(hosts(vec![row("a", "FLAG1", false, Some(false)), row("a", "NG", false, yes)], &[("a", "FLAG1")]), ["a=NG"]);
        // then where it last ran
        assert_eq!(hosts(vec![row("a", "FLAG1", false, yes), row("a", "NG", false, yes)], &[("a", "NG")]), ["a=NG"]);
        // else the first host, and an old orcha that cannot tell counts as no
        assert_eq!(hosts(vec![row("a", "FLAG1", false, None), row("a", "NG", false, None)], &[]), ["a=FLAG1"]);
        // one row per id, in the order they came
        assert_eq!(hosts(vec![row("b", "local", false, yes), row("a", "FLAG1", false, yes), row("a", "NG", false, yes)], &[]), ["b=local", "a=FLAG1"]);
    }
}
