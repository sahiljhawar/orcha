//! Content search (ripgrep's engine, built in) and the preview pane data.
use crate::scan::*;
use crate::types::*;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{sinks::Bytes, Searcher};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub fn is_sid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36 && b.iter().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { *c == b'-' } else { c.is_ascii_hexdigit() && !c.is_ascii_uppercase() })
}

/// Ids of sessions whose transcript contains `q` (case-insensitive, literal).
/// Uses ripgrep's own searcher, in parallel over all transcripts.
pub fn search_here(q: &str) -> Vec<String> {
    if q.is_empty() {
        return vec![];
    }
    let matcher = match RegexMatcherBuilder::new().case_insensitive(true).fixed_strings(true).build(q) {
        Ok(m) => m,
        Err(_) => return vec![],
    };
    let files = transcript_files();
    let hits = Mutex::new(BTreeSet::new());
    let idx = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut searcher = Searcher::new();
                loop {
                    let i = idx.fetch_add(1, Ordering::Relaxed);
                    if i >= files.len() {
                        break;
                    }
                    let p = &files[i];
                    let id = match p.file_stem().and_then(|s| s.to_str()) {
                        Some(s) if is_sid(s) => s.to_string(),
                        _ => continue,
                    };
                    let mut found = false;
                    // Returning Ok(false) stops at the first match in the file.
                    let _ = searcher.search_path(&matcher, p, Bytes(|_, _| {
                        found = true;
                        Ok(false)
                    }));
                    if found {
                        hits.lock().unwrap().insert(id);
                    }
                }
            });
        }
    });
    hits.into_inner().unwrap().into_iter().collect()
}

/// Keep the text as written (indentation, lists, code) so it can be rendered as
/// markdown. Only trailing spaces and runs of blank lines are collapsed, and the
/// length is capped.
fn multiline(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut blank = false;
    for l in s.lines() {
        let l = l.trim_end();
        if l.is_empty() {
            blank = true;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank {
                out.push('\n');
            }
        }
        blank = false;
        out.push_str(l);
        if out.chars().count() > max {
            break;
        }
    }
    out.chars().take(max).collect()
}

/// Write a title into Claude's own transcript (the record /rename writes), so it
/// shows in `claude --resume` too. Refuses while the session is running, since
/// Claude has the file open, and keeps the file's modification time so the
/// session does not jump to the top of the list.
pub fn set_title_here(sid: &str, title: &str) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if !is_sid(sid) {
        return Err("bad session id".into());
    }
    if title.trim().is_empty() {
        return Err("empty title".into());
    }
    if live_sessions().contains_key(sid) {
        return Err("session is running".into());
    }
    let path = transcript_files().into_iter().find(|p| p.file_stem().and_then(|s| s.to_str()) == Some(sid)).ok_or("transcript not found on this host")?;
    let mtime = fs::metadata(&path).and_then(|m| m.modified()).map_err(|e| e.to_string())?;
    let mut f = fs::OpenOptions::new().read(true).append(true).open(&path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut lead = String::new();
    if len > 0 {
        let mut last = [0u8; 1];
        f.seek(SeekFrom::Start(len - 1)).map_err(|e| e.to_string())?;
        f.read_exact(&mut last).map_err(|e| e.to_string())?;
        if last[0] != b'\n' {
            lead.push('\n');
        }
    }
    // Same key order Claude writes ("type" first), built by hand because serde_json sorts keys.
    let rec = format!("{{\"type\":\"custom-title\",\"customTitle\":{},\"sessionId\":\"{}\"}}", serde_json::Value::String(title.trim().to_string()), sid);
    f.write_all(format!("{}{}\n", lead, rec).as_bytes()).map_err(|e| e.to_string())?;
    f.set_modified(mtime).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn preview_here(sid: &str, q: &str) -> Preview {
    let mut out = Preview::default();
    if !is_sid(sid) {
        out.error = Some("bad session id".into());
        return out;
    }
    let path = transcript_files().into_iter().find(|p| p.file_stem().and_then(|s| s.to_str()) == Some(sid));
    let path = match path {
        Some(p) => p,
        None => {
            out.error = Some("transcript not found on this host".into());
            return out;
        }
    };
    let f = match fs::File::open(&path) {
        Ok(f) => f,
        Err(e) => {
            out.error = Some(e.to_string());
            return out;
        }
    };
    let ql = q.to_lowercase();
    let mut msgs: Vec<(String, String)> = Vec::new();
    let mut rd = BufReader::with_capacity(1 << 16, f);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match rd.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            _ => {}
        }
        let is_user = memchr::memmem::find(&buf, b"\"type\":\"user\"").is_some();
        let is_asst = memchr::memmem::find(&buf, b"\"type\":\"assistant\"").is_some();
        let is_cost = memchr::memmem::find(&buf[..buf.len().min(60)], b"\"cost-state\"").is_some();
        if !(is_user || is_asst || is_cost) {
            continue;
        }
        let v: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let t = v["type"].as_str().unwrap_or("");
        if t == "cost-state" {
            out.cost = v["totalCostUSD"].as_f64();
            if let Some(mu) = v["modelUsage"].as_object() {
                out.tin = Some(mu.values().map(|m| m["inputTokens"].as_u64().unwrap_or(0)).sum());
                out.tout = Some(mu.values().map(|m| m["outputTokens"].as_u64().unwrap_or(0)).sum());
            }
            continue;
        }
        if v["isSidechain"] == true || (t != "user" && t != "assistant") {
            continue;
        }
        let text = all_text(&v["message"]);
        let text = text.trim();
        if text.is_empty() || (t == "user" && (text.starts_with('<') || text.starts_with("Caveat"))) {
            continue;
        }
        // Keep line breaks so lists and code stay readable when scrolling.
        let text = multiline(text, 6000);
        if t == "user" {
            out.turns += 1;
            if let Some(b) = v["gitBranch"].as_str() {
                if !b.is_empty() {
                    out.branch = b.to_string();
                }
            }
        }
        if !ql.is_empty() && out.snips.len() < 3 {
            let low = text.replace('\n', " ").to_lowercase();
            if let Some(i) = low.find(&ql) {
                let text = text.replace('\n', " ");
                let chars: Vec<char> = text.chars().collect();
                let ci = low[..i].chars().count();
                let a = ci.saturating_sub(50);
                let b = (ci + ql.chars().count() + 80).min(chars.len());
                out.snips.push(chars[a..b].iter().collect());
            }
        }
        msgs.push((if t == "user" { "you" } else { "claude" }.to_string(), text));
    }
    let n = msgs.len();
    out.msgs = msgs.split_off(n.saturating_sub(40));
    out
}
