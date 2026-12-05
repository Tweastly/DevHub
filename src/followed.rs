//! Containers created outside DevHub that it follows in a project (« Suivre »): nothing is
//! made again. They show in the project (and to the profiles that see it), DevHub starts and
//! stops them, shows their logs, opens a terminal and changes their CPU and RAM limits live,
//! and puts them on the project's network under their short name ("db"). Whatever made them
//! (compose, a script) still owns them. Taking one over for good is `takeover`.

use crate::{db, docker, AppState};

type R<T> = Result<T, String>;

/// May `who` do `need` on a container created outside DevHub, followed in `project` (if
/// any)? Administrators always; others through the project, as for its own containers.
pub fn allowed(who: &db::Profile, project: Option<&str>, need: crate::auth::Need) -> bool {
    use crate::auth::Need;
    who.admin
        || project.is_some_and(|p| match need {
            Need::See => who.sees(p),
            Need::Manage => who.manages(p),
            Need::Shell => who.shell(p),
        })
}

/// The network a followed container joins: its project's (several containers) or, for a
/// project of one container, that container's own network, where it answers to its name.
pub fn network_for(st: &AppState, project: &str) -> Option<String> {
    let c = st.db.lock().unwrap();
    if db::get_stack(&c, project).is_some() {
        Some(docker::stack_network(project))
    } else if db::get_project(&c, project).ok().flatten().is_some() {
        Some(docker::network_name(project))
    } else {
        None
    }
}

/// Every project a container may be followed in: projects of several containers, and projects
/// of one container that aren't in one. (name, true for several containers).
pub fn targets(st: &AppState) -> Vec<(String, bool)> {
    let c = st.db.lock().unwrap();
    let mut out: Vec<(String, bool)> = db::list_stacks(&c)
        .into_iter()
        .map(|s| (s.name, true))
        .collect();
    out.extend(
        db::list_projects(&c)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.stack.is_none())
            .map(|p| (p.name, false)),
    );
    out.sort();
    out
}

/// Follows `o` in `project`: shown there, and on its network right away.
pub async fn follow(st: &AppState, o: &docker::Other, project: &str, actor: &str) -> R<()> {
    if !o.attachable() {
        return Err(format!(
            "{} ne peut pas rejoindre un projet : il appartient à DevHub ou à un autre DevHub",
            o.name
        ));
    }
    let net = network_for(st, project).ok_or_else(|| format!("projet introuvable : {project}"))?;
    if o.networks.iter().any(|n| n == "host") {
        return Err(format!("{} est sur le réseau du serveur (network_mode: host) : il joint déjà tout, il ne peut pas rejoindre le réseau d'un projet", o.name));
    }
    let before = db::followed_in(&st.db.lock().unwrap(), &o.name);
    db::follow(&st.db.lock().unwrap(), &o.name, project).map_err(|e| format!("{e:#}"))?;
    if let Some(old) = before
        .as_deref()
        .filter(|b| *b != project)
        .and_then(|b| network_for(st, b))
    {
        docker::leave_named(&st.docker, &o.id, &old).await;
    }
    // The network of a project of one container exists once its container does.
    if let Err(e) = docker::ensure_network(&st.docker, &net)
        .await
        .and(docker::join_named(&st.docker, &o.id, &net, &aliases(o)).await)
    {
        tracing::warn!("{} : réseau {net} non rejoint ({e:#})", o.name);
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "container.follow",
        &format!("{} → {project}", o.name),
    );
    Ok(())
}

/// Stops following it: off the project and its network, as before.
pub async fn unfollow(st: &AppState, o: &docker::Other, actor: &str) {
    let project = db::followed_in(&st.db.lock().unwrap(), &o.name);
    if let Some(net) = project.as_deref().and_then(|p| network_for(st, p)) {
        docker::leave_named(&st.docker, &o.id, &net).await;
    }
    db::unfollow(&st.db.lock().unwrap(), &o.name);
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "container.unfollow",
        &format!("{} ({})", o.name, project.unwrap_or_default()),
    );
}

/// Its names on the project's network: its short name, and its own name.
fn aliases(o: &docker::Other) -> Vec<String> {
    let mut a = vec![o.short_name().to_string()];
    if o.name != a[0] {
        a.push(o.name.clone());
    }
    a
}

/// What to change so each followed container is on its project's network, and on no other
/// network of DevHub: (container, networks to join, networks to leave). A container made
/// again by compose, a project renamed or taken apart, are caught up this way. Containers
/// not followed are left as they are (one may have been put on a project's network by hand).
pub fn drift(
    others: &[docker::Other],
    followed: &[(String, String)],
    net_of: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut out = Vec::new();
    for o in others
        .iter()
        .filter(|o| o.attachable() && o.state == "running")
    {
        let Some((_, project)) = followed.iter().find(|(c, _)| *c == o.name) else {
            continue;
        };
        let target = net_of(project);
        let join: Vec<String> = target
            .iter()
            .filter(|t| !o.networks.contains(t))
            .cloned()
            .collect();
        let leave: Vec<String> = o
            .networks
            .iter()
            .filter(|n| docker::is_devhub_network(n) && Some(*n) != target.as_ref())
            .cloned()
            .collect();
        if !join.is_empty() || !leave.is_empty() {
            out.push((o.name.clone(), join, leave));
        }
    }
    out
}

/// Applies `drift` (called by the stats collector, with the containers it just listed).
pub async fn reconcile(st: &AppState, others: &[docker::Other]) {
    let followed = db::followed(&st.db.lock().unwrap());
    if followed.is_empty() {
        return;
    }
    for (name, join, leave) in drift(others, &followed, &|p| network_for(st, p)) {
        let Some(o) = others.iter().find(|o| o.name == name) else {
            continue;
        };
        for n in &leave {
            docker::leave_named(&st.docker, &o.id, n).await;
        }
        for n in &join {
            if let Err(e) = docker::join_named(&st.docker, &o.id, n, &aliases(o)).await {
                tracing::warn!("{name} : réseau {n} non rejoint ({e:#})");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docker::{Other, OtherKind};

    fn other(name: &str, kind: OtherKind, nets: &[&str]) -> Other {
        Other {
            id: name.into(),
            name: name.into(),
            image: "postgres:16".into(),
            state: "running".into(),
            created: 0,
            ports: Vec::new(),
            kind,
            networks: nets.iter().map(|n| n.to_string()).collect(),
            service: Some("db".into()),
        }
    }

    #[test]
    fn followed_containers_follow_their_project_network() {
        let others = vec![
            other(
                "shop-db-1",
                OtherKind::Compose("shop".into()),
                &["shop_default"],
            ),
            other("old-1", OtherKind::Plain, &["bridge", "devhub-net-gone"]),
            other(
                "devhub-updater",
                OtherKind::Helper("mise à jour"),
                &["devhub-net-x"],
            ),
            other("ok-1", OtherKind::Plain, &["bridge", "devhub-stack-blog"]),
            other(
                "by-hand-1",
                OtherKind::Plain,
                &["bridge", "devhub-net-shop"],
            ),
        ];
        let followed = vec![
            ("shop-db-1".to_string(), "shop".to_string()),
            ("ok-1".to_string(), "blog".to_string()),
            ("old-1".to_string(), "renamed".to_string()),
        ];
        let net_of = |p: &str| {
            Some(if p == "blog" {
                docker::stack_network(p)
            } else {
                docker::network_name(p)
            })
        };
        let d = drift(&others, &followed, &net_of);
        // Joins its project's network, and leaves the one of the project's former name;
        // DevHub's helpers, containers already in place and those not followed stay as they are.
        assert_eq!(
            d,
            vec![
                (
                    "shop-db-1".to_string(),
                    vec!["devhub-net-shop".to_string()],
                    vec![]
                ),
                (
                    "old-1".to_string(),
                    vec!["devhub-net-renamed".to_string()],
                    vec!["devhub-net-gone".to_string()]
                ),
            ]
        );
    }

    #[test]
    fn devhub_networks() {
        assert!(docker::is_devhub_network("devhub-net-shop"));
        assert!(docker::is_devhub_network("devhub-stack-shop"));
        assert!(!docker::is_devhub_network("shop_default"));
        assert!(!docker::is_devhub_network("devhub-data"));
    }
}
