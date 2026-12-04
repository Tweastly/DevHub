//! Projects of several containers (`db::Stack`): making one from existing containers
//! (« Regrouper »), taking it apart, actions on all its containers, its ceilings.
//! Shared by the web panel and the admin MCP server, like `ops`.

use crate::{db, docker, ops, AppState};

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
    (members.iter().map(|m| mem_of(st, m)).sum(), members.iter().map(|m| cpus_of(st, m)).sum())
}

/// May `container` (new, or one of its containers) get these limits (None = the default)
/// without the project's containers adding up above its ceilings?
pub fn check_caps(st: &AppState, stack: &str, container: &str, memory_mb: Option<i64>, cpus: Option<f64>) -> R<()> {
    let (s, members) = load(st, stack)?;
    let others: Vec<db::Project> = members.into_iter().filter(|m| m.name != container).collect();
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

/// Makes a project of several containers from existing containers (projects of one container,
/// a stack imported from a docker-compose.yml before projects held several). Nothing is
/// recreated: each container joins the project's network live, under its short name.
pub async fn regroup(st: &AppState, name: &str, members: &[String], actor: &str) -> R<db::Stack> {
    let name = name.trim();
    ops::valid_name(name)?;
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
        if db::get_project(&c, name).ok().flatten().is_some() && !chosen.iter().any(|p| p.name == name) {
            return Err(format!("le projet {name} existe déjà"));
        }
    }
    let stack = db::Stack {
        name: name.to_string(),
        description: chosen.iter().map(|p| p.description.clone()).find(|d| !d.is_empty()).unwrap_or_default(),
        entry: None,
        memory_mb: None,
        cpus: None,
        created_at: db::now(),
    };
    let names: Vec<String> = chosen.iter().map(|p| p.name.clone()).collect();
    {
        let c = st.db.lock().unwrap();
        db::save_stack(&c, &stack).map_err(internal)?;
        for p in chosen.iter_mut() {
            p.stack = Some(name.to_string());
            // The project's network replaces the links between its containers.
            p.links.retain(|l| !names.contains(l));
            db::save_project(&c, p).map_err(internal)?;
        }
        // Rights stay per project: a profile that had every one of these containers has the
        // project. One that had only some keeps those.
        for mut prof in db::profiles(&c) {
            if !prof.admin && !prof.all_projects && names.iter().all(|n| prof.projects.contains(n)) {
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
    db::audit(&st.db.lock().unwrap(), actor, "stack.create", &format!("{name} ({})", names.join(", ")));
    Ok(stack)
}

/// Takes a project of several containers apart: each container becomes a project of its own,
/// linked to the others (they still reach each other by name), and nothing is deleted.
pub async fn ungroup(st: &AppState, name: &str, actor: &str) -> R<()> {
    let (_, members) = load(st, name)?;
    let names: Vec<String> = members.iter().map(|p| p.name.clone()).collect();
    {
        let c = st.db.lock().unwrap();
        for p in &members {
            let mut p = p.clone();
            if p.alias.is_none() && p.short_name() != p.name {
                p.alias = Some(p.short_name().to_string());
            }
            p.stack = None;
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
    let _ = db::delete_stack(&st.db.lock().unwrap(), name);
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
    v.sort_by_key(|p| (!p.is_database(), Some(p.name.as_str()) == entry, p.name.clone()));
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
    db::audit(&st.db.lock().unwrap(), actor, &format!("stack.{label}"), name);
    if failed.is_empty() { Ok(()) } else { Err(failed.join(" · ")) }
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

/// Ceilings for the whole project (None = none). Refused below what its containers already have.
pub fn set_caps(st: &AppState, name: &str, memory_mb: Option<i64>, cpus: Option<f64>, actor: &str) -> R<()> {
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
    db::audit(&c, actor, "stack.resources", &format!("{name} : RAM {} Mo, CPU {}", show(memory_mb.map(|m| m.to_string())), show(cpus.map(|c| c.to_string()))));
    Ok(())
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
        let m = members.iter().find(|m| m.name == e || m.short_name() == e).ok_or_else(|| format!("{e} n'est pas un conteneur de {name}"))?;
        if m.first_http().is_none() {
            return Err(format!("{e} n'a pas de port web : il ne peut pas servir l'adresse du projet"));
        }
        s.entry = Some(m.name.clone());
    } else {
        s.entry = None;
    }
    let c = st.db.lock().unwrap();
    db::save_stack(&c, &s).map_err(internal)?;
    db::audit(&c, actor, "stack.entry", &format!("{name} → {}", s.entry.as_deref().unwrap_or("auto")));
    Ok(())
}

/// A path such as "/api": a slash, then letters, digits, "-", "_", "." and "/" (no "..", no
/// final slash), 64 characters at most. "/" itself is the entry container's.
pub fn normalize_path(input: &str) -> R<String> {
    let t = input.trim();
    let p = format!("/{}", t.trim_start_matches('/')).trim_end_matches('/').to_ascii_lowercase();
    let ok = p.len() > 1 && p.len() <= 64 && !p.contains("..") && !p.contains("//")
        && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if ok { Ok(p) } else { Err(format!("chemin invalide : {input} (par ex. /api)")) }
}

/// Serves `container`'s web `port` (None = its first) on a path of the project's address.
pub fn add_route(st: &AppState, stack: &str, path: &str, container: &str, port: Option<u16>, strip: bool, actor: &str) -> R<db::Route> {
    let path = normalize_path(path)?;
    let (_, members) = load(st, stack)?;
    let m = members
        .iter()
        .find(|m| m.name == container || m.short_name() == container)
        .ok_or_else(|| format!("{container} n'est pas un conteneur de {stack}"))?;
    let port = match port {
        Some(p) if m.http_ports().any(|x| x.container == p) => p,
        Some(p) => return Err(format!("le port {p} n'est pas un port web de {}", m.short_name())),
        None => m.first_http().map(|x| x.container).ok_or_else(|| format!("{} n'a pas de port web", m.short_name()))?,
    };
    let r = db::Route { stack: stack.to_string(), path, project: m.name.clone(), port, strip };
    let c = st.db.lock().unwrap();
    if db::routes_of(&c, stack).iter().any(|x| x.path == r.path) {
        return Err(format!("{} est déjà utilisé dans {stack}", r.path));
    }
    db::add_route(&c, &r).map_err(internal)?;
    db::audit(&c, actor, "stack.route-add", &format!("{stack}{} → {}:{port}", r.path, m.short_name()));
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
pub fn former_piles(projects: &[db::Project], taken: &dyn Fn(&str) -> bool) -> Vec<(String, Vec<String>)> {
    let mut piles: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for p in projects.iter().filter(|p| p.stack.is_none()) {
        let Some(a) = p.alias.as_deref().filter(|a| !a.is_empty()) else { continue };
        let Some(pile) = p.name.strip_suffix(a).and_then(|r| r.strip_suffix('-')).filter(|r| !r.is_empty()) else { continue };
        piles.entry(pile.to_string()).or_default().push(p.name.clone());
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
        }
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
        assert_eq!(piles, vec![("shop".to_string(), vec!["shop-db".to_string(), "shop-web".to_string()])]);
    }

    #[test]
    fn paths() {
        assert_eq!(super::normalize_path("api/").unwrap(), "/api");
        assert_eq!(super::normalize_path("/Docs/v1").unwrap(), "/docs/v1");
        for bad in ["/", "", "/a/../b", "/a b", "/a//b"] {
            assert!(super::normalize_path(bad).is_err(), "{bad}");
        }
        let r = |path: &str, strip| db::Route { stack: "s".into(), path: path.into(), project: "s-api".into(), port: 8080, strip };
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
        let ps = vec![proj("s-web", None, "custom"), proj("s-db", None, "postgres"), proj("s-api", None, "custom")];
        assert_eq!(super::start_order(&ps, Some("s-web")), ["s-db", "s-api", "s-web"]);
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
        db::save_stack(&c, &db::Stack { name: "shop".into(), created_at: 1, ..Default::default() }).unwrap();
        assert_eq!(db::name_in_use(&c, "shop"), Some("stack"));
        assert_eq!(db::name_in_use(&c, "blog"), Some("container"));
        assert_eq!(db::name_in_use(&c, "free"), None);
        assert_eq!(db::stack_members(&c, "shop").len(), 2);
        let id = db::save_profile(&c, &db::Profile { name: "dev".into(), projects: vec!["shop".into()], ..Default::default() }).unwrap();
        let p = db::profile(&c, id).unwrap();
        assert!(p.sees("shop") && p.sees("shop-web") && p.sees("shop-db"));
        assert!(!p.sees("blog"));
        // Taken apart: the containers are projects of their own again.
        db::delete_stack(&c, "shop").unwrap();
        assert!(db::get_project(&c, "shop-web").unwrap().unwrap().stack.is_none());
        assert!(!db::profile(&c, id).unwrap().sees("shop-web"));
    }

    #[test]
    fn the_entry_is_a_web_container() {
        let mut api = proj("s-api", None, "custom");
        api.ports = vec![db::PortMap { container: 8080, host: 20001, tcp: false, udp: false }];
        let mut web = proj("s-web", None, "custom");
        web.stack = Some("s".into());
        web.ports = vec![db::PortMap { container: 3000, host: 20000, tcp: false, udp: false }];
        let dbp = proj("s-db", None, "postgres");
        let s = db::Stack { name: "s".into(), ..Default::default() };
        let members = vec![api.clone(), dbp, web];
        assert_eq!(db::stack_entry(&s, &members).unwrap().name, "s-web");
        let chosen = db::Stack { entry: Some("s-api".into()), ..s };
        assert_eq!(db::stack_entry(&chosen, &members).unwrap().name, "s-api");
    }
}
