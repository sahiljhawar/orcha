mod completion;
mod md;
mod remote;
mod rexio;
mod scan;
mod search;
mod types;
mod ui;
mod util;

use remote::*;
use types::*;

/// The Linux x86_64 build, embedded by build.sh, that `orcha deploy` installs on hosts.
pub static LINUX_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/linux.bin"));

const HELP: &str = "orcha: one terminal list of every Claude Code session, on every Rex host

  orcha                      open the picker
  orcha ls [-n N] [--host H] [--live] [--refresh] [--json]
  orcha find TEXT            search titles, prompts and directories
  orcha grep TEXT            search inside conversations on every host
  orcha preview ID           last messages, cost and tokens of a session
  orcha open ID              open (or focus) a session in Rex
  orcha last                 open the most recent session on any host
  orcha here                 open the most recent session in this directory (also: orcha -c)
  orcha deploy [HOST...]     install this binary on your Rex hosts
  orcha completion SHELL     print a completion script (bash, zsh or fish)

ID is any unique prefix of the session id.";

fn mark(r: &Row) -> char {
    if !r.live {
        ' '
    } else if r.waiting {
        '◆'
    } else if r.status == "busy" {
        '●'
    } else {
        '○'
    }
}

fn print_row(r: &Row) {
    println!("{} {}  {:<4} {:<7} {:<28} {}", &r.id[..8.min(r.id.len())], mark(r), ago(r.last), trunc(&r.host, 7), short_cwd(&r.cwd), if r.title.is_empty() { "(untitled)" } else { &r.title });
}

/// One row of the Rex quick switcher, in the shape `rex.ui.pick` takes.
fn switcher_item(r: &Row) -> serde_json::Value {
    let state = if r.waiting { "waiting for you" } else if r.live { "running" } else { "" };
    let icon = if r.pin { "star" } else if r.live { "terminal" } else if r.host != "local" { "server" } else { "clock" };
    serde_json::json!({
        "id": r.id,
        "title": if r.title.is_empty() { "(untitled)" } else { &r.title },
        "subtitle": format!("{}  {}  {}", r.host, short_cwd(&r.cwd), ago(r.last)),
        "detail": state,
        "icon": icon,
    })
}

fn pick<'a>(rows: &'a [Row], prefix: &str) -> Option<&'a Row> {
    let m: Vec<&Row> = rows.iter().filter(|r| r.id.starts_with(prefix)).collect();
    if m.len() != 1 {
        eprintln!("{} sessions match {:?}", m.len(), prefix);
        return None;
    }
    Some(m[0])
}

fn word_match(r: &Row, q: &str) -> bool {
    let hay = format!("{} {} {} {} {}", r.title, r.prompt, r.cwd, r.host, r.id).to_lowercase();
    q.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("");

    // Commands run on remote hosts by the TUI machine, JSON on stdout.
    match cmd {
        "x-scan" => return println!("{}", serde_json::to_string(&scan::scan_here()).unwrap()),
        "x-version" => return println!("orcha {} {}-{}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH),
        "x-search" if args.len() > 1 => return println!("{}", serde_json::to_string(&search::search_here(&args[1])).unwrap()),
        "x-preview" if args.len() > 1 => {
            let q = args.get(2).map(|s| s.as_str()).unwrap_or("");
            return println!("{}", serde_json::to_string(&search::preview_here(&args[1], q)).unwrap());
        }
        "x-title" if args.len() > 2 => {
            let r = match search::set_title_here(&args[1], &args[2]) {
                Ok(()) => serde_json::json!({"ok": true}),
                Err(e) => serde_json::json!({"error": e}),
            };
            return println!("{}", r);
        }
        "help" | "-h" | "--help" => return println!("{}", HELP),
        "completion" => {
            let sh = args.get(1).map(|s| s.as_str()).unwrap_or("");
            return match completion::script(sh) {
                Some(s) => print!("{}", s),
                None => {
                    eprintln!("usage: orcha completion <{}>", completion::SHELLS.replace(", ", "|"));
                    std::process::exit(2);
                }
            };
        }
        _ => {}
    }

    let flag = |f: &str| args.iter().any(|a| a == f);
    let val = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let n: usize = val("-n").and_then(|v| v.parse().ok()).unwrap_or(30);
    let mut rest: Vec<String> = Vec::new();
    let mut skip = false;
    for (i, a) in args.iter().enumerate() {
        if skip {
            skip = false;
            continue;
        }
        if a == "--host" || a == "-n" {
            skip = true;
            continue;
        }
        if i > 0 && !a.starts_with('-') {
            rest.push(a.clone());
        }
    }
    let hosts = rex_hosts();

    match cmd {
        "" => {
            let (rows, notes) = all_rows(false, &hosts);
            if let Err(e) = ui::run(rows, notes, hosts) {
                eprintln!("orcha: {}", e);
            }
        }
        "deploy" => deploy(&hosts, &rest),
        "ls" | "find" | "grep" => {
            let (mut rows, notes) = all_rows(flag("--refresh"), &hosts);
            let mut failed = Vec::new();
            if cmd == "grep" {
                let (ids, f) = search_all(&rest.join(" "), &hosts);
                rows.retain(|r| ids.contains(&r.id));
                failed = f;
            }
            if let Some(h) = val("--host") {
                rows.retain(|r| r.host == h);
            }
            if flag("--live") {
                rexio::detect_waiting(&mut rows);
                rows.retain(|r| r.live);
            }
            if cmd == "find" {
                let q = rest.join(" ");
                rows.retain(|r| word_match(r, &q));
            }
            if flag("--json") {
                // For the Rex quick switcher: waiting first looks at local panes only,
                // since remote ones are too slow for a list that opens on a key press.
                rows.sort_by_key(|r| !(r.live && r.host == "local"));
                let k = rows.iter().take_while(|r| r.live && r.host == "local").count();
                rexio::detect_waiting(&mut rows[..k]);
                rows.sort_by_key(|r| (!r.pin, !r.waiting, !r.live, std::cmp::Reverse(r.last)));
                let out: Vec<_> = rows.iter().take(n).map(switcher_item).collect();
                println!("{}", serde_json::Value::Array(out));
            } else {
                rows.iter().take(n).for_each(print_row);
            }
            for (k, v) in &notes {
                if !v.error.is_empty() {
                    eprintln!("note: {} unreachable ({}), showing cache", k, v.error);
                }
            }
            if !failed.is_empty() {
                eprintln!("note: could not search {}", failed.join(", "));
            }
        }
        "preview" if !rest.is_empty() => {
            let (rows, _) = all_rows(false, &hosts);
            if let Some(r) = pick(&rows, &rest[0]) {
                let p = get_preview(r, "");
                match p.error {
                    Some(e) => println!("{}", e),
                    None => {
                        println!("{}  {}{}", r.host, r.cwd, if p.branch.is_empty() { String::new() } else { format!("   branch {}", p.branch) });
                        println!("{} prompts   cost {}   tokens {} in / {} out", p.turns, p.cost.map(|c| format!("${:.2}", c)).unwrap_or("-".into()), p.tin.map(|n| n.to_string()).unwrap_or("-".into()), p.tout.map(|n| n.to_string()).unwrap_or("-".into()));
                        for (role, t) in p.msgs {
                            println!("{:<7} {}", format!("{}:", role), trunc(&t, 200));
                        }
                    }
                }
            }
        }
        "open" if !rest.is_empty() => {
            let (rows, _) = all_rows(false, &hosts);
            if let Some(r) = pick(&rows, &rest[0]) {
                println!("{}", rexio::open_session(r, flag("--force")));
            }
        }
        "last" | "here" | "-c" => {
            let (rows, _) = all_rows(true, &hosts);
            let here = std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let r = rows.iter().filter(|r| cmd == "last" || r.cwd == here).max_by_key(|r| r.last);
            match r {
                Some(r) => {
                    print_row(r);
                    println!("{}", rexio::open_session(r, false));
                }
                None => eprintln!("no session found{}", if cmd == "last" { "" } else { " in this directory" }),
            }
        }
        _ => println!("{}", HELP),
    }
}
