//! Networks and network configurations made from the Réseau page.
//!
//! A shared network (`db::SharedNet`, Docker network `devhub-lan-<name>`) is one the projects
//! chosen join, to reach each other by their names, besides their own networks. Membership
//! is kept in `Project.networks`, so a recreated container joins it again (`docker::create`).
//! Isolation stays the rule: only the projects added to it are on it.
//!
//! A network configuration (`db::NetPreset`) is a named set of settings applied to a project
//! in one go: public or private, automatic address, ports to open, shared networks, linked
//! projects. It is applied once: changing it later doesn't change the projects it was
//! applied to.
//!
//! Who makes them: every profile that manages projects (`builds`). A shared network is
//! deleted by an administrator, or by a profile that manages every project on it.

use crate::{db, docker, ops, AppState};

type R<T> = Result<T, String>;

/// A message built in each language (its words move around the name).
pub fn say(fr: String, en: String) -> String {
    if crate::i18n::en() {
        en
    } else {
        fr
    }
}

/// Creates shared networks and configurations: administrators and profiles that manage projects.
pub fn builds(p: &db::Profile) -> bool {
    p.admin || p.can_manage
}

/// Deletes a shared network: an administrator, or a builder who manages all its projects.
pub fn may_delete(p: &db::Profile, members: &[String]) -> bool {
    p.admin || (builds(p) && members.iter().all(|m| p.manages(m)))
}

/// The ports of a configuration, from the form ("3000, 25565/tcp"), in the ports field syntax.
pub fn port_specs(text: &str) -> R<Vec<String>> {
    let v = ops::parse_ports(text)?;
    Ok(v.iter()
        .map(|s| {
            db::PortMap {
                container: s.container,
                host: 0,
                tcp: s.tcp,
                udp: s.udp,
                ..Default::default()
            }
            .spec()
        })
        .collect())
}

/// A shared network's name: lowercase letters, digits and dashes, starting with a letter,
/// as it becomes part of the Docker network's name.
pub fn valid_network_name(name: &str) -> R<()> {
    let ok = (1..=30).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err("Nom de réseau invalide : minuscules, chiffres et tirets (30 au plus), en commençant par une lettre.".into())
    }
}

/// A configuration's name: any text, kept short.
pub fn valid_preset_name(name: &str) -> R<()> {
    let n = name.chars().count();
    if n == 0 || n > 40 {
        Err("Donne un nom à la configuration (40 caractères au plus).".into())
    } else {
        Ok(())
    }
}

/// The projects on a shared network.
pub fn members(projects: &[db::Project], name: &str) -> Vec<String> {
    let net = docker::lan_network(name);
    projects
        .iter()
        .filter(|p| p.networks.iter().any(|x| x.network == net))
        .map(|p| p.name.clone())
        .collect()
}

/// `input` is its free name (« Base commune »): its identifier (in the Docker network's name)
/// is made from it, free among the shared networks. Returns it.
pub async fn create(
    st: &AppState,
    input: &str,
    description: &str,
    actor: &str,
) -> R<db::SharedNet> {
    let existing = db::shared_networks(&st.db.lock().unwrap());
    // The name, checked and tidied; the identifier starts with a letter: « 2024 » → « reseau-2024 ».
    let (_, title) = crate::ops::ident_for(input, "reseau", 30, |_| false)?;
    let from = if crate::ops::slug(&title, 30).starts_with(|c: char| c.is_ascii_lowercase()) {
        title.clone()
    } else {
        format!("reseau {title}")
    };
    let (name, _) = crate::ops::ident_for(&from, "reseau", 30, |id| {
        valid_network_name(id).is_err() || existing.iter().any(|n| n.name == id)
    })?;
    docker::ensure_network(&st.docker, &docker::lan_network(&name))
        .await
        .map_err(|e| format!("{e:#}"))?;
    let c = st.db.lock().unwrap();
    let net = db::SharedNet {
        name: name.clone(),
        description: description.trim().to_string(),
        created_at: db::now(),
        title: crate::ops::title_for(&name, &title),
    };
    db::add_shared_network(&c, &net).map_err(|e| format!("{e:#}"))?;
    db::audit(&c, actor, "network.create", &name);
    Ok(net)
}

/// Takes every project off the network, then removes it. The configurations that named it
/// forget it.
pub async fn delete(st: &AppState, name: &str, actor: &str) -> R<()> {
    let projects = db::list_projects(&st.db.lock().unwrap()).unwrap_or_default();
    for p in members(&projects, name) {
        leave(st, name, &p, actor).await?;
    }
    let net = docker::lan_network(name);
    // Containers put on it outside DevHub leave it too, so it can go.
    if let Ok(n) = st.docker.inspect_network::<String>(&net, None).await {
        for c in n
            .containers
            .unwrap_or_default()
            .into_values()
            .filter_map(|c| c.name)
        {
            docker::leave_named(&st.docker, &c, &net).await;
        }
    }
    let _ = st.docker.remove_network(&net).await;
    let c = st.db.lock().unwrap();
    for mut p in db::net_presets(&c)
        .into_iter()
        .filter(|p| p.networks.iter().any(|n| n == name))
    {
        p.networks.retain(|n| n != name);
        let _ = db::save_net_preset(&c, &p);
    }
    db::remove_shared_network(&c, name).map_err(|e| format!("{e:#}"))?;
    db::audit(&c, actor, "network.delete", name);
    Ok(())
}

/// Puts `project` on the network, live when its container exists (else at its creation).
pub async fn join(st: &AppState, name: &str, project: &str, actor: &str) -> R<()> {
    if !db::shared_networks(&st.db.lock().unwrap())
        .iter()
        .any(|n| n.name == name)
    {
        return Err(say(
            format!("réseau introuvable : {name}"),
            format!("network not found: {name}"),
        ));
    }
    let mut p = ops::load(st, project)?;
    let net = docker::lan_network(name);
    if p.networks.iter().any(|x| x.network == net) {
        return Err(say(
            format!("{project} est déjà sur le réseau {name}."),
            format!("{project} is already on the network {name}."),
        ));
    }
    p.networks.push(db::ExtraNet {
        network: net.clone(),
        aliases: docker::lan_aliases(&p),
    });
    {
        let c = st.db.lock().unwrap();
        db::save_project(&c, &p).map_err(|e| format!("{e:#}"))?;
        db::audit(&c, actor, "network.join", &format!("{project} → {name}"));
    }
    if docker::state(&st.docker, project).await != "absent" {
        docker::ensure_network(&st.docker, &net)
            .await
            .map_err(|e| format!("{e:#}"))?;
        docker::join_named(
            &st.docker,
            &docker::container_name(project),
            &net,
            &docker::lan_aliases(&p),
        )
        .await
        .map_err(|e| format!("{e:#}"))?;
    }
    Ok(())
}

pub async fn leave(st: &AppState, name: &str, project: &str, actor: &str) -> R<()> {
    let mut p = ops::load(st, project)?;
    let net = docker::lan_network(name);
    p.networks.retain(|x| x.network != net);
    {
        let c = st.db.lock().unwrap();
        db::save_project(&c, &p).map_err(|e| format!("{e:#}"))?;
        db::audit(&c, actor, "network.leave", &format!("{project} ← {name}"));
    }
    docker::leave_named(&st.docker, &docker::container_name(project), &net).await;
    Ok(())
}

/// What applying `preset` to `p` changes, in order: (change, description). Nothing for what
/// is already so; a project linked to itself or a missing one is left out.
pub fn plan(preset: &db::NetPreset, p: &db::Project, projects: &[db::Project]) -> Vec<Step> {
    let mut out = Vec::new();
    if let Some(public) = preset.public.filter(|v| *v != p.public) {
        out.push(Step::Public(public));
    }
    if let Some(auto) = preset.auto_domain.filter(|v| *v != p.auto_domain) {
        out.push(Step::AutoDomain(auto));
    }
    let has: Vec<String> = p.ports.iter().map(|m| m.spec()).collect();
    let open: Vec<String> = preset
        .ports
        .iter()
        .filter(|s| !has.contains(s))
        .cloned()
        .collect();
    if !open.is_empty() {
        out.push(Step::Ports(open));
    }
    for n in &preset.networks {
        if !p
            .networks
            .iter()
            .any(|x| x.network == docker::lan_network(n))
        {
            out.push(Step::Join(n.clone()));
        }
    }
    for t in &preset.links {
        if t != &p.name && !p.links.contains(t) && projects.iter().any(|o| &o.name == t) {
            out.push(Step::Link(t.clone()));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Public(bool),
    AutoDomain(bool),
    /// Ports to add to the project's own.
    Ports(Vec<String>),
    Join(String),
    Link(String),
}

/// Applies a configuration to a project; returns how many changes it made.
pub async fn apply(st: &AppState, preset: &db::NetPreset, project: &str, actor: &str) -> R<usize> {
    let p = ops::load(st, project)?;
    let projects = db::list_projects(&st.db.lock().unwrap()).unwrap_or_default();
    let steps = plan(preset, &p, &projects);
    // The ports first checked with the project's own, before anything changes.
    let ports = match steps.iter().find_map(|s| {
        if let Step::Ports(v) = s {
            Some(v)
        } else {
            None
        }
    }) {
        Some(add) => {
            let all: Vec<String> = p
                .ports
                .iter()
                .map(|m| m.spec())
                .chain(add.iter().cloned())
                .collect();
            Some(
                ops::parse_ports(&all.join(","))
                    .map_err(|e| say(format!("{project} : {e}"), format!("{project}: {e}")))?,
            )
        }
        None => None,
    };
    for s in &steps {
        match s {
            Step::Public(v) => ops::apply(st, project, ops::Change::SetPublic(*v), actor).await?,
            Step::AutoDomain(v) => {
                ops::apply(st, project, ops::Change::AutoDomain(*v), actor).await?
            }
            Step::Ports(_) => {
                ops::apply(
                    st,
                    project,
                    ops::Change::Ports(ports.clone().unwrap_or_default()),
                    actor,
                )
                .await?
            }
            Step::Join(n) => join(st, n, project, actor).await?,
            Step::Link(t) => {
                ops::apply(
                    st,
                    project,
                    ops::Change::Link {
                        target: t.clone(),
                        env: preset.link_env,
                    },
                    actor,
                )
                .await?
            }
        }
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "network.preset-apply",
        &format!("{} → {project}", preset.name),
    );
    Ok(steps.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::tests::row;

    #[test]
    fn names() {
        assert!(valid_network_name("backend").is_ok());
        assert!(valid_network_name("app-2").is_ok());
        for bad in ["", "Backend", "2app", "a_b", "app-", "a b", &"a".repeat(31)] {
            assert!(valid_network_name(bad).is_err(), "{bad}");
        }
        assert!(valid_preset_name("Site public + base").is_ok());
        assert!(valid_preset_name("").is_err() && valid_preset_name(&"x".repeat(41)).is_err());
    }

    #[test]
    fn a_configuration_changes_only_what_differs() {
        let mut p = row("site");
        p.public = true;
        p.links = vec!["pg".into()];
        p.networks = vec![db::ExtraNet {
            network: docker::lan_network("front"),
            aliases: vec![],
        }];
        let projects = vec![p.clone(), row("pg"), row("cache")];
        let preset = db::NetPreset {
            name: "Interne".into(),
            public: Some(false),
            auto_domain: None,
            networks: vec!["front".into(), "back".into()],
            links: vec!["pg".into(), "cache".into(), "site".into(), "gone".into()],
            ..Default::default()
        };
        assert_eq!(
            plan(&preset, &p, &projects),
            vec![
                Step::Public(false),
                Step::Join("back".into()),
                Step::Link("cache".into())
            ]
        );
        assert_eq!(members(&projects, "front"), vec!["site".to_string()]);
        // Already so: nothing to do.
        let same = db::NetPreset {
            public: Some(true),
            networks: vec!["front".into()],
            ..Default::default()
        };
        assert!(plan(&same, &p, &projects).is_empty());
        // Ports: only those missing are added.
        p.ports = vec![db::PortMap {
            container: 3000,
            host: 20000,
            tcp: false,
            udp: false,
            ..Default::default()
        }];
        let ports = db::NetPreset {
            ports: port_specs("3000, 25565/TCP").unwrap(),
            ..Default::default()
        };
        assert_eq!(
            ports.ports,
            vec!["3000".to_string(), "25565/tcp".to_string()]
        );
        assert_eq!(
            plan(&ports, &p, &projects),
            vec![Step::Ports(vec!["25565/tcp".into()])]
        );
        assert!(port_specs("80, 80").is_err() && port_specs("x").is_err());
    }

    #[test]
    fn who_makes_and_deletes() {
        let admin = db::Profile {
            admin: true,
            ..Default::default()
        };
        let maker = db::Profile {
            can_manage: true,
            projects: vec!["site".into(), "api".into()],
            ..Default::default()
        };
        let viewer = db::Profile {
            projects: vec!["site".into()],
            ..Default::default()
        };
        assert!(builds(&admin) && builds(&maker) && !builds(&viewer));
        let mine = ["site".to_string(), "api".to_string()];
        let shared = ["site".to_string(), "pg".to_string()];
        assert!(may_delete(&maker, &mine) && may_delete(&maker, &[]));
        assert!(
            !may_delete(&maker, &shared),
            "a project it doesn't manage is on it"
        );
        assert!(may_delete(&admin, &shared) && !may_delete(&viewer, &[]));
    }

    #[test]
    fn stored_and_read_back() {
        let c = db::open(":memory:").unwrap();
        let p = db::NetPreset {
            name: "Site public".into(),
            public: Some(true),
            auto_domain: Some(true),
            networks: vec!["front".into()],
            ..Default::default()
        };
        db::save_net_preset(&c, &p).unwrap();
        assert_eq!(db::net_preset(&c, "Site public"), Some(p.clone()));
        db::save_net_preset(
            &c,
            &db::NetPreset {
                description: "changée".into(),
                ..p.clone()
            },
        )
        .unwrap();
        assert_eq!(db::net_presets(&c).len(), 1, "same name replaces");
        db::add_shared_network(
            &c,
            &db::SharedNet {
                name: "front".into(),
                description: String::new(),
                created_at: 1,
                title: String::new(),
            },
        )
        .unwrap();
        assert!(db::add_shared_network(
            &c,
            &db::SharedNet {
                name: "front".into(),
                description: String::new(),
                created_at: 2,
                title: String::new()
            }
        )
        .is_err());
        assert_eq!(db::shared_networks(&c).len(), 1);
        assert_eq!(
            docker::lan_name(&docker::lan_network("front")),
            Some("front")
        );
        assert!(docker::is_devhub_network(&docker::lan_network("front")));
    }
}
