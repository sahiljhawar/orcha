//! The terminal picker (ratatui + crossterm).
use crate::remote::*;
use crate::rexio;
use crate::scan;
use crate::types::*;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::crossterm::execute;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

enum Msg {
    Rows(Vec<Row>, HashMap<String, HostNote>),
    Live(Vec<Row>),
    Changed,
    Say(String),
    Preview((String, String), Preview),
    Tail(String, String, Vec<String>),
    Content(String, HashSet<String>, Vec<String>),
    Done(String),
    Titled(String, String, Result<(), String>),
}

/// The column the list is sorted by. Age means last activity.
#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Age,
    Host,
    Dir,
    Name,
}

impl Sort {
    fn next(self) -> Sort {
        match self {
            Sort::Age => Sort::Host,
            Sort::Host => Sort::Dir,
            Sort::Dir => Sort::Name,
            Sort::Name => Sort::Age,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Sort::Age => "age",
            Sort::Host => "host",
            Sort::Dir => "dir",
            Sort::Name => "name",
        }
    }
    /// Newest first for age, A to Z for the text columns.
    fn default_desc(self) -> bool {
        self == Sort::Age
    }
}

enum Item {
    Header(String, usize, bool),
    Row(usize),
}

#[derive(PartialEq)]
enum Mode {
    Normal,
    Filter,
    Prompt,
}

struct Prompt {
    kind: &'static str,
    label: String,
    text: String,
    id: String,
    orig: String,
}

// Colours are the terminal's own ANSI ones, so they follow your theme.
const SEL_BG: Color = Color::Indexed(238);
const DIR_FG: Color = Color::Indexed(110);
const HOST_COLORS: [Color; 5] = [Color::Cyan, Color::Magenta, Color::Yellow, Color::LightBlue, Color::LightGreen];

fn host_color(h: &str) -> Color {
    if h == "local" {
        return Color::Gray;
    }
    HOST_COLORS[h.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % HOST_COLORS.len()]
}

/// Fresh sessions stand out, old ones fade.
fn age_color(last: i64) -> Color {
    let s = now() - last;
    if s < 3600 {
        Color::Green
    } else if s < 86400 {
        Color::Reset
    } else if s < 7 * 86400 {
        Color::Gray
    } else {
        Color::DarkGray
    }
}

const COLS: [(&str, usize, usize); 5] = [("live", 0, 1), ("age", 2, 6), ("host", 7, 14), ("dir", 15, 43), ("name", 44, usize::MAX)];
const FILTER_COLS: [&str; 3] = ["host", "dir", "name"];

struct App {
    rows: Vec<Row>,
    notes: HashMap<String, HostNote>,
    hosts: Vec<(String, String)>,
    tx: Sender<Msg>,
    items: Vec<Item>,
    sel: usize,
    top: usize,
    filt: [String; 3],
    col: usize,
    live_only: bool,
    content: Option<(String, HashSet<String>)>,
    mode: Mode,
    prompt: Option<Prompt>,
    preview_on: bool,
    pv: HashMap<(String, String), Preview>,
    pv_loading: HashSet<(String, String)>,
    pv_id: String,
    pv_t: Instant,
    tails: HashMap<String, Vec<String>>,
    tail_t: HashMap<String, Instant>,
    tail_busy: HashSet<String>,
    sort: Sort,
    desc: bool,
    group: bool,
    /// What groups are made of: the host or dir column, whichever was sorted by last.
    group_by: Sort,
    collapsed: HashSet<String>,
    msg: String,
    msg_t: Instant,
    pending: HashSet<String>,
    searching: bool,
    busy: bool,
    poll_busy: bool,
    poll_now: bool,
    auto_t: Instant,
    poll_t: Instant,
    body: usize,
    md_cache: std::cell::RefCell<HashMap<(u64, usize), Vec<Line<'static>>>>,
    list_w: usize,
    press: Option<(usize, usize)>,
    drag: Option<(usize, usize)>,
    held: Option<((usize, usize), (usize, usize))>,
    screen: Vec<Vec<String>>,
    pv_scroll: usize,
    pv_area: (usize, usize, usize, usize),
    show_pane: bool,
    claude_titles: bool,
    quit: bool,
}

pub fn run(rows: Vec<Row>, notes: HashMap<String, HostNote>, hosts: Vec<(String, String)>) -> std::io::Result<()> {
    let (tx, rx) = channel();
    let mut app = App::new(rows, notes, hosts, tx);
    let mut terminal = ratatui::init();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        let _ = execute!(std::io::stdout(), DisableMouseCapture);
        hook(i);
    }));
    execute!(std::io::stdout(), EnableMouseCapture)?;
    app.start_refresh();
    let res = app.event_loop(&mut terminal, rx);
    rexio::stop_watching();
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    res
}

fn word_cut(s: &mut String) {
    let t = s.trim_end().to_string();
    let cut = t.rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
    s.truncate(cut);
}

/// Shared line editing for the filter and prompts. Returns false for keys it ignores.
fn edit(text: &mut String, k: &KeyEvent) -> bool {
    let m = k.modifiers;
    match k.code {
        KeyCode::Backspace => {
            if m.contains(KeyModifiers::SUPER) {
                text.clear();
            } else if m.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) {
                word_cut(text);
            } else {
                text.pop();
            }
            true
        }
        KeyCode::Char('u') if m.contains(KeyModifiers::CONTROL) => {
            text.clear(); // Ctrl+U, what Cmd+Backspace sends in most terminals
            true
        }
        KeyCode::Char('w') if m.contains(KeyModifiers::CONTROL) => {
            word_cut(text);
            true
        }
        KeyCode::Char(c) if !m.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) => {
            text.push(c);
            true
        }
        _ => false,
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

/// Copy to the clipboard: the system tool where there is one, and always the
/// OSC 52 escape, which most terminals (also over ssh) understand.
pub fn copy(text: &str) {
    if cfg!(test) {
        return; // tests must not touch the real clipboard
    }
    for tool in [("pbcopy", vec![]), ("wl-copy", vec![]), ("xclip", vec!["-selection", "clipboard"])] {
        if let Ok(mut c) = std::process::Command::new(tool.0).args(&tool.1).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
            if let Some(mut si) = c.stdin.take() {
                let _ = si.write_all(text.as_bytes());
            }
            let _ = c.wait();
            break;
        }
    }
    let mut o = std::io::stdout();
    let _ = write!(o, "\x1b]52;c;{}\x07", b64(text.as_bytes()));
    let _ = o.flush();
}

impl App {
    fn new(rows: Vec<Row>, notes: HashMap<String, HostNote>, hosts: Vec<(String, String)>, tx: Sender<Msg>) -> App {
        App {
            rows, notes, hosts, tx, items: vec![], sel: 0, top: 0,
            filt: Default::default(), col: 2, live_only: false, content: None,
            mode: Mode::Normal, prompt: None, preview_on: false, pv: HashMap::new(), pv_loading: HashSet::new(),
            pv_id: String::new(), pv_t: Instant::now(), tails: HashMap::new(), tail_t: HashMap::new(), tail_busy: HashSet::new(),
            sort: Sort::Age, desc: true, group: false, group_by: Sort::Dir, collapsed: HashSet::new(),
            msg: String::new(), msg_t: Instant::now(), pending: HashSet::new(), searching: false, busy: false, poll_busy: false, poll_now: false,
            auto_t: Instant::now(), poll_t: Instant::now(), body: 10, md_cache: Default::default(), list_w: 0, press: None, drag: None, held: None, screen: Vec::new(), pv_scroll: 0, pv_area: (0, 0, 0, 0), show_pane: true, claude_titles: load_state().claude_titles, quit: false,
        }
    }

    fn say(&mut self, s: impl Into<String>) {
        self.msg = s.into();
        self.msg_t = Instant::now();
    }

    // ---------------------------------------------------------------- data

    fn row_ok(&self, r: &Row) -> bool {
        if self.live_only && !r.live {
            return false;
        }
        if let Some((_, ids)) = &self.content {
            if !ids.contains(&r.id) {
                return false;
            }
        }
        let has = |h: &str, n: &str| n.is_empty() || h.to_lowercase().contains(&n.to_lowercase());
        has(&r.host, &self.filt[0]) && has(&r.cwd, &self.filt[1]) && has(&format!("{} {}", r.title, r.prompt), &self.filt[2])
    }

    /// Sort by a column. Host and dir also become what the list is grouped by;
    /// age and name only order the sessions inside the groups there are.
    fn sort_by(&mut self, k: Sort) {
        self.sort = k;
        self.desc = k.default_desc();
        if matches!(k, Sort::Host | Sort::Dir) {
            self.group_by = k;
        }
    }

    fn group_key<'a>(&self, r: &'a Row) -> &'a str {
        if self.group_by == Sort::Host { &r.host } else { &r.cwd }
    }

    fn rebuild(&mut self) {
        let mut idx: Vec<usize> = (0..self.rows.len()).filter(|&i| self.row_ok(&self.rows[i])).collect();
        let rows = &self.rows;
        // Pinned sessions stay on top. The column order is reversed for descending.
        let (sort, desc) = (self.sort, self.desc);
        idx.sort_by(|&a, &b| {
            let (x, y) = (&rows[a], &rows[b]);
            let key = match sort {
                Sort::Age => x.last.cmp(&y.last),
                Sort::Host => x.host.to_lowercase().cmp(&y.host.to_lowercase()),
                Sort::Dir => x.cwd.to_lowercase().cmp(&y.cwd.to_lowercase()),
                Sort::Name => x.title.to_lowercase().cmp(&y.title.to_lowercase()),
            };
            let key = if desc { key.reverse() } else { key };
            (!x.pin).cmp(&!y.pin).then(key).then(y.last.cmp(&x.last))
        });
        self.items.clear();
        if !self.group {
            self.items.extend(idx.into_iter().map(Item::Row));
        } else {
            // By name when that column is sorted, else the most recent group first.
            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
            for i in idx {
                let key = self.group_key(&rows[i]);
                match groups.iter_mut().find(|g| g.0 == key) {
                    Some(g) => g.1.push(i),
                    None => groups.push((key.to_string(), vec![i])),
                }
            }
            if self.sort == self.group_by {
                groups.sort_by_key(|g| g.0.to_lowercase());
                if self.desc {
                    groups.reverse();
                }
            } else {
                groups.sort_by_key(|g| g.1.iter().map(|&i| rows[i].last).max().unwrap_or(0));
                if self.desc {
                    groups.reverse();
                }
            }
            for (key, members) in groups {
                let col = self.collapsed.contains(&key);
                self.items.push(Item::Header(key, members.len(), col));
                if !col {
                    self.items.extend(members.into_iter().map(Item::Row));
                }
            }
        }
        if self.sel >= self.items.len() {
            self.sel = self.items.len().saturating_sub(1);
        }
    }

    fn sel_row(&self) -> Option<&Row> {
        match self.items.get(self.sel) {
            Some(Item::Row(i)) => self.rows.get(*i),
            _ => None,
        }
    }

    fn sel_id(&self) -> Option<String> {
        self.sel_row().map(|r| r.id.clone())
    }

    fn relocate(&mut self, id: Option<String>) {
        self.rebuild();
        if let Some(id) = id {
            if let Some(p) = self.items.iter().position(|it| matches!(it, Item::Row(i) if self.rows[*i].id == id)) {
                self.sel = p;
            }
        }
    }

    // ---------------------------------------------------------------- background work

    fn start_refresh(&mut self) {
        self.auto_t = Instant::now();
        if self.busy {
            return;
        }
        self.busy = true;
        let (tx, hosts) = (self.tx.clone(), self.hosts.clone());
        std::thread::spawn(move || {
            let (mut rows, notes) = all_rows(true, &hosts);
            rexio::detect_waiting(&mut rows);
            let _ = tx.send(Msg::Rows(rows, notes));
        });
    }

    /// Have Rex report state changes on every host with a running session.
    fn watch_hosts(&self) {
        let hosts: HashSet<String> = self.rows.iter().filter(|r| r.live).map(|r| r.host.clone()).collect();
        for h in hosts {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                rexio::watch(&h, move || {
                    let _ = tx.send(Msg::Changed);
                })
            });
        }
    }

    fn start_poll(&mut self) {
        self.poll_t = Instant::now();
        if self.poll_busy || self.busy {
            return;
        }
        self.poll_busy = true;
        let tx = self.tx.clone();
        let mut snap: Vec<Row> = self.rows.iter().filter(|r| r.live || r.host == "local").cloned().collect();
        std::thread::spawn(move || {
            // Local liveness is a cheap registry read, remote liveness waits for the full refresh.
            let reg = scan::live_sessions();
            for r in snap.iter_mut().filter(|r| r.host == "local") {
                match reg.get(&r.id) {
                    Some((pid, st)) => {
                        r.live = true;
                        r.pid = *pid;
                        r.status = st.clone();
                    }
                    None => {
                        r.live = false;
                        r.status.clear();
                        r.waiting = false;
                    }
                }
            }
            for r in snap.iter_mut().filter(|r| !r.live) {
                r.waiting = false;
            }
            rexio::detect_waiting(&mut snap);
            let _ = tx.send(Msg::Live(snap));
        });
    }

    fn open(&mut self, r: Row, force: bool) {
        if self.pending.contains(&r.id) {
            self.say("already opening that one...");
            return;
        }
        self.pending.insert(r.id.clone());
        self.say(format!("opening {} on {}...", trunc(&r.title, 30), r.host));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let out = rexio::open_session(&r, force);
            let _ = tx.send(Msg::Done(r.id.clone()));
            let _ = tx.send(Msg::Say(out));
        });
    }

    fn search(&mut self, q: String) {
        self.searching = true;
        self.say(format!("searching all hosts for {:?}...", q));
        let (tx, hosts) = (self.tx.clone(), self.hosts.clone());
        std::thread::spawn(move || {
            let (ids, failed) = search_all(&q, &hosts);
            let _ = tx.send(Msg::Content(q, ids, failed));
        });
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Rows(rows, notes) => {
                let id = self.sel_id();
                let old: HashMap<String, bool> = self.rows.iter().map(|r| (r.id.clone(), r.waiting)).collect();
                self.rows = rows;
                self.notes = notes;
                self.busy = false;
                self.pv.clear();
                self.watch_hosts();
                self.notify_waiting(&old);
                self.relocate(id);
            }
            Msg::Live(snap) => {
                self.poll_busy = false;
                let id = self.sel_id();
                let old: HashMap<String, bool> = self.rows.iter().map(|r| (r.id.clone(), r.waiting)).collect();
                let by: HashMap<String, Row> = snap.into_iter().map(|r| (r.id.clone(), r)).collect();
                for r in self.rows.iter_mut() {
                    if let Some(n) = by.get(&r.id) {
                        r.live = n.live;
                        r.status = n.status.clone();
                        r.pid = n.pid;
                        r.waiting = n.waiting;
                        if !n.block.is_empty() {
                            r.block = n.block.clone();
                        }
                    }
                }
                self.notify_waiting(&old);
                self.relocate(id);
            }
            Msg::Changed => self.poll_now = true,
            Msg::Say(s) => self.say(s),
            Msg::Titled(id, title, res) => match res {
                Ok(()) => {
                    // The title now lives in Claude's own transcript, so the orcha-side name is redundant.
                    let mut st = load_state();
                    st.names.remove(&id);
                    save_state(&st);
                    for r in self.rows.iter_mut().filter(|r| r.id == id) {
                        r.orig = title.clone();
                        r.title = title.clone();
                    }
                    self.say("renamed in orcha and in Claude (shown by claude --resume)");
                    self.rebuild();
                }
                Err(e) => self.say(format!("renamed in orcha only: {}", e)),
            },
            Msg::Done(id) => {
                self.pending.remove(&id);
                self.start_refresh();
            }
            Msg::Preview(k, p) => {
                self.pv_loading.remove(&k);
                self.pv.insert(k, p);
            }
            Msg::Tail(id, block, lines) => {
                self.tail_busy.remove(&id);
                if !lines.is_empty() {
                    self.tails.insert(id.clone(), lines);
                }
                if !block.is_empty() {
                    if let Some(r) = self.rows.iter_mut().find(|r| r.id == id) {
                        r.block = block;
                    }
                }
            }
            Msg::Content(q, ids, failed) => {
                self.searching = false;
                let note = if failed.is_empty() { String::new() } else { format!("   (could not search: {})", failed.join(", ")) };
                self.say(format!("{} sessions contain {:?}{}", ids.len(), q, note));
                self.content = Some((q, ids));
                self.sel = 0;
                self.top = 0;
                self.rebuild();
            }
        }
    }

    /// Ring the bell when a session starts waiting for input.
    fn notify_waiting(&mut self, old: &HashMap<String, bool>) {
        let fresh: Vec<String> = self.rows.iter().filter(|r| r.waiting && !old.get(&r.id).copied().unwrap_or(false)).map(|r| format!("{} ({})", trunc(&r.title, 40), r.host)).collect();
        if let Some(first) = fresh.first() {
            let mut o = std::io::stdout();
            let _ = o.write_all(b"\x07");
            let _ = o.flush();
            self.say(format!("◆ waiting for you: {}", first));
        }
    }

    fn tick(&mut self) {
        let typing = self.mode != Mode::Normal;
        if self.auto_t.elapsed() > Duration::from_secs(45) && !typing {
            self.start_refresh();
        }
        // A state change is picked up at once, the timer covers everything else.
        if self.poll_t.elapsed() > Duration::from_secs(10) || (self.poll_now && !self.poll_busy && !self.busy) {
            self.poll_now = false;
            self.start_poll();
        }
        if !self.msg.is_empty() && self.msg_t.elapsed() > Duration::from_secs(8) && self.pending.is_empty() && !self.searching {
            self.msg.clear();
        }
        if !self.preview_on {
            return;
        }
        let r = match self.sel_row() {
            Some(r) => r.clone(),
            None => return,
        };
        let q = self.content.as_ref().map(|c| c.0.clone()).unwrap_or_default();
        if self.pv_id != r.id {
            self.pv_id = r.id.clone();
            self.pv_t = Instant::now();
            self.pv_scroll = 0;
        }
        let key = (r.id.clone(), q.clone());
        if !self.pv.contains_key(&key) && !self.pv_loading.contains(&key) && self.pv_t.elapsed() > Duration::from_millis(250) {
            self.pv_loading.insert(key.clone());
            let tx = self.tx.clone();
            let r2 = r.clone();
            std::thread::spawn(move || {
                let p = get_preview(&r2, &q);
                let _ = tx.send(Msg::Preview(key, p));
            });
        }
        // Live pane tail, refreshed every 2 seconds while the session is selected.
        let due = self.tail_t.get(&r.id).map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(true);
        if r.live && due && !self.tail_busy.contains(&r.id) && self.pv_t.elapsed() > Duration::from_millis(250) {
            self.tail_busy.insert(r.id.clone());
            self.tail_t.insert(r.id.clone(), Instant::now());
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let (b, lines) = rexio::pane_tail(&r, 40).unwrap_or_default();
                let _ = tx.send(Msg::Tail(r.id.clone(), b, lines));
            });
        }
    }

    // ---------------------------------------------------------------- actions

    fn toggle_pin(&mut self) {
        let id = match self.sel_id() {
            Some(i) => i,
            None => return,
        };
        let mut st = load_state();
        if let Some(p) = st.pinned.iter().position(|x| *x == id) {
            st.pinned.remove(p);
        } else {
            st.pinned.push(id.clone());
        }
        save_state(&st);
        for r in self.rows.iter_mut().filter(|r| r.id == id) {
            r.pin = st.pinned.contains(&id);
        }
        // The row moves, the highlight stays where it is on screen.
        self.rebuild();
    }

    fn finish_prompt(&mut self) {
        let pr = match self.prompt.take() {
            Some(p) => p,
            None => return,
        };
        self.mode = Mode::Normal;
        let text = pr.text.trim().to_string();
        if pr.kind == "rename" {
            let mut st = load_state();
            if !text.is_empty() && text != pr.orig {
                st.names.insert(pr.id.clone(), text.clone());
            } else {
                st.names.remove(&pr.id);
            }
            st.claude_titles = self.claude_titles;
            save_state(&st);
            for r in self.rows.iter_mut().filter(|r| r.id == pr.id) {
                r.title = st.names.get(&r.id).cloned().unwrap_or_else(|| r.orig.clone());
            }
            let target = self.rows.iter().find(|r| r.id == pr.id).cloned();
            match target {
                Some(row) if self.claude_titles && !text.is_empty() && text != pr.orig => {
                    self.say("renamed, writing the title into Claude...");
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let res = set_claude_title(&row, &text);
                        let _ = tx.send(Msg::Titled(row.id.clone(), text, res));
                    });
                }
                _ => self.say(if text.is_empty() { "name reset" } else { "renamed (stored by orcha, Claude's own title is unchanged)" }),
            }
        } else if !text.is_empty() {
            self.search(text);
        } else {
            self.content = None;
            self.say("content search cleared");
        }
        self.rebuild();
    }

    fn clear_filters(&mut self) {
        self.filt = Default::default();
        self.live_only = false;
        self.content = None;
        self.sel = 0;
        self.top = 0;
    }

    fn filters_active(&self) -> bool {
        self.filt.iter().any(|f| !f.is_empty()) || self.live_only || self.content.is_some()
    }

    fn key(&mut self, k: KeyEvent) {
        if k.kind != KeyEventKind::Press {
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.held.take().is_some() && k.code == KeyCode::Esc {
            return;
        }
        match self.mode {
            Mode::Prompt => {
                match k.code {
                    KeyCode::Tab if self.prompt.as_ref().map(|p| p.kind == "rename").unwrap_or(false) => {
                        self.claude_titles = !self.claude_titles;
                        let mut st = load_state();
                        st.claude_titles = self.claude_titles;
                        save_state(&st);
                    }
                    KeyCode::Enter => self.finish_prompt(),
                    KeyCode::Esc => {
                        self.prompt = None;
                        self.mode = Mode::Normal;
                    }
                    _ => {
                        if let Some(p) = self.prompt.as_mut() {
                            edit(&mut p.text, &k);
                        }
                    }
                }
                return;
            }
            Mode::Filter => {
                match k.code {
                    KeyCode::Enter => self.mode = Mode::Normal,
                    KeyCode::Esc => {
                        self.filt[self.col].clear();
                        self.mode = Mode::Normal;
                    }
                    KeyCode::Tab => self.col = (self.col + 1) % 3,
                    KeyCode::BackTab => self.col = (self.col + 2) % 3,
                    _ => {
                        let c = self.col;
                        if !edit(&mut self.filt[c], &k) {
                            return;
                        }
                    }
                }
                self.sel = 0;
                self.top = 0;
                self.rebuild();
                return;
            }
            Mode::Normal => {}
        }
        let n = self.items.len();
        let last = n.saturating_sub(1);
        match k.code {
            KeyCode::Esc if self.filters_active() => {
                self.clear_filters();
                self.rebuild();
            }
            KeyCode::Esc => self.quit = true,
            KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
            KeyCode::PageDown => self.sel = (self.sel + self.body).min(last),
            KeyCode::PageUp => self.sel = self.sel.saturating_sub(self.body),
            KeyCode::Home | KeyCode::Char('g') => self.sel = 0,
            KeyCode::End | KeyCode::Char('G') => self.sel = last,
            KeyCode::Char('/') | KeyCode::Tab => self.mode = Mode::Filter,
            KeyCode::Char('d') if k.modifiers.contains(KeyModifiers::CONTROL) => self.pv_scroll = self.pv_scroll.saturating_sub(self.body / 2),
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => self.pv_scroll += self.body / 2,
            KeyCode::Char('[') => self.pv_scroll += 3,
            KeyCode::Char(']') => self.pv_scroll = self.pv_scroll.saturating_sub(3),
            KeyCode::Char(c) => {
                let sel = self.sel_row().cloned();
                match c.to_ascii_lowercase() {
                    'q' => self.quit = true,
                    'l' => {
                        self.live_only = !self.live_only;
                        self.sel = 0;
                        self.top = 0;
                        self.rebuild();
                    }
                    'r' => self.start_refresh(),
                    'v' | ' ' => self.preview_on = !self.preview_on,
                    'm' => {
                        self.show_pane = !self.show_pane;
                        self.pv_scroll = 0;
                        self.say(if self.show_pane { "preview shows the live pane" } else { "preview shows the transcript" });
                    }
                    's' => {
                        self.prompt = Some(Prompt { kind: "search", label: "search conversation text on all hosts:".into(), text: String::new(), id: String::new(), orig: String::new() });
                        self.mode = Mode::Prompt;
                    }
                    'n' => {
                        if let Some(r) = sel {
                            self.prompt = Some(Prompt { kind: "rename", label: "rename:".into(), text: r.title.clone(), id: r.id.clone(), orig: r.orig.clone() });
                            self.mode = Mode::Prompt;
                        }
                    }
                    'p' => self.toggle_pin(),
                    't' => {
                        self.sort_by(self.sort.next());
                        self.rebuild();
                    }
                    '-' => {
                        self.desc = !self.desc;
                        self.rebuild();
                    }
                    'c' => {
                        if !self.group {
                            self.say("grouping is off, press d first");
                        } else {
                            // Fold every group, or unfold them all if they are all folded already.
                            let keys: HashSet<String> = self.rows.iter().filter(|r| self.row_ok(r)).map(|r| self.group_key(r).to_string()).collect();
                            if keys.iter().all(|k| self.collapsed.contains(k)) {
                                self.collapsed.clear();
                            } else {
                                self.collapsed.extend(keys);
                            }
                            self.sel = 0;
                            self.top = 0;
                            self.rebuild();
                        }
                    }
                    'd' => {
                        self.group = !self.group;
                        self.sel = 0;
                        self.top = 0;
                        self.rebuild();
                    }
                    'o' => {
                        if let Some(r) = sel {
                            self.open(r, true);
                        }
                    }
                    'y' => {
                        if let Some(r) = sel {
                            if c == 'y' {
                                copy(&r.id);
                                self.say(format!("copied session id {}", &r.id[..8]));
                            } else {
                                copy(&format!("cd {} && claude --resume {}", shq(&r.cwd), r.id));
                                self.say(if r.host == "local" { "copied resume command".to_string() } else { format!("copied resume command (run it on {})", r.host) });
                            }
                        }
                    }
                    _ => {}
                }
            }
            KeyCode::Enter => match self.items.get(self.sel) {
                Some(Item::Header(..)) => self.toggle_fold(self.sel),
                Some(Item::Row(i)) => {
                    let r = self.rows[*i].clone();
                    self.open(r, false);
                }
                None => {}
            },
            _ => {}
        }
    }

    /// Keep a drag inside the pane it started in (list or preview), so selecting
    /// a title does not also pick up the preview next to it.
    fn clamp_to_pane(&self, start: (usize, usize), p: (usize, usize)) -> (usize, usize) {
        let h = self.screen.len();
        let w = self.screen.first().map(|r| r.len()).unwrap_or(0);
        if w == 0 || h == 0 {
            return p;
        }
        let in_body = |y: usize| y >= 1 && y + 2 < h;
        let (x, y) = (p.0.min(w - 1), p.1.min(h - 1));
        if self.preview_on && self.list_w < w && in_body(start.1) {
            return if start.0 < self.list_w { (x.min(self.list_w - 1), y) } else { (x.max(self.list_w + 1), y) };
        }
        (x, y)
    }

    /// Text of the rendered screen between two cells, as a terminal would copy it.
    fn selected_text(&self, a: (usize, usize), b: (usize, usize)) -> String {
        let ((x1, y1), (x2, y2)) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
        let mut lines = Vec::new();
        for y in y1..=y2 {
            let row = match self.screen.get(y) {
                Some(r) => r,
                None => break,
            };
            let from = if y == y1 { x1 } else { 0 };
            let to = if y == y2 { x2 } else { row.len().saturating_sub(1) };
            let (from, to) = (from.min(to), to.min(row.len().saturating_sub(1)));
            let (lo, hi) = if self.preview_on && self.list_w > 0 && self.list_w < row.len() && a.0 < self.list_w && y > 0 { (0, to.min(self.list_w - 1)) } else { (from, to) };
            let seg: String = row[if y == y1 { from.max(lo) } else { lo }..=hi.max(lo)].concat();
            lines.push(seg.trim_end().to_string());
        }
        lines.join("\n")
    }

    /// Fold or unfold the group whose title is at this place in the list.
    fn toggle_fold(&mut self, at: usize) {
        if let Some(Item::Header(key, ..)) = self.items.get(at) {
            let key = key.clone();
            if !self.collapsed.remove(&key) {
                self.collapsed.insert(key);
            }
            self.rebuild();
        }
    }

    fn header_click(&mut self, x: usize) {
        if let Some((label, _, _)) = COLS.iter().find(|(_, a, b)| x >= *a && (*b == usize::MAX || x <= *b)) {
            let key = match *label {
                "age" => Some(Sort::Age),
                "host" => Some(Sort::Host),
                "dir" => Some(Sort::Dir),
                "name" => Some(Sort::Name),
                _ => None,
            };
            match key {
                // Click a column to sort by it, click it again to flip the order.
                Some(k) if k == self.sort => self.desc = !self.desc,
                Some(k) => self.sort_by(k),
                None => self.live_only = !self.live_only,
            }
            self.sel = 0;
            self.top = 0;
            self.rebuild();
        }
    }

    fn mouse(&mut self, kind: MouseEventKind, x: u16, y: u16) {
        if self.mode == Mode::Prompt {
            return;
        }
        let n = self.items.len();
        if matches!(kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
            self.held = None; // the text moves, so the highlight would be wrong
        }
        let (x, y) = (x as usize, y as usize);
        let (ax, ay, bx, by) = self.pv_area;
        let in_preview = self.preview_on && x >= ax && x < bx && y >= ay && y < by;
        match kind {
            MouseEventKind::ScrollUp if in_preview => self.pv_scroll += 3,
            MouseEventKind::ScrollDown if in_preview => self.pv_scroll = self.pv_scroll.saturating_sub(3),
            MouseEventKind::ScrollUp => self.sel = self.sel.saturating_sub(1),
            MouseEventKind::ScrollDown => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            MouseEventKind::Down(MouseButton::Left) => {
                // A press may turn into a text selection (drag), so only rows are acted on at once.
                self.held = None;
                self.press = Some((x, y));
                self.drag = None;
                if y >= 2 && y < 2 + self.body && x < self.list_w && self.top + y - 2 < n {
                    self.sel = self.top + y - 2;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(p) = self.press {
                    let e = self.clamp_to_pane(p, (x, y));
                    if e != p {
                        self.drag = Some(e);
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let (press, drag) = (self.press.take(), self.drag.take());
                match (press, drag) {
                    (Some(p), Some(e)) => {
                        self.held = Some((p, e)); // stays highlighted until the next click or key
                        let text = self.selected_text(p, e);
                        if !text.trim().is_empty() {
                            copy(&text);
                            self.say(format!("copied {} characters", text.chars().count()));
                        }
                    }
                    (Some((px, 1)), None) => self.header_click(px),
                    (Some((px, py)), None) if py >= 2 && py < 2 + self.body && px < self.list_w => self.toggle_fold(self.top + py - 2),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn event_loop(&mut self, terminal: &mut ratatui::DefaultTerminal, rx: Receiver<Msg>) -> std::io::Result<()> {
        self.rebuild();
        while !self.quit {
            while let Ok(m) = rx.try_recv() {
                self.handle(m);
            }
            self.tick();
            self.rebuild();
            terminal.draw(|f| self.render(f))?;
            if event::poll(Duration::from_millis(80))? {
                match event::read()? {
                    Event::Key(k) => self.key(k),
                    Event::Mouse(m) => self.mouse(m.kind, m.column, m.row),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- drawing

    fn render(&mut self, f: &mut Frame) {
        let area = f.area();
        let (w, h) = (area.width as usize, area.height as usize);
        if h < 6 {
            return;
        }
        // The preview sits on the right when the terminal is wide enough, else at the bottom.
        let side = self.preview_on && w >= 100;
        let pvh = if self.preview_on && !side { (h / 3).clamp(4, 10) } else { 0 };
        let lw = if side { w * 11 / 20 } else { w };
        self.list_w = lw;
        self.body = h.saturating_sub(4 + pvh);
        if self.sel < self.top {
            self.top = self.sel;
        }
        if self.sel >= self.top + self.body {
            self.top = self.sel + 1 - self.body;
        }
        let dim = Style::default().add_modifier(Modifier::DIM);
        let bold = Style::default().add_modifier(Modifier::BOLD);

        // top row: title, filters, then the latest status message
        let n_rows = self.rows.iter().filter(|r| self.row_ok(r)).count();
        let mut head = format!("orcha  {} sessions", n_rows);
        if self.busy {
            head += "  (refreshing hosts...)";
        }
        if !self.pending.is_empty() {
            head += &format!("  (opening {}...)", self.pending.len());
        }
        if let Some((q, _)) = &self.content {
            head += &format!("  [contains: {}]", q);
        }
        if self.group {
            head += &format!("  [grouped by {}]", self.group_by.label());
        }
        let act: Vec<String> = FILTER_COLS.iter().zip(self.filt.iter()).filter(|(_, v)| !v.is_empty()).map(|(c, v)| format!("{}={}", c, v)).collect();
        if !act.is_empty() || self.live_only {
            head += &format!("  [filter: {}]", act.iter().cloned().chain(self.live_only.then(|| "live".to_string())).collect::<Vec<_>>().join("  "));
        }
        let mut missing: Vec<&str> = self.notes.iter().filter(|(_, v)| v.error.contains("not installed")).map(|(k, _)| k.as_str()).collect();
        let mut unreachable: Vec<&str> = self.notes.iter().filter(|(_, v)| !v.error.is_empty() && !v.error.contains("not installed")).map(|(k, _)| k.as_str()).collect();
        missing.sort();
        unreachable.sort();
        let mut spans = vec![Span::styled("orcha", bold.fg(Color::Cyan)), Span::styled(head[5..].to_string(), bold)];
        if !self.msg.is_empty() {
            spans.push(Span::styled(format!("   {}", self.msg), Style::default().fg(Color::Yellow)));
        } else if !missing.is_empty() || !unreachable.is_empty() {
            let mut t = String::new();
            if !missing.is_empty() {
                t += &format!("   orcha not installed on {} (run: orcha deploy)", missing.join(", "));
            }
            if !unreachable.is_empty() {
                t += &format!("   unreachable: {}", unreachable.join(", "));
            }
            spans.push(Span::styled(t, Style::default().fg(Color::Red)));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), Rect::new(0, 0, area.width, 1));

        // column header row
        let mut cs: Vec<Span> = Vec::new();
        let mut pos = 0usize;
        for (label, x0, _) in COLS {
            let mut t = if label == "live" { "●".to_string() } else { label.to_string() };
            let active = match label {
                "live" => self.live_only,
                "host" => !self.filt[0].is_empty(),
                "dir" => !self.filt[1].is_empty(),
                "name" => !self.filt[2].is_empty(),
                _ => false,
            };
            if active {
                t.push('*');
            }
            let sorted = label == self.sort.label();
            if sorted {
                t.push(if self.desc { '▼' } else { '▲' });
            }
            if x0 > pos {
                cs.push(Span::raw(" ".repeat(x0 - pos)));
                pos = x0;
            }
            let mut st = Style::default().add_modifier(Modifier::UNDERLINED);
            if sorted {
                st = st.add_modifier(Modifier::BOLD).fg(Color::Cyan);
            }
            if self.mode == Mode::Filter && FILTER_COLS[self.col] == label {
                st = st.add_modifier(Modifier::REVERSED);
            }
            pos += t.chars().count();
            cs.push(Span::styled(t, st));
        }
        f.render_widget(Paragraph::new(Line::from(cs)), Rect::new(0, 1, area.width, 1));

        // rows
        let mut lines: Vec<Line> = Vec::new();
        for i in 0..self.body {
            let j = self.top + i;
            let it = match self.items.get(j) {
                Some(it) => it,
                None => break,
            };
            let selected = j == self.sel;
            let line = match it {
                Item::Header(key, n, col) => {
                    let t = format!("{} {}", if *col { "▸" } else { "▾" }, short_cwd(key));
                    let fg = if self.group_by == Sort::Host { host_color(key) } else { Color::Magenta };
                    Line::from(vec![Span::styled(t, bold.fg(fg)), Span::styled(format!("  ({})", n), dim)]).style(if selected { Style::default().bg(SEL_BG) } else { Style::default() })
                }
                Item::Row(ri) => {
                    let r = &self.rows[*ri];
                    let (m, col) = if !r.live {
                        (' ', Color::Reset)
                    } else if r.waiting {
                        ('◆', Color::Red)
                    } else if r.status == "busy" {
                        ('●', Color::Green)
                    } else {
                        ('○', Color::Yellow)
                    };
                    let mut ms = Style::default().fg(col);
                    if r.waiting {
                        ms = ms.add_modifier(Modifier::BOLD);
                    }
                    let title = if r.title.is_empty() { "(untitled)".to_string() } else { r.title.clone() };
                    let mut spans = vec![
                        Span::styled(m.to_string(), ms),
                        Span::styled(format!(" {:<4}", ago(r.last)), Style::default().fg(age_color(r.last))),
                        Span::styled(format!(" {:<7}", trunc(&r.host, 7)), Style::default().fg(host_color(&r.host))),
                        Span::styled(format!(" {:<28} ", short_cwd(&r.cwd)), Style::default().fg(DIR_FG)),
                    ];
                    if r.pin {
                        spans.push(Span::styled("★ ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)));
                    }
                    spans.push(Span::styled(title, if selected { bold } else { Style::default() }));
                    Line::from(spans).style(if selected { Style::default().bg(SEL_BG) } else { Style::default() })
                }
            };
            lines.push(line);
        }
        f.render_widget(Paragraph::new(lines), Rect::new(0, 2, lw as u16, self.body as u16));

        // preview pane, on the right
        if side {
            let (px, pw) = (lw + 1, w - lw - 1);
            for y in 1..h.saturating_sub(2) {
                f.render_widget(Paragraph::new(Span::styled("│", dim)), Rect::new(lw as u16, y as u16, 1, 1));
            }
            if let Some(r) = self.sel_row() {
                let q = self.content.as_ref().map(|c| c.0.clone()).unwrap_or_default();
                let title = if r.title.is_empty() { "(untitled)".to_string() } else { r.title.clone() };
                f.render_widget(Paragraph::new(Span::styled(trunc(&title, pw.saturating_sub(1)), bold)), Rect::new(px as u16, 1, pw as u16, 1));
                let room = h.saturating_sub(4);
                let r = r.clone();
                let (ls, max) = self.preview_lines(&r, &self.pv.get(&(r.id.clone(), q)).cloned(), pw, room, self.pv_scroll);
                self.pv_scroll = self.pv_scroll.min(max);
                self.pv_area = (px, 1, w, h - 2);
                f.render_widget(Paragraph::new(ls), Rect::new(px as u16, 2, pw as u16, room as u16));
                if max > 0 {
                    let hint = if self.pv_scroll > 0 { format!("  ↑{} ([ ] scroll)", self.pv_scroll) } else { "  ([ ] scroll)".to_string() };
                    let used = title.chars().count().min(pw.saturating_sub(1));
                    if used + hint.chars().count() < pw {
                        f.render_widget(Paragraph::new(Span::styled(hint, dim)), Rect::new((px + used) as u16, 1, (pw - used) as u16, 1));
                    }
                }
            }
        }

        // preview pane, at the bottom of a narrow terminal
        if pvh > 0 {
            let py = (h - 2 - pvh) as u16;
            if let Some(r) = self.sel_row() {
                let q = self.content.as_ref().map(|c| c.0.clone()).unwrap_or_default();
                let title = format!("─ {} ", if r.title.is_empty() { "(untitled)" } else { &r.title });
                let bar = format!("{}{}", title, "─".repeat(w.saturating_sub(title.chars().count())));
                f.render_widget(Paragraph::new(Span::styled(bar, dim)), Rect::new(0, py, area.width, 1));
                let r = r.clone();
                let (ls, max) = self.preview_lines(&r, &self.pv.get(&(r.id.clone(), q)).cloned(), w, pvh - 1, self.pv_scroll);
                self.pv_scroll = self.pv_scroll.min(max);
                self.pv_area = (0, py as usize, w, h - 2);
                f.render_widget(Paragraph::new(ls), Rect::new(0, py + 1, area.width, (pvh - 1) as u16));
            }
        }

        // id line and footer
        if let Some(r) = self.sel_row() {
            f.render_widget(Paragraph::new(Span::styled(format!("{}  {}", r.id, r.cwd), dim)), Rect::new(0, (h - 2) as u16, area.width, 1));
        }
        let key = bold.fg(Color::Cyan);
        let foot: Line = match (&self.prompt, &self.mode) {
            (Some(p), _) => {
                let hint = if p.kind == "rename" {
                    format!("   enter ok  tab: also write to Claude [{}]  esc cancel", if self.claude_titles { "on" } else { "off" })
                } else {
                    "    enter ok   esc cancel".to_string()
                };
                Line::from(vec![Span::styled(p.label.clone(), bold.fg(Color::Yellow)), Span::raw(format!(" {}█", p.text)), Span::styled(hint, dim)])
            }
            (None, Mode::Filter) => Line::from(vec![
                Span::styled(format!("filter {}:", FILTER_COLS[self.col]), bold.fg(Color::Yellow)),
                Span::raw(format!(" {}█", self.filt[self.col])),
                Span::styled("    tab next column   enter done   esc clear", dim),
            ]),
            _ => {
                let mut v = Vec::new();
                for (k, l) in [("enter", "open"), ("/", "filter"), ("s", "search text"), ("v", "preview"), ("n", "rename"), ("p", "pin"), ("t", "sort"), ("-", "flip"), ("d", "group"), ("c", "fold"), ("r", "refresh"), ("y", "copy"), ("q", "quit")] {
                    v.push(Span::styled(k, key));
                    v.push(Span::styled(format!(" {}  ", l), dim));
                }
                Line::from(v)
            }
        };
        f.render_widget(Paragraph::new(foot), Rect::new(0, (h - 1) as u16, area.width, 1));

        // Remember what is on screen (for copying a selection) and highlight the selection.
        let buf = f.buffer_mut();
        self.screen = (0..h).map(|y| (0..w).map(|x| buf.cell((x as u16, y as u16)).map(|c| c.symbol().to_string()).unwrap_or_default()).collect()).collect();
        let shown = match (self.press, self.drag) {
            (Some(p), Some(e)) => Some((p, e)),
            _ => self.held,
        };
        if let Some((p, e)) = shown {
            let ((x1, y1), (x2, y2)) = if (p.1, p.0) <= (e.1, e.0) { (p, e) } else { (e, p) };
            for y in y1..=y2.min(h - 1) {
                let from = if y == y1 { x1 } else { 0 };
                let to = if y == y2 { x2 } else { w - 1 };
                for x in from..=to.min(w - 1) {
                    if let Some(c) = buf.cell_mut((x as u16, y as u16)) {
                        c.set_style(Style::default().add_modifier(Modifier::REVERSED));
                    }
                }
            }
        }
    }

    /// Lines for the preview and the largest scroll offset. `scroll` counts lines
    /// up from the bottom, 0 shows the newest.
    fn preview_lines(&self, r: &Row, p: &Option<Preview>, w: usize, room: usize, scroll: usize) -> (Vec<Line<'static>>, usize) {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let plain = |s: String| Line::raw(trunc(&s, w.saturating_sub(1)));
        let p = match p {
            None => return (vec![Line::styled("loading...", dim)], 0),
            Some(p) => p,
        };
        if let Some(e) = &p.error {
            return (vec![plain(e.clone())], 0);
        }
        let fmt = |n: Option<u64>| match n {
            None => "-".to_string(),
            Some(n) if n >= 1000 => format!("{:.1}k", n as f64 / 1000.0),
            Some(n) => n.to_string(),
        };
        let mut l0 = vec![
            Span::styled(r.host.clone(), Style::default().fg(host_color(&r.host)).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {}", r.cwd), Style::default().fg(DIR_FG)),
        ];
        if !p.branch.is_empty() {
            l0.push(Span::styled(format!("   branch {}", p.branch), Style::default().fg(Color::Yellow)));
        }
        let l1 = vec![
            Span::raw(format!("{} prompts", p.turns)),
            Span::styled("   cost ", dim),
            Span::styled(p.cost.map(|c| format!("${:.2}", c)).unwrap_or("-".into()), Style::default().fg(Color::Green)),
            Span::styled("   tokens ", dim),
            Span::raw(format!("{} in / {} out", fmt(p.tin), fmt(p.tout))),
        ];
        let mut out: Vec<Line> = vec![Line::from(l0), Line::from(l1)];
        for s in &p.snips {
            out.push(Line::styled(trunc(&format!("match: ...{}...", s), w.saturating_sub(1)), Style::default().fg(Color::Yellow)));
        }
        let room_left = room.saturating_sub(out.len());
        // A live session shows its pane (what it is doing right now) unless you press m
        // for the transcript, a closed session always shows the transcript.
        let mut body: Vec<Line> = Vec::new();
        match (r.live && self.show_pane, self.tails.get(&r.id)) {
            (true, Some(t)) if !t.is_empty() => {
                body.push(Line::styled("live pane (m: transcript):", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)));
                body.extend(t.iter().filter(|l| !l.trim().is_empty()).map(|l| plain(format!("  {}", l.trim_end()))));
            }
            _ => {
                let width = w.saturating_sub(10).max(20);
                for (role, text) in &p.msgs {
                    let (name, color) = if role == "you" { ("you:", Color::Green) } else { ("claude:", Color::Magenta) };
                    let lead_style = Style::default().fg(color).add_modifier(Modifier::BOLD);
                    if role != "you" {
                        // Claude's replies are markdown: headings, lists, code and tables get rendered.
                        use std::hash::{Hash, Hasher};
                        let mut hs = std::collections::hash_map::DefaultHasher::new();
                        text.hash(&mut hs);
                        let key = (hs.finish(), w);
                        let mut cache = self.md_cache.borrow_mut();
                        if cache.len() > 300 {
                            cache.clear();
                        }
                        let rendered = cache.entry(key).or_insert_with(|| crate::md::render(text, w.saturating_sub(9))).clone();
                        for (i, mut l) in rendered.into_iter().enumerate() {
                            let lead = if i == 0 { Span::styled(format!("{:<8}", name), lead_style) } else { Span::raw(" ".repeat(8)) };
                            l.spans.insert(0, lead);
                            body.push(l);
                        }
                        body.push(Line::raw(""));
                        continue;
                    }
                    let mut first = true;
                    for line in text.split('\n') {
                        let chars: Vec<char> = line.chars().collect();
                        let chunks: Vec<&[char]> = if chars.is_empty() { vec![&[][..]] } else { chars.chunks(width).collect() };
                        for chunk in chunks {
                            let lead = if first { Span::styled(format!("{:<8}", name), Style::default().fg(color).add_modifier(Modifier::BOLD)) } else { Span::raw(" ".repeat(8)) };
                            first = false;
                            body.push(Line::from(vec![lead, Span::raw(chunk.iter().collect::<String>())]));
                        }
                    }
                    body.push(Line::raw(""));
                }
                body.pop();
            }
        }
        let max = body.len().saturating_sub(room_left);
        let end = body.len() - scroll.min(max);
        let start = end.saturating_sub(room_left);
        out.extend(body.into_iter().skip(start).take(end - start));
        out.truncate(room);
        (out, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"hello world"), "aGVsbG8gd29ybGQ=");
    }

    #[test]
    fn selection_stays_highlighted_until_next_click_or_key() {
        let (tx, _rx) = channel();
        let mut app = App::new(vec![], HashMap::new(), vec![], tx);
        app.screen = vec![vec!["a".to_string(); 20]; 10];
        app.mouse(MouseEventKind::Down(MouseButton::Left), 2, 9);
        app.mouse(MouseEventKind::Drag(MouseButton::Left), 8, 9);
        assert!(app.held.is_none(), "still dragging");
        app.mouse(MouseEventKind::Up(MouseButton::Left), 8, 9);
        assert_eq!(app.held, Some(((2, 9), (8, 9))), "kept after release");
        assert_eq!(app.selected_text((2, 9), (8, 9)), "aaaaaaa");
        // time passing (refresh ticks) does not clear it
        app.tick();
        assert!(app.held.is_some());
        app.mouse(MouseEventKind::Down(MouseButton::Left), 3, 5);
        assert!(app.held.is_none(), "a new click clears it");
        app.held = Some(((0, 9), (3, 9)));
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert!(app.held.is_none(), "a key press clears it");
        app.held = Some(((0, 9), (3, 9)));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.held.is_none() && !app.quit, "Esc only clears the highlight");
    }

    #[test]
    fn groups_follow_the_host_or_dir_column() {
        let row = |id: &str, host: &str, cwd: &str, last| Row { id: id.into(), host: host.into(), cwd: cwd.into(), last, ..Default::default() };
        let rows = vec![row("1", "local", "/b", 4), row("2", "hpc", "/a", 3), row("3", "local", "/a", 2), row("4", "hpc", "/b", 1)];
        let mut app = App::new(rows, HashMap::new(), vec![], channel().0);
        let shown = |a: &App| a.items.iter().map(|i| match i { Item::Header(k, ..) => k.clone(), Item::Row(i) => a.rows[*i].id.clone() }).collect::<Vec<_>>().join(" ");
        app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert_eq!(shown(&app), "/b 1 4 /a 2 3", "dir by default, newest group first");
        app.header_click(8); // host column
        assert_eq!(shown(&app), "hpc 2 4 local 1 3");
        app.header_click(8); // again: flipped
        assert_eq!(shown(&app), "local 1 3 hpc 2 4");
        app.header_click(3); // age keeps the host groups
        assert_eq!(shown(&app), "local 1 3 hpc 2 4");
        app.header_click(20); // dir column
        assert_eq!(shown(&app), "/a 2 3 /b 1 4");
    }

    #[test]
    fn clicking_a_group_title_folds_it() {
        let row = |id: &str, cwd: &str, last| Row { id: id.into(), host: "local".into(), cwd: cwd.into(), last, ..Default::default() };
        let mut app = App::new(vec![row("1", "/a", 2), row("2", "/b", 1)], HashMap::new(), vec![], channel().0);
        app.list_w = 80;
        app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        let click = |a: &mut App, y| {
            a.mouse(MouseEventKind::Down(MouseButton::Left), 4, y);
            a.mouse(MouseEventKind::Up(MouseButton::Left), 4, y);
        };
        assert_eq!(app.items.len(), 4);
        click(&mut app, 2); // title of /a
        assert_eq!(app.items.len(), 3);
        click(&mut app, 3); // title of /b, which moved up
        assert_eq!(app.items.len(), 2);
        click(&mut app, 2);
        assert_eq!(app.items.len(), 3, "unfolds again");
        click(&mut app, 3); // a session row only gets selected
        assert_eq!((app.items.len(), app.sel), (3, 1));
        click(&mut app, 9); // empty space below the list
        assert_eq!(app.items.len(), 3);
    }

    #[test]
    fn word_cut_removes_last_word() {
        let mut s = String::from("swvo kp plot");
        word_cut(&mut s);
        assert_eq!(s, "swvo kp ");
        word_cut(&mut s);
        assert_eq!(s, "swvo ");
        let mut t = String::from("one");
        word_cut(&mut t);
        assert_eq!(t, "");
    }

    #[test]
    fn editing_keys() {
        let k = |c, m| KeyEvent::new(c, m);
        let mut s = String::from("abc def");
        assert!(edit(&mut s, &k(KeyCode::Backspace, KeyModifiers::NONE)));
        assert_eq!(s, "abc de");
        assert!(edit(&mut s, &k(KeyCode::Backspace, KeyModifiers::ALT)));
        assert_eq!(s, "abc ");
        assert!(edit(&mut s, &k(KeyCode::Char('x'), KeyModifiers::SHIFT)));
        assert_eq!(s, "abc x");
        assert!(edit(&mut s, &k(KeyCode::Char('u'), KeyModifiers::CONTROL)));
        assert_eq!(s, "");
        assert!(!edit(&mut s, &k(KeyCode::Left, KeyModifiers::NONE)));
    }
}
