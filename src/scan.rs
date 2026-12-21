//! Reading Claude's own files: transcripts in ~/.claude/projects and the live
//! session registry in ~/.claude/sessions. Runs on every host (`orcha x-scan`).
use crate::types::*;
use memchr::memmem;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn parse_ts(ts: &str) -> i64 {
    if ts.len() < 19 {
        return 0;
    }
    let n = |a: usize, l: usize| ts.get(a..a + l).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    days_from_civil(n(0, 4), n(5, 2), n(8, 2)) * 86400 + n(11, 2) * 3600 + n(14, 2) * 60 + n(17, 2)
}

/// First text part of a message (None if it has none).
pub fn first_text(msg: &Value) -> String {
    match &msg["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            for p in a {
                if p["type"] == "text" {
                    return p["text"].as_str().unwrap_or("").to_string();
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

/// All text parts of a message joined.
pub fn all_text(msg: &Value) -> String {
    match &msg["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter(|p| p["type"] == "text")
            .map(|p| p["text"].as_str().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn find(h: &[u8], n: &[u8]) -> bool {
    memmem::find(h, n).is_some()
}

pub fn scan_file(path: &Path) -> Option<Row> {
    let id = path.file_stem()?.to_str()?.to_string();
    let f = fs::File::open(path).ok()?;
    let mut rd = BufReader::with_capacity(1 << 16, f);
    let mut buf: Vec<u8> = Vec::new();
    let (mut ai, mut custom) = (String::new(), String::new());
    let mut r = Row { id, ..Default::default() };
    let mut have_prompt = false;
    loop {
        buf.clear();
        let n = rd.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            break;
        }
        // Title records are short lines, wherever the type key sits in them.
        if buf.len() < 4096 && (find(&buf, b"\"type\":\"ai-title\"") || find(&buf, b"\"type\":\"custom-title\"")) {
            if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
                match v["type"].as_str() {
                    Some("ai-title") => ai = v["aiTitle"].as_str().unwrap_or("").to_string(),
                    Some("custom-title") => custom = v["customTitle"].as_str().unwrap_or("").to_string(),
                    _ => {}
                }
            }
            continue;
        }
        if find(&buf, b"\"hook_success\"") {
            if let Some(i) = memmem::find(&buf, b"REX_BLOCK=block:") {
                let s = &buf[i + 10..];
                let end = s.iter().position(|c| !(c.is_ascii_hexdigit() || *c == b'-' || *c == b':' || c.is_ascii_lowercase())).unwrap_or(s.len());
                let b = String::from_utf8_lossy(&s[..end]).to_string();
                if b.starts_with("block:") {
                    r.block = b;
                }
            }
        }
        if have_prompt && !r.cwd.is_empty() {
            continue;
        }
        if !find(&buf, b"\"type\":\"user\"") && !find(&buf, b"\"type\": \"user\"") {
            continue;
        }
        let v: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if v["type"] != "user" || v["isSidechain"] == true {
            continue;
        }
        if r.cwd.is_empty() {
            if let Some(c) = v["cwd"].as_str() {
                r.cwd = c.to_string();
            }
        }
        if r.started == 0 {
            if let Some(t) = v["timestamp"].as_str() {
                r.started = parse_ts(t);
            }
        }
        if !have_prompt {
            let t = first_text(&v["message"]);
            let t = t.trim();
            if !t.is_empty() && !t.starts_with('<') && !t.starts_with("Caveat") {
                r.prompt = crate::util::one_line(t, 200);
                have_prompt = true;
            }
        }
    }
    r.title = if !custom.is_empty() { custom } else if !ai.is_empty() { ai } else { r.prompt.clone() };
    if r.prompt.is_empty() && r.title.is_empty() {
        return None;
    }
    r.last = fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(r.started);
    r.orig = r.title.clone();
    Some(r)
}

/// Session id to (pid, status) for Claude processes that are still alive.
pub fn live_sessions() -> HashMap<String, (i64, String)> {
    let mut out = HashMap::new();
    let dir = claude_dir().join("sessions");
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let v: Value = match fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()) {
                Some(v) => v,
                None => continue,
            };
            let (pid, sid) = (v["pid"].as_i64().unwrap_or(0), v["sessionId"].as_str().unwrap_or(""));
            if pid <= 0 || sid.is_empty() {
                continue;
            }
            let alive = unsafe { libc::kill(pid as i32, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            if alive {
                out.insert(sid.to_string(), (pid, v["status"].as_str().unwrap_or("idle").to_string()));
            }
        }
    }
    out
}

fn transcripts() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(rd) = fs::read_dir(claude_dir().join("projects")) {
        for d in rd.flatten() {
            if let Ok(rd2) = fs::read_dir(d.path()) {
                for f in rd2.flatten() {
                    let p = f.path();
                    if p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
                        v.push(p);
                    }
                }
            }
        }
    }
    v
}

pub fn transcript_files() -> Vec<PathBuf> {
    transcripts()
}

type Cache = HashMap<String, (i64, u64, Option<Row>)>;

pub fn scan_here() -> Vec<Row> {
    let cache_file = data_dir().join("scan-cache.json");
    let cache: Cache = fs::read_to_string(&cache_file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let files = transcripts();
    let next = std::sync::Mutex::new(Cache::new());
    let idx = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= files.len() {
                    break;
                }
                let p = &files[i];
                let md = match fs::metadata(p) {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                let mt = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
                let key = p.to_string_lossy().to_string();
                let entry = match cache.get(&key) {
                    Some((cm, cs, info)) if *cm == mt && *cs == md.len() => (mt, md.len(), info.clone()),
                    _ => (mt, md.len(), scan_file(p)),
                };
                next.lock().unwrap().insert(key, entry);
            });
        }
    });
    let next = next.into_inner().unwrap();
    let _ = fs::create_dir_all(data_dir());
    if let Ok(s) = serde_json::to_string(&next) {
        let _ = fs::write(&cache_file, s);
    }
    let live = live_sessions();
    let mut rows = Vec::new();
    for (path, (mt, _, info)) in next {
        if let Some(mut r) = info {
            r.last = mt;
            if r.cwd.is_empty() {
                let d = Path::new(&path).parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("");
                r.cwd = format!("/{}", d.trim_start_matches('-').replace('-', "/"));
            }
            r.cwd_here = Some(Path::new(&r.cwd).is_dir());
            if let Some((pid, st)) = live.get(&r.id) {
                r.live = true;
                r.pid = *pid;
                r.status = st.clone();
            }
            rows.push(r);
        }
    }
    rows
}
