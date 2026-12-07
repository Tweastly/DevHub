//! Live data over Server-Sent Events: project stats for the dashboard and project pages,
//! and container logs as they are written.

use crate::{auth, db, docker, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use bollard::query_parameters::LogsOptions;
use futures_util::{stream, Stream, StreamExt};
use serde_json::json;
use std::convert::Infallible;
use std::time::Duration;

const STATS_EVERY: Duration = Duration::from_secs(2);

async fn snapshot(st: &AppState, who: &db::Profile) -> String {
    let mut projects = db::list_projects(&st.db.lock().unwrap()).unwrap_or_default();
    projects.retain(|p| who.sees(&p.name));
    let statuses =
        futures_util::future::join_all(projects.iter().map(|p| crate::current_status(st, &p.name)))
            .await;
    let def_cpu = st.default_cpus();
    let map: serde_json::Map<String, serde_json::Value> = projects
        .iter()
        .zip(statuses)
        .map(|(p, s)| {
            (
                p.name.clone(),
                json!({
                    "state": crate::ops::shown_state(st, &p.name, &s.state),
                    "build": crate::ops::build_text(st, &p.name),
                    "cpu": (s.cpu_pct * 10.0).round() / 10.0,
                    "cpu_max": p.cpus.unwrap_or(def_cpu) * 100.0,
                    "mem": s.mem_used / 1_048_576,
                    "mem_max": s.mem_limit / 1_048_576,
                }),
            )
        })
        .collect();
    let mut map = map;
    // Projects of several containers ("stack:<name>"): their containers added up, against
    // the limits they were given.
    let def_mb = st.default_mb();
    let mut stacks: std::collections::BTreeMap<&str, (bool, f64, f64, u64, i64)> =
        Default::default();
    for p in &projects {
        let Some(s) = p.stack.as_deref().filter(|s| who.sees(s)) else {
            continue;
        };
        let Some(v) = map.get(&p.name) else { continue };
        let e = stacks.entry(s).or_default();
        e.0 |= v["state"] == "running";
        e.1 += v["cpu"].as_f64().unwrap_or(0.0);
        e.2 += p.cpus.unwrap_or(def_cpu) * 100.0;
        e.3 += v["mem"].as_u64().unwrap_or(0);
        e.4 += p.memory_mb.unwrap_or(def_mb);
    }
    for (s, (running, cpu, cpu_max, mem, mem_max)) in stacks {
        map.insert(
            format!("stack:{s}"),
            json!({
                "state": if running { "running" } else { "exited" },
                "cpu": (cpu * 10.0).round() / 10.0,
                "cpu_max": cpu_max,
                "mem": mem,
                "mem_max": mem_max,
            }),
        );
    }
    if who.admin {
        // What the update badge shows: the pages fetch it again when this changes.
        let u = st.update.lock().unwrap().clone();
        let last = db::deploys(&st.db.lock().unwrap(), 1).into_iter().next();
        // While it installs, also every 2 %: the badge's ring follows the progress.
        let step = if u.running {
            (crate::updater::progress(st, &u).pct / 2.0).floor() as i64
        } else {
            0
        };
        let key = format!(
            "{}|{step}|{}|{}|{}",
            u.running,
            u.pending.len(),
            u.target.unwrap_or_default(),
            last.map(|d| format!(
                "{}:{:?}:{}",
                d.id,
                d.ok,
                d.finished_at.is_some_and(|f| db::now() - f < 120)
            ))
            .unwrap_or_default()
        );
        map.insert(
            "_update".into(),
            json!({ "key": key, "n": u.pending.len() }),
        );
    }
    // The server's other containers ("@name"), for the projects list: their state now
    // (one listing), CPU and RAM from the collector. Administrators see them all, the others
    // those followed in their projects.
    let followed = db::followed(&st.db.lock().unwrap());
    if who.admin || followed.iter().any(|(_, p)| who.sees(p)) {
        let ncpu = st.host.lock().unwrap().ncpu.max(1) as f64;
        let host_mem = st.host.lock().unwrap().mem_total_mb.max(0) as u64;
        let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name)
            .collect();
        let others = docker::others(&st.docker, &names, st.cfg.self_container.as_deref()).await;
        let cache = st.stats.lock().unwrap().clone();
        let shown = |o: &docker::Other| {
            who.admin || followed.iter().any(|(c, p)| *c == o.name && who.sees(p))
        };
        for o in others.into_iter().filter(|o| shown(o)) {
            let k = docker::other_key(&o.name);
            let s = if o.state == "running" {
                cache.get(&k).cloned().unwrap_or_default()
            } else {
                docker::Status::default()
            };
            let limit = s.mem_limit / 1_048_576;
            map.insert(k, json!({
                "state": o.state,
                "cpu": (s.cpu_pct * 10.0).round() / 10.0,
                "cpu_max": ncpu * 100.0,
                "mem": s.mem_used / 1_048_576,
                "mem_max": if limit == 0 || (host_mem > 0 && limit > host_mem) { host_mem } else { limit },
            }));
        }
    }
    if who.admin {
        if let Some(s) = st.stats.lock().unwrap().get(crate::SELF_STATS) {
            let (_, cpus) = st.devhub_limits();
            map.insert(
                crate::SELF_STATS.into(),
                json!({
                    "state": s.state,
                    "cpu": (s.cpu_pct * 10.0).round() / 10.0,
                    "cpu_max": cpus.unwrap_or(st.host.lock().unwrap().ncpu as f64) * 100.0,
                    "mem": s.mem_used / 1_048_576,
                    "mem_max": s.mem_limit / 1_048_576,
                }),
            );
        }
    }
    if who.admin {
        // The Minecraft gate (Ressources): its share of DevHub, and the Bedrock gate's process.
        let u = crate::portguard::usage::now();
        let cores = st.host.lock().unwrap().ncpu.max(1) as f64 * 100.0;
        map.insert("_gate_java".into(), u.java.live(cores));
        map.insert("_gate_bedrock".into(), u.bedrock.live(cores));
    }
    let h = st.host.lock().unwrap().clone();
    map.insert(
        "_host".into(),
        json!({
            "state": "running",
            "cpu": (h.cpu_pct * 10.0).round() / 10.0,
            "cpu_max": 100.0,
            "mem": h.mem_used_mb,
            "mem_max": h.mem_total_mb,
            "mem_gb": (h.mem_used_mb as f64 / 102.4).round() / 10.0,
            "disk": (h.disk_pct() * 10.0).round() / 10.0,
        }),
    );
    serde_json::Value::Object(map).to_string()
}

/// One event right away, then one every STATS_EVERY until the browser disconnects.
pub async fn stats(State(st): State<AppState>, jar: CookieJar) -> Response {
    let Some(who) = auth::current_profile(&st, &jar) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let s = stream::unfold((st, who, true), |(st, who, first)| async move {
        if !first {
            tokio::time::sleep(STATS_EVERY).await;
        }
        let ev = Event::default()
            .event("stats")
            .data(snapshot(&st, &who).await);
        Some((Ok::<_, Infallible>(ev), (st, who, false)))
    });
    Sse::new(s).keep_alive(KeepAlive::default()).into_response()
}

/// Every page of the panel listens here: DevHub says a few seconds before it restarts (an
/// update, new settings), so the pages show their waiting page while it still answers, not
/// once it is gone. One event right away (which DevHub answers, and a restart already
/// announced), then one at each announcement.
pub async fn events(State(st): State<AppState>, jar: CookieJar) -> Response {
    if auth::current_profile(&st, &jar).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let rx = crate::updater::restart_watch();
    let s = stream::unfold((rx, true), |(mut rx, first)| async move {
        if !first && rx.changed().await.is_err() {
            return None;
        }
        let why = crate::updater::restart_pending();
        rx.mark_unchanged();
        let ev = Event::default().event("restart").data(
            json!({ "boot": crate::updater::boot_id(), "restart": why.map(|w| w.key()) })
                .to_string(),
        );
        Some((Ok::<_, Infallible>(ev), (rx, false)))
    });
    Sse::new(s).keep_alive(KeepAlive::default()).into_response()
}

/// Follows the container's logs from now on; the page already rendered the backlog.
pub async fn logs(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = auth::require_project(&st, &jar, &name, auth::Need::See) {
        return r;
    }
    if db::get_project(&st.db.lock().unwrap(), &name)
        .ok()
        .flatten()
        .is_none()
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    Sse::new(follow(st, docker::container_name(&name)))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Same, for one of the server's other containers (administrators, or the project it is
/// followed in).
pub async fn container_logs(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
) -> Response {
    let Some(who) = auth::current_profile(&st, &jar) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let project = db::followed_in(&st.db.lock().unwrap(), &name);
    if !crate::followed::allowed(&who, project.as_deref(), auth::Need::See) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.name)
        .collect();
    let Some(o) = docker::other(&st.docker, &names, st.cfg.self_container.as_deref(), &name).await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    Sse::new(follow(st, o.id))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// `container`: its name or id.
fn follow(st: AppState, container: String) -> impl Stream<Item = Result<Event, Infallible>> {
    let opts = LogsOptions {
        follow: true,
        stdout: true,
        stderr: true,
        timestamps: true,
        since: i32::try_from(db::now()).unwrap_or(i32::MAX),
        ..Default::default()
    };
    st.docker
        .logs(&container, Some(opts))
        .take_while(|r| futures_util::future::ready(r.is_ok()))
        .filter_map(|r| async move {
            r.ok()
                .map(|l| Ok(Event::default().event("log").data(l.to_string())))
        })
}
