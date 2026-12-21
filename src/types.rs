use serde::{Deserialize, Serialize};

/// One Claude Code session as shown in the list. Remote hosts send these as
/// JSON (host, pin and waiting are filled in by the machine running the TUI).
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Row {
    pub id: String,
    pub cwd: String,
    /// Title shown in the list (a rename from orcha wins over Claude's own).
    pub title: String,
    /// Title as Claude recorded it.
    pub orig: String,
    pub prompt: String,
    pub started: i64,
    pub last: i64,
    /// Last Rex pane this session ran in.
    pub block: String,
    pub live: bool,
    pub status: String,
    pub pid: i64,
    pub host: String,
    pub pin: bool,
    pub waiting: bool,
    /// Whether the session's folder exists on the host that reported it. Hosts
    /// that share a home folder report the same sessions, and this tells them
    /// apart. None from an orcha too old to say.
    pub cwd_here: Option<bool>,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Preview {
    pub msgs: Vec<(String, String)>,
    pub turns: u32,
    pub cost: Option<f64>,
    pub tin: Option<u64>,
    pub tout: Option<u64>,
    pub branch: String,
    pub snips: Vec<String>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct HostNote {
    pub error: String,
    pub time: i64,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn ago(ts: i64) -> String {
    let s = (now() - ts).max(0);
    for (n, u) in [(86400, "d"), (3600, "h"), (60, "m")] {
        if s >= n {
            return format!("{}{}", s / n, u);
        }
    }
    "now".to_string()
}

pub fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn home() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

pub fn claude_dir() -> std::path::PathBuf {
    home().join(".claude")
}

pub fn data_dir() -> std::path::PathBuf {
    let new = home().join(".local/share/orcha");
    // Before the rename the folder was called orch: move it once so pins, names and caches carry over.
    let old = home().join(".local/share/orch");
    if !new.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &new);
    }
    new
}

pub fn short_cwd(c: &str) -> String {
    let h = home().to_string_lossy().to_string();
    let c = if !h.is_empty() && c.starts_with(&h) { format!("~{}", &c[h.len()..]) } else { c.to_string() };
    let n = c.chars().count();
    if n <= 28 {
        c
    } else {
        let tail: String = c.chars().skip(n - 27).collect();
        format!("…{}", tail)
    }
}

pub fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
