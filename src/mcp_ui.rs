//! DevHub's own interfaces inside an AI assistant's conversation (MCP Apps, extension
//! `io.modelcontextprotocol/ui`, version 2026-01-26): the server at /mcp offers `ui://`
//! resources, one HTML page each, that the assistant's app shows in a sandboxed frame when
//! the tool tied to it answers. A page never talks to DevHub itself: its buttons call the
//! same tools through the assistant's app, with the same connection, so the rights stay
//! those of the profile that authorized it. An app without MCP Apps shows the tool's text.
//!
//! Each page is one file with nothing to load from elsewhere: `src/mcp_ui/<page>.html`, with
//! the shared style (`base.css`) and the shared script that speaks to the app (`host.js`).

use crate::{db, docker, ops, AppState};
use serde_json::{json, Value};
use std::sync::OnceLock;

/// MIME type of an MCP Apps page.
const MIME: &str = "text/html;profile=mcp-app";

struct Page {
    /// The page's name in its address, `ui://devhub/<key>-<version>.html`.
    key: &'static str,
    /// The tool whose answer it shows.
    tool: &'static str,
    title: &'static str,
    source: &'static str,
}

const PAGES: &[Page] = &[
    Page {
        key: "projects",
        tool: "show_projects",
        title: "Projets DevHub",
        source: include_str!("mcp_ui/projects.html"),
    },
    Page {
        key: "logs",
        tool: "show_logs",
        title: "Journaux DevHub",
        source: include_str!("mcp_ui/logs.html"),
    },
    Page {
        key: "server",
        tool: "show_server",
        title: "Serveur DevHub",
        source: include_str!("mcp_ui/server.html"),
    },
];

struct Built {
    uri: String,
    html: String,
}

/// The pages ready to serve, in the order of `PAGES`. The address carries a digest of the
/// content: apps keep a page by its address, and a new DevHub must not show the old one.
fn built() -> &'static [Built] {
    static BUILT: OnceLock<Vec<Built>> = OnceLock::new();
    BUILT.get_or_init(|| {
        PAGES
            .iter()
            .map(|p| {
                let html = p
                    .source
                    .replace("/*{base.css}*/", include_str!("mcp_ui/base.css"))
                    .replace("/*{host.js}*/", include_str!("mcp_ui/host.js"));
                let version = &db::sha256_hex(&html)[..10];
                Built {
                    uri: format!("ui://devhub/{}-{version}.html", p.key),
                    html,
                }
            })
            .collect()
    })
}

/// `_meta` of a tool that has a page (None: a tool of text only).
pub fn tool_meta(tool: &str) -> Option<Value> {
    let i = PAGES.iter().position(|p| p.tool == tool)?;
    Some(json!({ "ui": { "resourceUri": built()[i].uri, "visibility": ["model", "app"] } }))
}

/// Answer to `resources/list`.
pub fn list() -> Value {
    json!({ "resources": PAGES.iter().zip(built()).map(|(p, b)| json!({
        "uri": b.uri, "name": p.key, "title": p.title, "mimeType": MIME,
    })).collect::<Vec<_>>() })
}

/// Answer to `resources/read`. A page of an older version (a conversation opened again after
/// an update) gets today's page.
pub fn read(uri: &str) -> Option<Value> {
    let name = uri.strip_prefix("ui://devhub/")?.strip_suffix(".html")?;
    let key = name.rsplit_once('-').map_or(name, |(k, _)| k);
    let i = PAGES.iter().position(|p| p.key == key)?;
    Some(json!({ "contents": [{
        "uri": uri, "mimeType": MIME, "text": built()[i].html,
        // Nothing from any other site; the page draws its own border.
        "_meta": { "ui": { "csp": {}, "prefersBorder": false } },
    }] }))
}

/// A tool's answer: `text` for the assistant, `data` for the page.
pub fn answer(text: String, data: Value) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "structuredContent": data, "isError": false })
}

// --- The projects card ---

/// What the card says of one container.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Health {
    Running,
    Stopped,
    /// Ended on its own with an error, out of memory, or never built.
    Failed,
    /// Being built or restarting.
    Busy,
}

/// `state` as given by `ops::shown_state`. A container stopped by hand often ends with 137 or
/// 143 (SIGKILL, SIGTERM) or 130 (Ctrl+C): that is a stop, not an error.
fn health(state: &str, exit_code: Option<i64>, oom: bool) -> Health {
    match state {
        "running" => Health::Running,
        // Docker starts it again and again because it keeps ending with an error.
        "restarting" if oom || !matches!(exit_code, None | Some(0)) => Health::Failed,
        "absent" | "restarting" => Health::Busy,
        "failed" | "dead" => Health::Failed,
        "exited" if oom || !matches!(exit_code, None | Some(0 | 130 | 137 | 143)) => Health::Failed,
        _ => Health::Stopped,
    }
}

/// A project from the health of its containers: an error first, then work in progress.
fn overall(all: &[Health]) -> &'static str {
    let any = |h| all.contains(&h);
    if any(Health::Failed) {
        "error"
    } else if any(Health::Busy) {
        "busy"
    } else if !any(Health::Running) {
        "stopped"
    } else if any(Health::Stopped) {
        "partial"
    } else {
        "running"
    }
}

/// The projects `who` sees, those that need attention first.
pub async fn projects(st: &AppState, who: &db::Profile) -> Result<Value, String> {
    let (all, stacks) = {
        let c = st.db.lock().unwrap();
        (
            db::list_projects(&c).map_err(|e| e.to_string())?,
            db::list_stacks(&c),
        )
    };
    let seen: Vec<db::Project> = all.into_iter().filter(|p| who.sees(&p.name)).collect();
    let details =
        futures_util::future::join_all(seen.iter().map(|p| docker::detail(&st.docker, &p.name)))
            .await;
    let stats = st.stats.lock().unwrap().clone();
    // (health, CPU in % of a core, memory in MB) of each container.
    let facts: Vec<(Health, f64, u64)> = seen
        .iter()
        .zip(&details)
        .map(|(p, d)| {
            let state = ops::shown_state(st, &p.name, &d.state);
            let s = stats
                .get(&p.name)
                .filter(|_| state == "running")
                .cloned()
                .unwrap_or_default();
            (
                health(&state, d.exit_code, d.oom_killed),
                s.cpu_pct,
                s.mem_used / 1_048_576,
            )
        })
        .collect();
    let item = |name: &str, title: &str, of: &[usize]| {
        let h: Vec<Health> = of.iter().map(|i| facts[*i].0).collect();
        let failed = of.iter().find(|i| facts[**i].0 == Health::Failed);
        json!({
            "name": name, "title": title, "state": overall(&h),
            "containers": of.len(),
            "running": h.iter().filter(|x| **x == Health::Running).count(),
            // The container to read when something is wrong.
            "failed": failed.map(|i| seen[*i].name.clone()),
            "cpu": (of.iter().map(|i| facts[*i].1).sum::<f64>() * 10.0).round() / 10.0,
            "memory_mb": of.iter().map(|i| facts[*i].2).sum::<u64>(),
            // Docker keeps starting it again: it can be stopped, not started.
            "looping": of.iter().any(|i| details[*i].state == "restarting"),
            "manage": who.manages(name),
        })
    };
    let mut out = Vec::new();
    for s in &stacks {
        let of: Vec<usize> = (0..seen.len())
            .filter(|i| seen[*i].stack.as_deref() == Some(s.name.as_str()))
            .collect();
        if !of.is_empty() {
            out.push(item(&s.name, s.label(), &of));
        }
    }
    for (i, p) in seen.iter().enumerate().filter(|(_, p)| p.stack.is_none()) {
        out.push(item(&p.name, p.label(), &[i]));
    }
    out.sort_by_key(|v| {
        let rank = match v["state"].as_str() {
            Some("error") => 0,
            Some("partial") => 1,
            Some("busy") => 2,
            Some("running") => 3,
            _ => 4,
        };
        (rank, v["title"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(json!({ "projects": out }))
}

// --- The server card ---

/// What the server uses now, as the panel shows it to every profile, and how much of its
/// memory each project `who` sees takes, the largest first.
pub async fn server(st: &AppState, who: &db::Profile) -> Result<Value, String> {
    let all = projects(st, who).await?;
    let mut shares: Vec<(String, u64, f64)> = all["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["running"].as_u64() > Some(0))
        .map(|p| {
            (
                p["title"].as_str().unwrap_or("").to_string(),
                p["memory_mb"].as_u64().unwrap_or(0),
                p["cpu"].as_f64().unwrap_or(0.0),
            )
        })
        .collect();
    shares.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let h = st.host.lock().unwrap().clone();
    let gb = |b: u64| (b as f64 / 1_073_741_824.0 * 10.0).round() / 10.0;
    Ok(json!({
        "cpu": h.cpu_pct.round(), "cores": h.ncpu,
        "memory_mb": h.mem_used_mb, "memory_total_mb": h.mem_total_mb,
        "disk_gb": gb(h.disk_used), "disk_total_gb": gb(h.disk_total),
        "uptime_secs": h.uptime_secs,
        "projects": shares.iter().map(|(t, m, c)| json!({ "title": t, "memory_mb": m, "cpu": c })).collect::<Vec<_>>(),
    }))
}

// --- The logs card ---

/// Lines the page gets at most, and characters in all: an app keeps a very long answer away
/// from the page (about 150,000 characters in Claude).
const LINES: usize = 300;
const CHARS: usize = 60_000;
const LINE: usize = 600;

/// Without the colour codes and other control characters a terminal would read.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.next_if_eq(&'[').is_some() {
                // CSI: up to its final letter.
                while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
            }
        } else if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// Docker's log (each line starts with its date) → `[seconds since 1970 or null, text]`, the
/// last ones, oldest first.
fn log_lines(raw: &str) -> Vec<Value> {
    let mut left = CHARS;
    let mut out: Vec<Value> = Vec::new();
    for l in raw.lines().rev() {
        let (at, rest) = match l.split_once(' ') {
            Some((d, rest)) if d.ends_with('Z') => match crate::timefmt::parse_rfc3339(d) {
                Some(t) => (Some(t), rest),
                None => (None, l),
            },
            _ => (None, l),
        };
        let mut t = plain(rest);
        if t.trim().is_empty() {
            continue;
        }
        if t.chars().count() > LINE {
            t = t.chars().take(LINE).collect::<String>() + "…";
        }
        let n = t.chars().count();
        if out.len() == LINES || n > left {
            break;
        }
        left -= n;
        out.push(json!([at, t]));
    }
    out.reverse();
    out
}

/// The logs of `name`: a container, or a project of several (the container in error, else its
/// entry). Gives the page's data and the text for the assistant.
pub async fn logs(st: &AppState, who: &db::Profile, name: &str) -> Result<(String, Value), String> {
    let (stack, members) = {
        let c = st.db.lock().unwrap();
        let p = db::get_project(&c, name).ok().flatten();
        // A container may have its project's name: the container itself then.
        let s = match &p {
            Some(p) => p.stack.clone(),
            None => Some(name.to_string()),
        };
        let stack = s.and_then(|s| db::get_stack(&c, &s));
        let members: Vec<db::Project> = match (&stack, p) {
            (Some(s), _) => db::stack_members(&c, &s.name),
            (None, p) => p.into_iter().collect(),
        };
        (stack, members)
    };
    let entry = stack.as_ref().and_then(|s| db::stack_entry(s, &members));
    let members: Vec<db::Project> = members.into_iter().filter(|m| who.sees(&m.name)).collect();
    let details =
        futures_util::future::join_all(members.iter().map(|p| docker::detail(&st.docker, &p.name)))
            .await;
    let healths: Vec<Health> = members
        .iter()
        .zip(&details)
        .map(|(p, d)| {
            health(
                &ops::shown_state(st, &p.name, &d.state),
                d.exit_code,
                d.oom_killed,
            )
        })
        .collect();
    let at = |f: &dyn Fn(usize) -> bool| (0..members.len()).find(|i| f(*i));
    let i = at(&|i| members[i].name == name)
        .or_else(|| at(&|i| healths[i] == Health::Failed))
        .or_else(|| at(&|i| entry.as_ref().is_some_and(|e| e.name == members[i].name)))
        .or_else(|| at(&|_| true))
        .ok_or_else(|| format!("projet introuvable : {name}"))?;
    let (p, d) = (&members[i], &details[i]);
    let raw = docker::logs(&st.docker, &p.name, LINES).await;
    let title = match &stack {
        Some(s) => format!("{} / {}", s.label(), p.short_label()),
        None => p.label().to_string(),
    };
    let stopped = !matches!(healths[i], Health::Running | Health::Busy);
    let data = json!({
        "name": p.name, "title": title, "state": overall(&healths[i..=i]),
        "stopped_at": d.finished_at.filter(|_| stopped),
        "exit_code": d.exit_code.filter(|_| healths[i] == Health::Failed),
        "out_of_memory": d.oom_killed && stopped,
        // The other containers of its project, to go from one to the other.
        "containers": if members.len() > 1 {
            members.iter().zip(&healths).map(|(m, h)| json!({ "name": m.name, "title": m.short_label(), "state": overall(&[*h]) })).collect()
        } else {
            Vec::new()
        },
        "lines": log_lines(&raw),
    });
    // The assistant reads less than the page shows; the tool `logs` gives it more.
    let kept: Vec<&str> = raw.lines().collect();
    let text = format!(
        "{} ({}), 60 dernières lignes :\n{}",
        title,
        p.name,
        plain_lines(&kept[kept.len().saturating_sub(60)..])
    );
    Ok((text, data))
}

fn plain_lines(l: &[&str]) -> String {
    l.iter().map(|l| plain(l)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_by_hand_is_not_an_error() {
        for code in [None, Some(0), Some(130), Some(137), Some(143)] {
            assert_eq!(health("exited", code, false), Health::Stopped, "{code:?}");
        }
        assert_eq!(health("exited", Some(1), false), Health::Failed);
        assert_eq!(health("exited", Some(137), true), Health::Failed);
        assert_eq!(health("restarting", Some(1), false), Health::Failed);
        assert_eq!(health("restarting", Some(0), false), Health::Busy);
        assert_eq!(health("failed", None, false), Health::Failed);
        assert_eq!(health("absent", None, false), Health::Busy);
        assert_eq!(health("missing", None, false), Health::Stopped);
    }

    #[test]
    fn a_project_shows_what_needs_attention() {
        use Health::*;
        assert_eq!(overall(&[Running, Running]), "running");
        assert_eq!(overall(&[Running, Stopped]), "partial");
        assert_eq!(overall(&[Running, Failed, Busy]), "error");
        assert_eq!(overall(&[Running, Busy]), "busy");
        assert_eq!(overall(&[Stopped]), "stopped");
    }

    #[test]
    fn log_lines_are_dated_plain_and_bounded() {
        let raw = "2026-12-29T14:02:07.123456789Z \u{1b}[31mERROR\u{1b}[0m refusé\r\n2026-12-29T14:02:08.1Z \n  suite sans date\n";
        assert_eq!(
            log_lines(raw),
            [
                json!([
                    crate::timefmt::parse_rfc3339("2026-12-29T14:02:07Z"),
                    "ERROR refusé"
                ]),
                json!([null, "  suite sans date"])
            ]
        );
        let many = (0..1000)
            .map(|i| format!("ligne {i}\n"))
            .collect::<String>();
        let l = log_lines(&many);
        assert_eq!(l.len(), LINES);
        assert_eq!(l.last().unwrap()[1], "ligne 999");
        let long = format!("{}\n", "é".repeat(5000)).repeat(LINES);
        let total: usize = log_lines(&long)
            .iter()
            .map(|l| l[1].as_str().unwrap().chars().count())
            .sum();
        assert!(total <= CHARS);
    }

    #[test]
    fn every_page_is_whole_and_tied_to_its_tool() {
        for (p, b) in PAGES.iter().zip(built()) {
            assert!(
                !b.html.contains("/*{"),
                "{}: a shared file is missing",
                p.key
            );
            // The app's frame loads nothing from outside: such a link would stay blank.
            for bad in ["src=\"http", "href=\"http", "url(http", "@import"] {
                assert!(!b.html.contains(bad), "{}: {bad}", p.key);
            }
            assert_eq!(tool_meta(p.tool).unwrap()["ui"]["resourceUri"], b.uri);
            let r = read(&b.uri).unwrap();
            assert_eq!(r["contents"][0]["mimeType"], MIME);
            assert_eq!(r["contents"][0]["uri"], b.uri);
            // A conversation from before an update still finds its page.
            let old = format!("ui://devhub/{}-0000000000.html", p.key);
            assert_eq!(read(&old).unwrap()["contents"][0]["text"], b.html);
        }
        assert!(read("ui://devhub/nothing-00.html").is_none());
        assert!(read("file:///etc/passwd").is_none());
        assert!(tool_meta("list_projects").is_none());
    }
}
