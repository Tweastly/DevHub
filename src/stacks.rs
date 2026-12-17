//! Projects of several containers (`db::Stack`): making one from existing containers
//! (« Regrouper »), taking it apart, actions on all its containers, its ceilings.
//! Shared by the web panel and the admin MCP server, like `ops`.

use crate::{db, docker, ops, AppState};
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

fn internal(e: anyhow::Error) -> String {
    format!("{e:#}")
}

pub fn load(st: &AppState, name: &str) -> R<(db::Stack, Vec<db::Project>)> {
    let c = st.db.lock().unwrap();
    let s = db::get_stack(&c, name).ok_or_else(|| format!("projet introuvable : {name}"))?;
    let members = db::stack_members(&c, name);
    Ok((s, members))
}

/// The limit a container gets: its own, else the server-wide default.
fn mem_of(st: &AppState, p: &db::Project) -> i64 {
    p.memory_mb.unwrap_or_else(|| st.default_mb())
}
fn cpus_of(st: &AppState, p: &db::Project) -> f64 {
    p.cpus.unwrap_or_else(|| st.default_cpus())
}

/// The limits of the project's containers, added up: (RAM in MB, CPUs).
pub fn allotted(st: &AppState, members: &[db::Project]) -> (i64, f64) {
    (
        members.iter().map(|m| mem_of(st, m)).sum(),
        members.iter().map(|m| cpus_of(st, m)).sum(),
    )
}

/// May `container` (new, or one of its containers) get these limits (None = the default)
/// without the project's containers adding up above its ceilings?
pub fn check_caps(
    st: &AppState,
    stack: &str,
    container: &str,
    memory_mb: Option<i64>,
    cpus: Option<f64>,
) -> R<()> {
    let (s, members) = load(st, stack)?;
    let others: Vec<db::Project> = members
        .into_iter()
        .filter(|m| m.name != container)
        .collect();
    let (mem, cpu) = allotted(st, &others);
    let mem = mem + memory_mb.unwrap_or_else(|| st.default_mb());
    let cpu = cpu + cpus.unwrap_or_else(|| st.default_cpus());
    if let Some(cap) = s.memory_mb.filter(|cap| mem > *cap) {
        return Err(format!("plafond du projet {stack} dépassé : {mem} Mo de RAM pour {cap} Mo. Baisse la limite d'un conteneur ou relève le plafond."));
    }
    if let Some(cap) = s.cpus.filter(|cap| cpu > *cap + 1e-9) {
        return Err(format!("plafond du projet {stack} dépassé : {cpu} vCPU pour {cap}. Baisse la limite d'un conteneur ou relève le plafond."));
    }
    Ok(())
}

/// A project's ceilings: RAM in MB, CPUs (None = no ceiling).
pub type Caps = (Option<i64>, Option<f64>);

/// The ceilings just high enough for the project's containers to add up to `need`
/// (RAM in MB, CPUs): a ceiling already high enough, or none, stays as it is. Refused past
/// what the server has (`host`: RAM in MB, CPUs; 0 = unknown).
pub fn raised(cap: Caps, need: (i64, f64), host: (i64, i64)) -> R<Caps> {
    // In tenths of a CPU, rounded up: 0.1 + 0.2 asks for 0.3, not 0.30000000000000004.
    let need_cpu = ((need.1 * 10.0) - 1e-6).ceil() / 10.0;
    let mem_up = cap.0.is_some_and(|c| need.0 > c);
    let cpu_up = cap.1.is_some_and(|c| need.1 > c + 1e-9);
    // Only a ceiling that moves is checked against the server: one set higher before stays.
    if mem_up && host.0 > 0 && need.0 > host.0 {
        return Err(format!("le serveur n'a que {} Mo de RAM : il en faudrait {} au projet. Baisse la limite d'un conteneur.", host.0, need.0));
    }
    if cpu_up && host.1 > 0 && need_cpu > host.1 as f64 + 1e-9 {
        return Err(format!("le serveur n'a que {} vCPU : il en faudrait {need_cpu} au projet. Baisse la limite d'un conteneur.", host.1));
    }
    Ok((
        if mem_up { Some(need.0) } else { cap.0 },
        if cpu_up { Some(need_cpu) } else { cap.1 },
    ))
}

/// Raises the project's ceilings just enough for `container` (new, or one of its
/// containers) to get these limits (None = the default). Returns the ceilings before (to
/// put them back if what needed the room fails) and after, or None when they were enough.
pub fn raise_caps(
    st: &AppState,
    stack: &str,
    container: &str,
    memory_mb: Option<i64>,
    cpus: Option<f64>,
    actor: &str,
) -> R<Option<(Caps, Caps)>> {
    let (s, members) = load(st, stack)?;
    let others: Vec<db::Project> = members
        .into_iter()
        .filter(|m| m.name != container)
        .collect();
    let (mem, cpu) = allotted(st, &others);
    let need = (
        mem + memory_mb.unwrap_or_else(|| st.default_mb()),
        cpu + cpus.unwrap_or_else(|| st.default_cpus()),
    );
    raise_to(st, &s, need, actor)
}

/// Raises the project's ceilings just enough for its containers to add up to `need` (RAM in
/// MB, CPUs), within the server. Returns the ceilings before and after, or None when they
/// were enough.
fn raise_to(
    st: &AppState,
    s: &db::Stack,
    need: (i64, f64),
    actor: &str,
) -> R<Option<(Caps, Caps)>> {
    let host = {
        let h = st.host.lock().unwrap();
        (h.mem_total_mb, h.ncpu)
    };
    let before = (s.memory_mb, s.cpus);
    let after = raised(before, need, host)?;
    if after == before {
        return Ok(None);
    }
    set_caps(st, &s.name, after.0, after.1, actor)?;
    Ok(Some((before, after)))
}

/// Makes a project of several containers from existing containers (projects of one container,
/// a stack imported from a docker-compose.yml before projects held several). Nothing is
/// recreated: each container joins the project's network live, under its short name.
/// `input` is its free name (« La Boutique »): its identifier is made from it, free among the
/// projects (one of the chosen containers may give it its own).
pub async fn regroup(st: &AppState, input: &str, members: &[String], actor: &str) -> R<db::Stack> {
    let (name, title) = {
        let c = st.db.lock().unwrap();
        ops::ident_for(input, "projet", 32, |id| {
            ops::valid_name(id).is_err()
                || db::get_stack(&c, id).is_some()
                || (db::get_project(&c, id).ok().flatten().is_some()
                    && !members.iter().any(|m| m == id))
        })?
    };
    let name = name.as_str();
    if members.is_empty() {
        return Err("choisis au moins un conteneur".into());
    }
    let mut chosen: Vec<db::Project> = Vec::new();
    for m in members {
        let p = ops::load(st, m)?;
        if let Some(s) = &p.stack {
            return Err(format!("{m} est déjà dans le projet {s}"));
        }
        if !chosen.iter().any(|c| c.name == p.name) {
            chosen.push(p);
        }
    }
    {
        let c = st.db.lock().unwrap();
        if db::get_stack(&c, name).is_some() {
            return Err(format!("le projet {name} existe déjà"));
        }
        // A container may give its name to the project it joins, no other one.
        if db::get_project(&c, name).ok().flatten().is_some()
            && !chosen.iter().any(|p| p.name == name)
        {
            return Err(format!("le projet {name} existe déjà"));
        }
    }
    let stack = db::Stack {
        name: name.to_string(),
        description: chosen
            .iter()
            .map(|p| p.description.clone())
            .find(|d| !d.is_empty())
            .unwrap_or_default(),
        entry: None,
        memory_mb: None,
        cpus: None,
        created_at: db::now(),
        // A container giving the project its name gives it its own name too.
        title: Some(ops::title_for(name, &title))
            .filter(|t| !t.is_empty())
            .or_else(|| {
                chosen
                    .iter()
                    .find(|p| p.name == name)
                    .map(|p| p.title.clone())
            })
            .unwrap_or_default(),
        // Only projects are pinned: a pinned container pins the project it joins.
        pinned: chosen.iter().any(|p| p.pinned),
        env: Default::default(),
    };
    let names: Vec<String> = chosen.iter().map(|p| p.name.clone()).collect();
    {
        let c = st.db.lock().unwrap();
        db::save_stack(&c, &stack).map_err(internal)?;
        for p in chosen.iter_mut() {
            p.stack = Some(name.to_string());
            p.pinned = false;
            // The project's network replaces the links between its containers.
            p.links.retain(|l| !names.contains(l));
            db::save_project(&c, p).map_err(internal)?;
        }
        // Rights stay per project: a profile that had every one of these containers has the
        // project. One that had only some keeps those.
        for mut prof in db::profiles(&c) {
            if !prof.admin && !prof.all_projects && names.iter().all(|n| prof.projects.contains(n))
            {
                prof.projects.retain(|x| !names.contains(x));
                prof.projects.push(name.to_string());
                let _ = db::save_profile(&c, &prof);
            }
        }
    }
    for p in &chosen {
        if docker::state(&st.docker, &p.name).await != "absent" {
            if let Err(e) = docker::join_stack(&st.docker, p, name).await {
                tracing::warn!("{} : réseau du projet {name} non rejoint ({e:#})", p.name);
            }
        }
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "stack.create",
        &format!("{name} ({})", names.join(", ")),
    );
    Ok(stack)
}

/// Takes a project of several containers apart: each container becomes a project of its own,
/// linked to the others (they still reach each other by name), and nothing is deleted.
pub async fn ungroup(st: &AppState, name: &str, actor: &str) -> R<()> {
    let (stack, members) = load(st, name)?;
    let names: Vec<String> = members.iter().map(|p| p.name.clone()).collect();
    // A pinned project stays pinned through the container that served its address.
    let keep_pin = stack
        .pinned
        .then(|| db::stack_entry(&stack, &members).map(|e| e.name))
        .flatten();
    {
        let c = st.db.lock().unwrap();
        for p in &members {
            let mut p = p.clone();
            if p.alias.is_none() && p.short_name() != p.name {
                p.alias = Some(p.short_name().to_string());
            }
            p.stack = None;
            // The project's variables become each container's own: nothing changes inside.
            for (k, v) in &stack.env {
                p.env.entry(k.clone()).or_insert_with(|| v.clone());
            }
            p.pinned = keep_pin.as_deref() == Some(p.name.as_str());
            for o in names.iter().filter(|o| **o != p.name) {
                if !p.links.contains(o) {
                    p.links.push(o.clone());
                }
            }
            db::save_project(&c, &p).map_err(internal)?;
        }
        for mut prof in db::profiles(&c) {
            if prof.projects.iter().any(|x| x == name) {
                prof.projects.retain(|x| x != name);
                for n in &names {
                    if !prof.projects.contains(n) {
                        prof.projects.push(n.clone());
                    }
                }
                let _ = db::save_profile(&c, &prof);
            }
        }
    }
    for p in &names {
        for o in names.iter().filter(|o| *o != p) {
            let _ = docker::link(&st.docker, p, o).await;
        }
    }
    forget(st, name).await;
    db::audit(&st.db.lock().unwrap(), actor, "stack.ungroup", name);
    Ok(())
}

/// Removes the project's record and its network (its containers are gone or left it).
pub async fn forget(st: &AppState, name: &str) {
    {
        let c = st.db.lock().unwrap();
        let _ = db::delete_stack(&c, name);
        db::port_access_retarget(&c, name, None);
    }
    docker::remove_stack_network(&st.docker, name).await;
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

/// The containers in the order to start them: databases and caches first, then the rest
/// (the entry container last). Stopping goes the other way.
pub fn start_order(members: &[db::Project], entry: Option<&str>) -> Vec<String> {
    let mut v: Vec<&db::Project> = members.iter().collect();
    v.sort_by_key(|p| {
        (
            !p.is_database(),
            Some(p.name.as_str()) == entry,
            p.name.clone(),
        )
    });
    v.into_iter().map(|p| p.name.clone()).collect()
}

/// Starts, stops or restarts every container of the project. Errors are gathered: one
/// container that fails doesn't stop the others.
pub async fn action(st: &AppState, name: &str, what: Action, actor: &str) -> R<()> {
    let (s, members) = load(st, name)?;
    let entry = db::stack_entry(&s, &members).map(|e| e.name);
    let mut order = start_order(&members, entry.as_deref());
    if what == Action::Stop {
        order.reverse();
    }
    let d = &st.docker;
    let mut failed = Vec::new();
    for m in &order {
        let state = docker::state(d, m).await;
        let r = match what {
            Action::Start if state == "running" || state == "absent" => continue,
            Action::Stop if state != "running" => continue,
            Action::Restart if state == "absent" => continue,
            Action::Start => docker::start(d, m).await,
            Action::Stop => docker::stop(d, m).await,
            Action::Restart => docker::restart(d, m).await,
        };
        if let Err(e) = r {
            failed.push(format!("{m} : {e:#}"));
        }
    }
    let label = match what {
        Action::Start => "start",
        Action::Stop => "stop",
        Action::Restart => "restart",
    };
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        &format!("stack.{label}"),
        name,
    );
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join(" · "))
    }
}

/// Deletes the project and all its containers (their volumes too unless `keep_data`).
pub async fn delete(st: &AppState, name: &str, keep_data: bool, actor: &str) -> R<()> {
    let (_, members) = load(st, name)?;
    let mut failed = Vec::new();
    for m in &members {
        if let Err(e) = ops::apply(st, &m.name, ops::Change::Delete { keep_data }, actor).await {
            failed.push(format!("{} : {e}", m.name));
        }
    }
    if !failed.is_empty() {
        return Err(failed.join(" · "));
    }
    // No container (or already gone): the record goes anyway.
    forget(st, name).await;
    let c = st.db.lock().unwrap();
    db::rename_in_profiles(&c, name, None);
    db::forget_color(&c, name);
    db::audit(&c, actor, "stack.delete", name);
    Ok(())
}

/// Variables given to all the project's containers (a container's own win on a same name).
/// Each container that exists is recreated to get them; their files are kept.
pub async fn set_env(
    st: &AppState,
    name: &str,
    env: BTreeMap<String, String>,
    actor: &str,
) -> R<()> {
    if let Some(k) = env.keys().find(|k| !ops::valid_env_key(k)) {
        return Err(format!("Nom de variable invalide : {k} (lettres, chiffres et _, sans commencer par un chiffre)."));
    }
    let (mut s, _) = load(st, name)?;
    if s.env == env {
        return Ok(());
    }
    s.env = env;
    db::save_stack(&st.db.lock().unwrap(), &s).map_err(internal)?;
    let (_, members) = load(st, name)?;
    let mut failed = Vec::new();
    for m in &members {
        if docker::state(&st.docker, &m.name).await == "absent" {
            continue; // still building, or failed: the next build reads them
        }
        if let Err(e) = docker::create(&st.docker, m, &st.limits()).await {
            failed.push(format!("{} : {e:#}", m.name));
        }
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "stack.env",
        &format!("{name} ({} vars)", s.env.len()),
    );
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join(" · "))
    }
}

/// Starts all the project's containers again when the server or Docker restarts, or none.
pub async fn set_autostart(st: &AppState, name: &str, on: bool, actor: &str) -> R<()> {
    let (_, members) = load(st, name)?;
    let mut failed = Vec::new();
    for m in members.iter().filter(|m| m.autostart != on) {
        if let Err(e) = ops::apply(st, &m.name, ops::Change::Autostart(on), actor).await {
            failed.push(format!("{} : {e}", m.name));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join(" · "))
    }
}

/// The containers whose access the project's switch sets: those with a web address.
pub fn web_members(members: &[db::Project]) -> Vec<&db::Project> {
    members
        .iter()
        .filter(|m| m.first_http().is_some())
        .collect()
}

/// Public (anyone) or private (DevHub profiles signed in) for all the project's web containers.
pub async fn set_public(st: &AppState, name: &str, public: bool, actor: &str) -> R<usize> {
    let (_, members) = load(st, name)?;
    let web = web_members(&members);
    if web.is_empty() {
        return Err("aucun conteneur du projet n'a d'adresse web".into());
    }
    let mut failed = Vec::new();
    for m in web.iter().filter(|m| m.public != public) {
        if let Err(e) = ops::apply(st, &m.name, ops::Change::SetPublic(public), actor).await {
            failed.push(format!("{} : {e}", m.name));
        }
    }
    if failed.is_empty() {
        Ok(web.len())
    } else {
        Err(failed.join(" · "))
    }
}

/// The project's colour (avatar, charts), under its identifier like a project of one container.
pub fn set_color(st: &AppState, name: &str, hue: i64) -> R<()> {
    load(st, name)?;
    db::set_color(&st.db.lock().unwrap(), name, hue).map_err(internal)
}

/// New limits for some of the project's containers, at once: (container, RAM in MB, CPUs),
/// None = the server-wide default. Checked against the project's ceilings as a whole, then
/// applied lowest first, so that no step goes above them on the way. With `raise`, ceilings
/// too low are raised just enough first (« Relever le plafond et appliquer »), and put back if
/// a container refuses its new limits. Returns how many containers changed, and the ceilings
/// after, when they were raised.
pub async fn set_limits(
    st: &AppState,
    name: &str,
    wanted: Vec<(String, Option<i64>, Option<f64>)>,
    raise: bool,
    actor: &str,
) -> R<(usize, Option<Caps>)> {
    let (s, members) = load(st, name)?;
    let mut changes = Vec::new();
    for (c, mem, cpu) in wanted {
        let Some(m) = members.iter().find(|m| m.name == c) else {
            return Err(format!("{c} n'est pas un conteneur de {name}"));
        };
        if m.memory_mb != mem || m.cpus != cpu {
            changes.push((m, mem, cpu));
        }
    }
    if changes.is_empty() {
        return Ok((0, None));
    }
    let after: Vec<db::Project> = members
        .iter()
        .map(|m| match changes.iter().find(|(c, ..)| c.name == m.name) {
            Some((_, mem, cpu)) => db::Project {
                memory_mb: *mem,
                cpus: *cpu,
                ..m.clone()
            },
            None => m.clone(),
        })
        .collect();
    let (mem, cpu) = allotted(st, &after);
    let raised = if raise {
        raise_to(st, &s, (mem, cpu), actor)?
    } else {
        None
    };
    let s = match raised {
        Some((_, (m, c))) => db::Stack {
            memory_mb: m,
            cpus: c,
            ..s
        },
        None => s,
    };
    if let Some(cap) = s.memory_mb.filter(|cap| mem > *cap) {
        return Err(format!("plafond du projet {name} dépassé : {mem} Mo de RAM pour {cap} Mo. Baisse une limite ou relève le plafond."));
    }
    if let Some(cap) = s.cpus.filter(|cap| cpu > *cap + 1e-9) {
        return Err(format!("plafond du projet {name} dépassé : {cpu} vCPU pour {cap}. Baisse une limite ou relève le plafond."));
    }
    changes.sort_by(|a, b| {
        let d = |(m, mem, cpu): &(&db::Project, Option<i64>, Option<f64>)| {
            (mem.unwrap_or_else(|| st.default_mb()) - mem_of(st, m)) as f64
                + (cpu.unwrap_or_else(|| st.default_cpus()) - cpus_of(st, m)) * 1024.0
        };
        d(a).total_cmp(&d(b))
    });
    let n = changes.len();
    for (m, mem, cpu) in changes {
        let res = ops::apply(
            st,
            &m.name,
            ops::Change::Resources {
                memory_mb: mem,
                cpus: cpu,
            },
            actor,
        )
        .await;
        if let Err(e) = res {
            // The ceilings put back as they were, unless containers already changed need them.
            if let Some((before, _)) = raised {
                let _ = set_caps(st, name, before.0, before.1, actor);
            }
            return Err(format!("{} : {e}", m.short_label()));
        }
    }
    Ok((n, raised.map(|(_, after)| after)))
}

/// Ceilings for the whole project (None = none). Refused below what its containers already have.
pub fn set_caps(
    st: &AppState,
    name: &str,
    memory_mb: Option<i64>,
    cpus: Option<f64>,
    actor: &str,
) -> R<()> {
    let (mut s, members) = load(st, name)?;
    let (mem, cpu) = allotted(st, &members);
    if let Some(cap) = memory_mb {
        if cap < 64 {
            return Err("plafond de RAM invalide : 64 Mo au moins".into());
        }
        if mem > cap {
            return Err(format!("les conteneurs ont déjà {mem} Mo de RAM à eux tous : baisse leurs limites d'abord, ou choisis au moins {mem} Mo"));
        }
    }
    if let Some(cap) = cpus {
        if cap < 0.1 {
            return Err("plafond de CPU invalide : 0.1 au moins".into());
        }
        if cpu > cap + 1e-9 {
            return Err(format!("les conteneurs ont déjà {cpu} vCPU à eux tous : baisse leurs limites d'abord, ou choisis au moins {cpu}"));
        }
    }
    s.memory_mb = memory_mb;
    s.cpus = cpus;
    let c = st.db.lock().unwrap();
    db::save_stack(&c, &s).map_err(internal)?;
    let show = |v: Option<String>| v.unwrap_or_else(|| "aucun".into());
    db::audit(
        &c,
        actor,
        "stack.resources",
        &format!(
            "{name} : RAM {} Mo, CPU {}",
            show(memory_mb.map(|m| m.to_string())),
            show(cpus.map(|c| c.to_string()))
        ),
    );
    Ok(())
}

/// The name shown (« La Boutique »): its identifier stays.
pub fn set_title(st: &AppState, name: &str, text: &str) -> R<()> {
    let (mut s, _) = load(st, name)?;
    let (_, title) = ops::ident_for(text, "", 32, |_| false)?;
    s.title = ops::title_for(&s.name, &title);
    db::save_stack(&st.db.lock().unwrap(), &s).map_err(internal)
}

/// Shown in the sidebar's « Épinglés » (the project, never one of its containers).
pub fn set_pinned(st: &AppState, name: &str, pinned: bool) -> R<()> {
    load(st, name)?;
    db::set_stack_pinned(&st.db.lock().unwrap(), name, pinned).map_err(internal)
}

pub fn describe(st: &AppState, name: &str, text: &str) -> R<()> {
    let (mut s, _) = load(st, name)?;
    s.description = text.trim().chars().take(140).collect();
    db::save_stack(&st.db.lock().unwrap(), &s).map_err(internal)
}

/// The container served on the project's address (None = the first one with a web port).
pub fn set_entry(st: &AppState, name: &str, entry: Option<&str>, actor: &str) -> R<()> {
    let (mut s, members) = load(st, name)?;
    if let Some(e) = entry {
        let m = members
            .iter()
            .find(|m| m.name == e || m.short_name() == e)
            .ok_or_else(|| format!("{e} n'est pas un conteneur de {name}"))?;
        if m.first_http().is_none() {
            return Err(format!(
                "{e} n'a pas de port web : il ne peut pas servir l'adresse du projet"
            ));
        }
        s.entry = Some(m.name.clone());
    } else {
        s.entry = None;
    }
    let c = st.db.lock().unwrap();
    db::save_stack(&c, &s).map_err(internal)?;
    db::audit(
        &c,
        actor,
        "stack.entry",
        &format!("{name} → {}", s.entry.as_deref().unwrap_or("auto")),
    );
    Ok(())
}

/// A path such as "/api": a slash, then letters, digits, "-", "_", "." and "/" (no "..", no
/// final slash), 64 characters at most. "/" itself is the entry container's.
pub fn normalize_path(input: &str) -> R<String> {
    let t = input.trim();
    let p = format!("/{}", t.trim_start_matches('/'))
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let ok = p.len() > 1
        && p.len() <= 64
        && !p.contains("..")
        && !p.contains("//")
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if ok {
        Ok(p)
    } else {
        Err(format!("chemin invalide : {input} (par ex. /api)"))
    }
}

/// Serves `container`'s web `port` (None = its first) on a path of the project's address.
pub fn add_route(
    st: &AppState,
    stack: &str,
    path: &str,
    container: &str,
    port: Option<u16>,
    strip: bool,
    actor: &str,
) -> R<db::Route> {
    let path = normalize_path(path)?;
    let (_, members) = load(st, stack)?;
    let m = members
        .iter()
        .find(|m| m.name == container || m.short_name() == container)
        .ok_or_else(|| format!("{container} n'est pas un conteneur de {stack}"))?;
    let port = match port {
        Some(p) if m.http_ports().any(|x| x.container == p) => p,
        Some(p) => {
            return Err(format!(
                "le port {p} n'est pas un port web de {}",
                m.short_name()
            ))
        }
        None => m
            .first_http()
            .map(|x| x.container)
            .ok_or_else(|| format!("{} n'a pas de port web", m.short_name()))?,
    };
    let r = db::Route {
        stack: stack.to_string(),
        path,
        project: m.name.clone(),
        port,
        strip,
    };
    let c = st.db.lock().unwrap();
    if db::routes_of(&c, stack).iter().any(|x| x.path == r.path) {
        return Err(format!("{} est déjà utilisé dans {stack}", r.path));
    }
    db::add_route(&c, &r).map_err(internal)?;
    db::audit(
        &c,
        actor,
        "stack.route-add",
        &format!("{stack}{} → {}:{port}", r.path, m.short_name()),
    );
    Ok(r)
}

pub fn remove_route(st: &AppState, stack: &str, path: &str, actor: &str) -> R<()> {
    let path = normalize_path(path)?;
    let c = st.db.lock().unwrap();
    if !db::remove_route(&c, stack, &path).map_err(internal)? {
        return Err(format!("{path} n'est pas un chemin de {stack}"));
    }
    db::audit(&c, actor, "stack.route-remove", &format!("{stack}{path}"));
    Ok(())
}

/// Stacks imported from a docker-compose.yml before projects held several containers: their
/// containers are named `<stack>-<service>` with the service as alias. Offered for « Regrouper »
/// (never done on their own): (stack, its containers), for stacks of two containers or more
/// whose name is free.
pub fn former_piles(
    projects: &[db::Project],
    taken: &dyn Fn(&str) -> bool,
) -> Vec<(String, Vec<String>)> {
    let mut piles: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for p in projects.iter().filter(|p| p.stack.is_none()) {
        let Some(a) = p.alias.as_deref().filter(|a| !a.is_empty()) else {
            continue;
        };
        let Some(pile) = p
            .name
            .strip_suffix(a)
            .and_then(|r| r.strip_suffix('-'))
            .filter(|r| !r.is_empty())
        else {
            continue;
        };
        piles
            .entry(pile.to_string())
            .or_default()
            .push(p.name.clone());
    }
    piles
        .into_iter()
        .filter(|(pile, v)| v.len() >= 2 && !taken(pile))
        .map(|(pile, mut v)| {
            v.sort();
            (pile, v)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::db::{self, Project};
    use std::collections::BTreeMap;

    fn proj(name: &str, alias: Option<&str>, template: &str) -> Project {
        Project {
            name: name.into(),
            template: template.into(),
            image: "alpine".into(),
            git_url: None,
            ports: vec![],
            env: Default::default(),
            mcp_token: format!("t-{name}"),
            created_at: 0,
            public: false,
            memory_mb: None,
            cpus: None,
            pinned: false,
            mcp_last_used: None,
            service: false,
            mounts: vec![],
            description: String::new(),
            volume: None,
            autostart: true,
            auto_domain: true,
            docker_access: false,
            links: vec![],
            alias: alias.map(String::from),
            command: vec![],
            entrypoint: vec![],
            build: None,
            stack: None,
            networks: Vec::new(),
            taken_from: None,
            title: String::new(),
            stack_env: Default::default(),
        }
    }

    #[test]
    fn ceilings_are_raised_just_enough() {
        let host = (8192, 4);
        // 448 MB and 2 vCPU for 384 MB and 1: both raised to what is needed, no more.
        assert_eq!(
            super::raised((Some(384), Some(1.0)), (448, 2.0), host),
            Ok((Some(448), Some(2.0)))
        );
        // Only the ceiling that is over moves; no ceiling stays no ceiling.
        assert_eq!(
            super::raised((Some(1024), Some(1.0)), (448, 1.5), host),
            Ok((Some(1024), Some(1.5)))
        );
        assert_eq!(
            super::raised((None, Some(1.0)), (9000, 1.0), host),
            Ok((None, Some(1.0)))
        );
        // CPUs in tenths, rounded up, without float noise.
        assert_eq!(
            super::raised((None, Some(0.2)), (0, 0.1 + 0.2), host),
            Ok((None, Some(0.3)))
        );
        assert_eq!(
            super::raised((None, Some(1.0)), (0, 1.25), host),
            Ok((None, Some(1.3)))
        );
        // Never past what the server has.
        assert!(super::raised((Some(4096), None), (9000, 0.0), host)
            .unwrap_err()
            .contains("8192 Mo"));
        assert!(super::raised((None, Some(2.0)), (0, 4.5), host)
            .unwrap_err()
            .contains("4 vCPU"));
        // A ceiling already above the server, not raised: left alone.
        assert_eq!(
            super::raised((Some(9000), Some(1.0)), (448, 2.0), host),
            Ok((Some(9000), Some(2.0)))
        );
        // Server size unknown: not checked.
        assert_eq!(
            super::raised((Some(64), None), (9000, 0.0), (0, 0)),
            Ok((Some(9000), None))
        );
    }

    #[test]
    fn former_compose_piles_are_found() {
        let ps = vec![
            proj("shop-web", Some("web"), "custom"),
            proj("shop-db", Some("db"), "postgres"),
            proj("blog", None, "custom"),
            proj("solo-api", Some("api"), "custom"),
            proj("taken-a", Some("a"), "custom"),
            proj("taken-b", Some("b"), "custom"),
        ];
        let piles = super::former_piles(&ps, &|n| n == "taken");
        assert_eq!(
            piles,
            vec![(
                "shop".to_string(),
                vec!["shop-db".to_string(), "shop-web".to_string()]
            )]
        );
    }

    #[test]
    fn paths() {
        assert_eq!(super::normalize_path("api/").unwrap(), "/api");
        assert_eq!(super::normalize_path("/Docs/v1").unwrap(), "/docs/v1");
        for bad in ["/", "", "/a/../b", "/a b", "/a//b"] {
            assert!(super::normalize_path(bad).is_err(), "{bad}");
        }
        let r = |path: &str, strip| db::Route {
            stack: "s".into(),
            path: path.into(),
            project: "s-api".into(),
            port: 8080,
            strip,
        };
        let routes = vec![r("/api/v2", false), r("/api", true)];
        assert_eq!(db::route_for(&routes, "/api/v2/x").unwrap().path, "/api/v2");
        assert_eq!(db::route_for(&routes, "/api").unwrap().path, "/api");
        assert!(db::route_for(&routes, "/apis").is_none());
        assert_eq!(db::routed_path(&routes[1], "/api"), "/");
        assert_eq!(db::routed_path(&routes[1], "/api/users"), "/users");
        assert_eq!(db::routed_path(&routes[0], "/api/v2/x"), "/api/v2/x");
    }

    #[test]
    fn databases_start_first() {
        let ps = vec![
            proj("s-web", None, "custom"),
            proj("s-db", None, "postgres"),
            proj("s-api", None, "custom"),
        ];
        assert_eq!(
            super::start_order(&ps, Some("s-web")),
            ["s-db", "s-api", "s-web"]
        );
    }

    #[test]
    fn short_names_and_rights_follow_the_project() {
        let c = db::open(":memory:").unwrap();
        let mut web = proj("shop-web", None, "custom");
        web.stack = Some("shop".into());
        let mut db_ = proj("shop-db", Some("base"), "postgres");
        db_.stack = Some("shop".into());
        let alone = proj("blog", None, "custom");
        assert_eq!(web.short_name(), "web");
        assert_eq!(db_.short_name(), "base");
        assert_eq!(alone.short_name(), "blog");
        for p in [&web, &db_, &alone] {
            db::save_project(&c, p).unwrap();
        }
        db::save_stack(
            &c,
            &db::Stack {
                name: "shop".into(),
                created_at: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(db::name_in_use(&c, "shop"), Some("stack"));
        assert_eq!(db::name_in_use(&c, "blog"), Some("container"));
        assert_eq!(db::name_in_use(&c, "free"), None);
        assert_eq!(db::stack_members(&c, "shop").len(), 2);
        let id = db::save_profile(
            &c,
            &db::Profile {
                name: "dev".into(),
                projects: vec!["shop".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let p = db::profile(&c, id).unwrap();
        assert!(p.sees("shop") && p.sees("shop-web") && p.sees("shop-db"));
        assert!(!p.sees("blog"));
        // Taken apart: the containers are projects of their own again.
        db::delete_stack(&c, "shop").unwrap();
        assert!(db::get_project(&c, "shop-web")
            .unwrap()
            .unwrap()
            .stack
            .is_none());
        assert!(!db::profile(&c, id).unwrap().sees("shop-web"));
    }

    #[test]
    fn only_projects_are_pinned() {
        let c = db::open(":memory:").unwrap();
        // A container pinned before: its project is pinned instead.
        let mut web = proj("shop-web", None, "custom");
        web.stack = Some("shop".into());
        web.pinned = true;
        let mut alone = proj("blog", None, "custom");
        alone.pinned = true;
        for p in [&web, &alone] {
            db::save_project(&c, p).unwrap();
        }
        db::save_stack(
            &c,
            &db::Stack {
                name: "shop".into(),
                created_at: 1,
                ..Default::default()
            },
        )
        .unwrap();
        db::move_container_pins(&c).unwrap();
        assert!(db::get_stack(&c, "shop").unwrap().pinned);
        assert!(!db::get_project(&c, "shop-web").unwrap().unwrap().pinned);
        assert!(
            db::get_project(&c, "blog").unwrap().unwrap().pinned,
            "a project of one container stays pinned"
        );
        // Unpinned, it stays so.
        db::set_stack_pinned(&c, "shop", false).unwrap();
        db::move_container_pins(&c).unwrap();
        assert!(!db::get_stack(&c, "shop").unwrap().pinned);
    }

    #[tokio::test]
    async fn regrouping_moves_the_pin_and_taking_apart_gives_it_back() {
        let st = crate::compose::tests::state(":memory:");
        let mut web = proj("shop-web", None, "custom");
        web.pinned = true;
        web.ports = vec![db::PortMap {
            container: 3000,
            host: 20000,
            tcp: false,
            udp: false,
            ..Default::default()
        }];
        let api = proj("shop-api", None, "custom");
        for p in [&web, &api] {
            db::save_project(&st.db.lock().unwrap(), p).unwrap();
        }
        let s = super::regroup(&st, "shop", &["shop-web".into(), "shop-api".into()], "test")
            .await
            .unwrap();
        assert!(s.pinned);
        assert!(db::stack_members(&st.db.lock().unwrap(), "shop")
            .iter()
            .all(|m| !m.pinned));
        // A container of the project can't be pinned on its own.
        let e = crate::ops::apply(&st, "shop-api", crate::ops::Change::Pin(true), "test")
            .await
            .unwrap_err();
        assert!(e.contains("seul le projet"), "{e}");
        super::ungroup(&st, "shop", "test").await.unwrap();
        let c = st.db.lock().unwrap();
        assert!(
            db::get_project(&c, "shop-web").unwrap().unwrap().pinned,
            "the container that served the project keeps the pin"
        );
        assert!(!db::get_project(&c, "shop-api").unwrap().unwrap().pinned);
    }

    #[tokio::test]
    async fn the_projects_variables_reach_its_containers_and_stay_when_taken_apart() {
        let st = crate::compose::tests::state(":memory:");
        let mut web = proj("shop-web", None, "custom");
        web.env.insert("LOG_LEVEL".into(), "info".into());
        let api = proj("shop-api", None, "custom");
        for p in [&web, &api] {
            db::save_project(&st.db.lock().unwrap(), p).unwrap();
        }
        super::regroup(&st, "shop", &["shop-web".into(), "shop-api".into()], "test")
            .await
            .unwrap();
        let env = BTreeMap::from([
            ("APP_ENV".to_string(), "production".to_string()),
            ("LOG_LEVEL".to_string(), "debug".to_string()),
        ]);
        // Containers absent from Docker: only the record changes, the next build reads it.
        super::set_env(&st, "shop", env.clone(), "test")
            .await
            .unwrap();
        assert!(super::set_env(
            &st,
            "shop",
            BTreeMap::from([("1BAD".to_string(), String::new())]),
            "test"
        )
        .await
        .is_err());
        {
            let c = st.db.lock().unwrap();
            assert_eq!(db::get_stack(&c, "shop").unwrap().env, env);
            let web = db::get_project(&c, "shop-web").unwrap().unwrap();
            assert_eq!(web.stack_env, env, "read with the container");
            assert_eq!(
                web.effective_env().get("LOG_LEVEL").map(String::as_str),
                Some("info"),
                "its own wins"
            );
            assert_eq!(
                web.effective_env().get("APP_ENV").map(String::as_str),
                Some("production")
            );
            assert!(
                !web.env.contains_key("APP_ENV"),
                "never saved with the container"
            );
            let api = db::get_project(&c, "shop-api").unwrap().unwrap();
            assert_eq!(
                api.effective_env().get("LOG_LEVEL").map(String::as_str),
                Some("debug")
            );
        }
        super::ungroup(&st, "shop", "test").await.unwrap();
        let c = st.db.lock().unwrap();
        let web = db::get_project(&c, "shop-web").unwrap().unwrap();
        let api = db::get_project(&c, "shop-api").unwrap().unwrap();
        assert!(web.stack_env.is_empty() && api.stack_env.is_empty());
        assert_eq!(web.env.get("LOG_LEVEL").map(String::as_str), Some("info"));
        assert_eq!(
            web.env.get("APP_ENV").map(String::as_str),
            Some("production"),
            "the project's become its own"
        );
        assert_eq!(api.env, env);
    }

    #[test]
    fn the_access_switch_counts_web_containers_only() {
        let mut web = proj("s-web", None, "custom");
        web.ports = vec![db::PortMap {
            container: 3000,
            host: 20000,
            tcp: false,
            udp: false,
            ..Default::default()
        }];
        let worker = proj("s-worker", None, "custom");
        let members = [web, worker];
        let w = super::web_members(&members);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].name, "s-web");
    }

    #[test]
    fn the_entry_is_a_web_container() {
        let mut api = proj("s-api", None, "custom");
        api.ports = vec![db::PortMap {
            container: 8080,
            host: 20001,
            tcp: false,
            udp: false,
            ..Default::default()
        }];
        let mut web = proj("s-web", None, "custom");
        web.stack = Some("s".into());
        web.ports = vec![db::PortMap {
            container: 3000,
            host: 20000,
            tcp: false,
            udp: false,
            ..Default::default()
        }];
        let dbp = proj("s-db", None, "postgres");
        let s = db::Stack {
            name: "s".into(),
            ..Default::default()
        };
        let members = vec![api.clone(), dbp, web];
        assert_eq!(db::stack_entry(&s, &members).unwrap().name, "s-web");
        let chosen = db::Stack {
            entry: Some("s-api".into()),
            ..s
        };
        assert_eq!(db::stack_entry(&chosen, &members).unwrap().name, "s-api");
    }
}

// ---------- Adding a container to a project (« Ajouter un conteneur ») ----------

/// Where a new container's image comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A key of `docker::TEMPLATES` (not a game server).
    Template(String),
    /// Any image of a registry.
    Image(String),
    /// Built from a Git repository (its Dockerfile at the root), like a docker-compose `build:`.
    Git {
        repo: String,
        branch: Option<String>,
    },
}

/// Who reaches a new container.
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    /// Only the project's containers, by its short name: no address.
    Internal,
    /// An address of its own, `<projet>-<court>.<domaine>` (private until made public).
    Subdomain,
    /// A path of the project's address (`<projet>.<domaine>/admin`); `keep`: the app gets
    /// the path as it is, else it is taken off.
    Path { path: String, keep: bool },
}

/// A container to add to a project, as chosen in the form.
#[derive(Clone, Debug)]
pub struct NewContainer {
    /// Its name in the project (and on its network): the container is `<projet>-<court>`.
    pub short: String,
    /// The name shown, as typed (« Interface admin »); None = `short`.
    pub title: Option<String>,
    pub source: Source,
    /// The app's web port (None: no web port, a worker).
    pub port: Option<u16>,
    pub access: Access,
    /// Databases and caches of the project whose connection URL it gets (DATABASE_URL…).
    pub receive: Vec<String>,
    /// Containers of the project that get its address (`<COURT>_URL`, or its connection URL
    /// for a database). Their container is recreated.
    pub give: Vec<String>,
    /// Its limits (None = the server-wide defaults).
    pub memory_mb: Option<i64>,
    pub cpus: Option<f64>,
}

/// The short name made from a free one (« Interface admin » → « interface-admin »), and that
/// free name to keep when it isn't the short name itself.
pub fn short_ident(input: &str) -> R<(String, Option<String>)> {
    let (short, title) = ops::ident_for(input, "app", 31, |_| false)?;
    valid_short(&short)?;
    Ok((
        short.clone(),
        Some(ops::title_for(&short, &title)).filter(|t| !t.is_empty()),
    ))
}

/// A short name: a-z, 0-9 and dashes, starting with a letter, not ending with a dash.
pub fn valid_short(short: &str) -> R<()> {
    let ok = short.len() <= 31
        && short.starts_with(|c: char| c.is_ascii_lowercase())
        && !short.ends_with('-')
        && short
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!("nom dans le projet invalide : « {short} » (a-z, 0-9 et tirets, en commençant par une lettre)"))
    }
}

/// The container's name: `<projet>-<court>`, 32 characters at most.
pub fn member_name(stack: &str, short: &str) -> R<String> {
    valid_short(short)?;
    let name = format!("{stack}-{short}");
    if name.len() > 32 {
        return Err(format!(
            "{name} est trop long (32 caractères max) : choisis un nom plus court dans le projet"
        ));
    }
    ops::valid_name(&name)?;
    Ok(name)
}

/// The variable another container gets with its address: "admin" → "ADMIN_URL".
pub fn url_var(short: &str) -> String {
    format!("{}_URL", short.to_ascii_uppercase().replace('-', "_"))
}

/// Its address on the project's network: "http://admin:4000".
pub fn given_url(short: &str, port: u16) -> String {
    format!("http://{short}:{port}")
}

/// The variables a new container gets from the project's databases and caches. Two of the
/// same kind: the second one's variable is prefixed with its short name (SHOP2_DATABASE_URL).
pub fn received_env(sources: &[&db::Project]) -> std::collections::BTreeMap<String, String> {
    let mut env = std::collections::BTreeMap::new();
    for p in sources {
        let Some((key, url, _)) = p.connection() else {
            continue;
        };
        let key = if env.contains_key(key) {
            format!(
                "{}_{key}",
                p.short_name().to_ascii_uppercase().replace('-', "_")
            )
        } else {
            key.to_string()
        };
        env.insert(key, url);
    }
    env
}

/// What the containers it is given to get: a database's connection URL, else its address.
pub fn given_var(p: &db::Project) -> Option<(String, String)> {
    if let Some((key, url, _)) = p.connection() {
        return Some((key.to_string(), url));
    }
    let port = p.first_http()?.container;
    Some((url_var(p.short_name()), given_url(p.short_name(), port)))
}

/// Templates a container of a project may start from: not the game servers.
pub fn container_templates() -> impl Iterator<Item = &'static str> {
    docker::TEMPLATES
        .iter()
        .map(|t| t.0)
        .filter(|t| !matches!(*t, "minecraft" | "pocketmine"))
}

/// What adding the container does, checked before anything is created.
pub struct Plan {
    pub np: ops::NewProject,
    pub extras: ops::Extras,
    /// Path of the project's address and whether it is taken off.
    pub route: Option<(String, bool)>,
    /// Its web port (the one asked, or the template's).
    pub port: Option<u16>,
}

/// Checks the new container against the project and its containers (`members`).
pub fn plan(stack: &db::Stack, members: &[db::Project], nc: &NewContainer) -> R<Plan> {
    let s = &stack.name;
    let short = nc.short.trim();
    let name = member_name(s, short)?;
    if members
        .iter()
        .any(|m| m.short_name() == short || m.name == name)
    {
        return Err(format!("« {short} » est déjà un conteneur de {s}"));
    }
    let (template, image, build, service) = match &nc.source {
        Source::Template(t) if container_templates().any(|x| x == t) => {
            (t.clone(), None, None, false)
        }
        Source::Template(t) => return Err(format!("modèle inconnu : {t}")),
        Source::Image(i) => {
            let i = i.trim();
            if i.is_empty() {
                return Err("indique l'image Docker".into());
            }
            (
                "custom".to_string(),
                Some(crate::web::images::reference(i)?),
                None,
                true,
            )
        }
        Source::Git { repo, branch } => {
            let r = repo.trim();
            if r.is_empty() {
                return Err("indique le dépôt Git".into());
            }
            let full = match branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(b) if !r.contains('#') => format!("{r}#{b}"),
                _ => r.to_string(),
            };
            let (repo, git_ref) = crate::imagebuild::parse_repo(&full)?;
            (
                "custom".to_string(),
                None,
                Some(crate::imagebuild::BuildSpec {
                    repo,
                    git_ref,
                    ..Default::default()
                }),
                true,
            )
        }
    };
    let is_db = matches!(template.as_str(), "postgres" | "redis" | "mariadb");
    // A database or a cache has no web port: the others reach it on the project's network.
    let port = if is_db {
        None
    } else {
        nc.port.or((template == "site").then_some(8000))
    };
    let route = match &nc.access {
        _ if is_db && nc.access != Access::Internal => {
            return Err("une base de données ou un cache ne se sert pas sur le web : choisis « Seulement les conteneurs du projet »".into());
        }
        Access::Internal => None,
        _ if port.is_none() => {
            return Err("indique le port de l'appli pour lui donner une adresse".into())
        }
        Access::Subdomain => None,
        Access::Path { path, keep } => {
            if db::stack_entry(stack, members).is_none() {
                return Err(format!("{s} n'a pas encore de conteneur d'entrée (un conteneur avec une adresse) : un chemin sur son adresse n'est pas possible. Choisis un sous-domaine."));
            }
            Some((normalize_path(path)?, !keep))
        }
    };
    let mut sources = Vec::new();
    for r in nc.receive.iter().filter(|r| !r.is_empty()) {
        match members
            .iter()
            .find(|m| (m.name == *r || m.short_name() == r) && m.connection().is_some())
        {
            Some(m) => sources.push(m),
            None => {
                return Err(format!(
                    "{r} n'est pas une base de données ou un cache de {s}"
                ))
            }
        }
    }
    for g in nc.give.iter().filter(|g| !g.is_empty()) {
        match members.iter().find(|m| m.name == *g || m.short_name() == g) {
            None => return Err(format!("{g} n'est pas un conteneur de {s}")),
            Some(m) if m.is_database() => {
                return Err(format!(
                    "{g} est une base de données : elle n'a pas besoin d'adresse"
                ))
            }
            Some(_) if !is_db && port.is_none() => {
                return Err(format!(
                    "indique le port de l'appli pour donner son adresse à {g}"
                ))
            }
            Some(_) => {}
        }
    }
    let np = ops::NewProject {
        name,
        template,
        image,
        ports: port.map(ops::PortSpec::http).into_iter().collect(),
        service,
        alias: Some(short.to_string()),
        env: received_env(&sources),
        build,
        stack: Some(s.clone()),
        title: nc.title.clone().unwrap_or_default(),
        ..Default::default()
    };
    let extras = ops::Extras {
        memory_mb: nc.memory_mb,
        cpus: nc.cpus,
        no_domain: nc.access != Access::Subdomain,
    };
    Ok(Plan {
        np,
        extras,
        route,
        port,
    })
}

/// Adds a container to the project: created (its image pulled or built in the background),
/// then its path on the project's address and its address given to the containers chosen.
/// Returns it, and what could not be done after it was created.
pub async fn add_container(
    st: &AppState,
    stack: &str,
    nc: &NewContainer,
    actor: &str,
) -> R<(db::Project, Vec<String>)> {
    let (s, members) = load(st, stack)?;
    let plan = plan(&s, &members, nc)?;
    if let Some((path, _)) = &plan.route {
        if db::routes_of(&st.db.lock().unwrap(), stack)
            .iter()
            .any(|r| &r.path == path)
        {
            return Err(format!("{path} est déjà utilisé dans {stack}"));
        }
    }
    // The project's address stays on the container that serves it now.
    let entry = db::stack_entry(&s, &members)
        .map(|e| e.name)
        .filter(|_| s.entry.is_none());
    let p = ops::create_with(st, plan.np, plan.extras, actor).await?;
    let mut warnings = Vec::new();
    if let Some(e) = entry.filter(|_| p.first_http().is_some()) {
        if let Err(e) = set_entry(st, stack, Some(&e), actor) {
            warnings.push(e);
        }
    }
    if let Some((path, strip)) = &plan.route {
        if let Err(e) = add_route(st, stack, path, &p.name, plan.port, *strip, actor) {
            warnings.push(e);
        }
    }
    if let Some((key, url)) = given_var(&p) {
        for g in nc.give.iter().filter(|g| !g.is_empty()) {
            let Some(m) = members.iter().find(|m| m.name == *g || m.short_name() == g) else {
                continue;
            };
            let mut env = m.env.clone();
            env.insert(key.clone(), url.clone());
            if let Err(e) = ops::apply(st, &m.name, ops::Change::Env(env), actor).await {
                warnings.push(format!("{key} non donné à {} : {e}", m.short_name()));
            }
        }
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "stack.add",
        &format!("{stack} + {}", p.short_name()),
    );
    Ok((p, warnings))
}

/// A project of one container becomes a project of several: a project of the same name is
/// made around it (it keeps its address), then the new container is added.
pub async fn grow(
    st: &AppState,
    container: &str,
    nc: &NewContainer,
    actor: &str,
) -> R<(db::Project, Vec<String>)> {
    let p = ops::load(st, container)?;
    if let Some(s) = &p.stack {
        return Err(format!("{container} est déjà dans le projet {s}"));
    }
    // Checked first: nothing changes if the new container can't be added.
    let stack = db::Stack {
        name: container.to_string(),
        ..Default::default()
    };
    plan(
        &stack,
        &[db::Project {
            stack: Some(container.to_string()),
            ..p
        }],
        nc,
    )?;
    regroup(st, container, &[container.to_string()], actor).await?;
    add_container(st, container, nc, actor).await
}

#[cfg(test)]
mod add_tests {
    use super::{Access, NewContainer, Source};
    use crate::db::{self, PortMap, Project};

    fn member(name: &str, alias: Option<&str>, template: &str, port: Option<u16>) -> Project {
        Project {
            name: name.into(),
            template: template.into(),
            image: "alpine".into(),
            git_url: None,
            ports: port
                .map(|p| PortMap {
                    container: p,
                    host: 20000,
                    tcp: false,
                    udp: false,
                    ..Default::default()
                })
                .into_iter()
                .collect(),
            env: Default::default(),
            mcp_token: format!("t-{name}"),
            created_at: 0,
            public: false,
            memory_mb: None,
            cpus: None,
            pinned: false,
            mcp_last_used: None,
            service: true,
            mounts: vec![],
            description: String::new(),
            volume: None,
            autostart: true,
            auto_domain: true,
            docker_access: false,
            links: vec![],
            alias: alias.map(String::from),
            command: vec![],
            entrypoint: vec![],
            build: None,
            stack: Some("shop".into()),
            networks: vec![],
            taken_from: None,
            title: String::new(),
            stack_env: Default::default(),
        }
    }

    fn shop() -> (db::Stack, Vec<Project>) {
        let mut pg = member("shop-db", None, "postgres", None);
        pg.env.insert("POSTGRES_PASSWORD".into(), "pw".into());
        let members = vec![
            member("shop-web", None, "custom", Some(3000)),
            pg,
            member("shop-cache", None, "redis", None),
        ];
        (
            db::Stack {
                name: "shop".into(),
                ..Default::default()
            },
            members,
        )
    }

    #[test]
    fn short_names_from_free_names() {
        assert_eq!(
            super::short_ident("Interface admin").unwrap(),
            ("interface-admin".into(), Some("Interface admin".into()))
        );
        assert_eq!(super::short_ident("api").unwrap(), ("api".into(), None));
        assert!(super::short_ident("2FA").is_err(), "starts with a letter");
        assert!(super::short_ident("  ").is_err());
    }

    fn admin() -> NewContainer {
        NewContainer {
            short: "admin".into(),
            title: None,
            source: Source::Git {
                repo: "https://example.com/shop-admin.git".into(),
                branch: Some("main".into()),
            },
            port: Some(4000),
            access: Access::Subdomain,
            receive: vec!["db".into(), "shop-cache".into()],
            give: vec!["web".into()],
            memory_mb: Some(256),
            cpus: Some(0.5),
        }
    }

    #[test]
    fn short_names() {
        for ok in ["api", "admin-2", "w"] {
            assert!(super::valid_short(ok).is_ok(), "{ok}");
        }
        for bad in ["", "2api", "-api", "api-", "Api", "a_b", "a.b", "a b"] {
            assert!(super::valid_short(bad).is_err(), "{bad}");
        }
        assert_eq!(super::member_name("shop", "api").unwrap(), "shop-api");
        // 32 characters at most for the whole name.
        assert!(super::member_name("a-very-long-project-name", "worker").is_ok());
        assert!(super::member_name("a-very-long-project-name", "workers2").is_err());
    }

    #[test]
    fn urls_given_to_the_others() {
        assert_eq!(super::url_var("admin"), "ADMIN_URL");
        assert_eq!(super::url_var("back-office"), "BACK_OFFICE_URL");
        assert_eq!(super::given_url("admin", 4000), "http://admin:4000");
        let mut api = member("shop-api", Some("api"), "custom", Some(8080));
        assert_eq!(
            super::given_var(&api),
            Some(("API_URL".into(), "http://api:8080".into()))
        );
        api.ports.clear();
        assert_eq!(super::given_var(&api), None);
        let cache = member("shop-cache", None, "redis", None);
        assert_eq!(
            super::given_var(&cache),
            Some(("REDIS_URL".into(), "redis://shop-cache:6379".into()))
        );
    }

    #[test]
    fn received_variables_dont_clash() {
        let (_, m) = shop();
        let mut pg2 = member("shop-stats", None, "postgres", None);
        pg2.env.insert("POSTGRES_PASSWORD".into(), "x".into());
        let env = super::received_env(&[&m[1], &m[2], &pg2]);
        assert_eq!(
            env["DATABASE_URL"],
            "postgres://postgres:pw@shop-db:5432/postgres"
        );
        assert_eq!(env["REDIS_URL"], "redis://shop-cache:6379");
        assert!(env["STATS_DATABASE_URL"].contains("@shop-stats:5432"));
    }

    #[test]
    fn a_container_from_git() {
        let (s, m) = shop();
        let p = super::plan(&s, &m, &admin()).unwrap();
        assert_eq!(p.np.name, "shop-admin");
        assert_eq!(p.np.alias.as_deref(), Some("admin"));
        assert_eq!(p.np.stack.as_deref(), Some("shop"));
        assert_eq!(p.np.template, "custom");
        assert!(p.np.service);
        let b = p.np.build.unwrap();
        assert_eq!(
            (b.repo.as_str(), b.git_ref.as_deref()),
            ("https://example.com/shop-admin.git", Some("main"))
        );
        assert_eq!(p.np.ports.len(), 1);
        assert_eq!(
            p.np.env.keys().collect::<Vec<_>>(),
            ["DATABASE_URL", "REDIS_URL"]
        );
        assert!(!p.extras.no_domain);
        assert_eq!((p.extras.memory_mb, p.extras.cpus), (Some(256), Some(0.5)));
        assert!(p.route.is_none());
    }

    #[test]
    fn what_is_refused() {
        let (s, m) = shop();
        let with = |f: &dyn Fn(&mut NewContainer)| {
            let mut nc = admin();
            f(&mut nc);
            super::plan(&s, &m, &nc).err().unwrap_or_default()
        };
        assert!(with(&|n| n.short = "web".into()).contains("déjà"));
        assert!(with(&|n| n.short = "Admin".into()).contains("invalide"));
        assert!(with(&|n| n.receive = vec!["web".into()]).contains("n'est pas une base"));
        assert!(with(&|n| n.give = vec!["db".into()]).contains("base de données"));
        assert!(with(&|n| n.give = vec!["nope".into()]).contains("n'est pas un conteneur"));
        assert!(with(&|n| n.port = None).contains("port"));
        assert!(with(&|n| {
            n.port = None;
            n.access = Access::Internal;
        })
        .contains("donner son adresse"));
        assert!(
            with(&|n| n.source = Source::Template("minecraft".into())).contains("modèle inconnu")
        );
        assert!(with(&|n| n.source = Source::Git {
            repo: "git@example.com:a.git".into(),
            branch: None
        })
        .contains("dépôt Git"));
        assert!(with(&|n| n.source = Source::Image(" ".into())).contains("image"));
        assert!(with(&|n| {
            n.source = Source::Template("redis".into());
            n.give.clear();
        })
        .contains("ne se sert pas sur le web"));
        assert!(with(&|n| n.access = Access::Path {
            path: "/".into(),
            keep: false
        })
        .contains("chemin invalide"));
    }

    #[test]
    fn databases_paths_and_workers() {
        let (s, m) = shop();
        let mut nc = admin();
        nc.short = "stats".into();
        nc.source = Source::Template("mariadb".into());
        nc.access = Access::Internal;
        nc.receive.clear();
        let p = super::plan(&s, &m, &nc).unwrap();
        // No port for a database, even one typed, and no address.
        assert!(p.np.ports.is_empty() && p.extras.no_domain && !p.np.service);
        let mut nc = admin();
        nc.access = Access::Path {
            path: "admin/".into(),
            keep: false,
        };
        let p = super::plan(&s, &m, &nc).unwrap();
        assert_eq!(p.route, Some(("/admin".to_string(), true)));
        assert!(p.extras.no_domain);
        // No container serves the project's address yet: no path on it.
        let no_web: Vec<Project> = m
            .iter()
            .filter(|x| x.first_http().is_none())
            .cloned()
            .collect();
        assert!(super::plan(&s, &no_web, &nc)
            .err()
            .unwrap()
            .contains("conteneur d'entrée"));
        let mut nc = admin();
        nc.short = "worker".into();
        nc.port = None;
        nc.access = Access::Internal;
        nc.give.clear();
        nc.source = Source::Image("ghcr.io/example/worker:1".into());
        let p = super::plan(&s, &m, &nc).unwrap();
        assert!(p.np.ports.is_empty() && p.np.image.as_deref() == Some("ghcr.io/example/worker:1"));
        // The page template has its port.
        nc.source = Source::Template("site".into());
        assert_eq!(super::plan(&s, &m, &nc).unwrap().port, Some(8000));
    }
}
