//! Taking over a container created outside DevHub (« Reprendre »): DevHub makes it again as
//! one of its own, with the same image, variables, command, ports, data and networks, then
//! removes the old one. After that, everything about it changes from DevHub like any project.
//!
//! The data is copied into DevHub's volumes (a named volume, or a folder of the server: nothing
//! of DevHub lives outside Docker); the old volumes and folders stay as they were, untouched.
//! A container of a docker compose project: only that container goes, the compose file and
//! the other services stay, and its page warns that `docker compose up` would make it again.

use crate::{db, docker, ops, AppState};
use bollard::models::ContainerCreateBody;
use bollard::models::{ContainerInspectResponse, HostConfig, ImageInspect};
use bollard::query_parameters::{
    CreateContainerOptions, RemoveContainerOptions, StopContainerOptions, WaitContainerOptions,
};
use futures_util::StreamExt;
use std::collections::{BTreeMap, HashMap};

type R<T> = Result<T, String>;

/// What Docker says of the container (and of its image), in plain values.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub name: String,
    pub image: String,
    pub env: Vec<String>,
    pub cmd: Vec<String>,
    pub entrypoint: Vec<String>,
    pub user: String,
    pub working_dir: String,
    pub image_env: Vec<String>,
    pub image_cmd: Vec<String>,
    pub image_entrypoint: Vec<String>,
    pub image_user: String,
    pub image_working_dir: String,
    /// (server address, server port, container port, protocol).
    pub ports: Vec<(String, u16, u16, String)>,
    /// (bind = a folder of the server, else a volume; its name or path; where it is mounted).
    pub mounts: Vec<(bool, String, String)>,
    /// Mounts that are neither (tmpfs…): where.
    pub other_mounts: Vec<String>,
    pub networks: Vec<(String, Vec<String>)>,
    pub network_mode: String,
    pub restart: String,
    pub memory: i64,
    pub nano_cpus: i64,
    pub privileged: bool,
    pub cap_add: Vec<String>,
    pub devices: usize,
    pub extra_hosts: usize,
    /// (compose project, service).
    pub compose: Option<(String, String)>,
}

impl Seen {
    pub fn from_inspect(i: &ContainerInspectResponse, image: Option<&ImageInspect>) -> Seen {
        let cfg = i.config.clone().unwrap_or_default();
        let hc = i.host_config.clone().unwrap_or_default();
        let img = image.and_then(|m| m.config.clone()).unwrap_or_default();
        let labels = cfg.labels.clone().unwrap_or_default();
        let mut ports = Vec::new();
        for (key, binds) in hc.port_bindings.clone().unwrap_or_default() {
            let (num, proto) = key.split_once('/').unwrap_or((key.as_str(), "tcp"));
            let Ok(container) = num.parse::<u16>() else {
                continue;
            };
            for b in binds.unwrap_or_default() {
                let Some(host) = b.host_port.as_deref().and_then(|h| h.parse::<u16>().ok()) else {
                    continue;
                };
                let ip = b.host_ip.unwrap_or_default();
                // Docker lists a port once per address family.
                if !ports
                    .iter()
                    .any(|(_, h, c, p): &(String, u16, u16, String)| {
                        *h == host && *c == container && p == proto
                    })
                {
                    ports.push((ip, host, container, proto.to_string()));
                }
            }
        }
        ports.sort_by_key(|p| (p.2, p.3.clone()));
        let mut mounts = Vec::new();
        let mut other_mounts = Vec::new();
        for m in i.mounts.clone().unwrap_or_default() {
            let dest = m.destination.clone().unwrap_or_default();
            match m.typ.as_deref() {
                Some("bind") => mounts.push((true, m.source.clone().unwrap_or_default(), dest)),
                Some("volume") => mounts.push((false, m.name.clone().unwrap_or_default(), dest)),
                _ => other_mounts.push(dest),
            }
        }
        mounts.sort_by(|a, b| a.2.cmp(&b.2));
        let mut networks: Vec<(String, Vec<String>)> = i
            .network_settings
            .as_ref()
            .and_then(|n| n.networks.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|(n, e)| (n, e.aliases.unwrap_or_default()))
            .collect();
        networks.sort();
        Seen {
            name: i
                .name
                .clone()
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_string(),
            image: cfg.image.clone().unwrap_or_default(),
            env: cfg.env.clone().unwrap_or_default(),
            cmd: cfg.cmd.clone().unwrap_or_default(),
            entrypoint: cfg.entrypoint.clone().unwrap_or_default(),
            user: cfg.user.clone().unwrap_or_default(),
            working_dir: cfg.working_dir.clone().unwrap_or_default(),
            image_env: img.env.unwrap_or_default(),
            image_cmd: img.cmd.unwrap_or_default(),
            image_entrypoint: img.entrypoint.unwrap_or_default(),
            image_user: img.user.unwrap_or_default(),
            image_working_dir: img.working_dir.unwrap_or_default(),
            ports,
            mounts,
            other_mounts,
            networks,
            network_mode: hc.network_mode.clone().unwrap_or_default(),
            restart: hc
                .restart_policy
                .as_ref()
                .and_then(|r| r.name)
                .map(|n| n.to_string())
                .unwrap_or_default(),
            memory: hc.memory.unwrap_or(0),
            nano_cpus: hc.nano_cpus.unwrap_or(0),
            privileged: hc.privileged.unwrap_or(false),
            cap_add: hc.cap_add.clone().unwrap_or_default(),
            devices: hc.devices.as_ref().map_or(0, Vec::len),
            extra_hosts: hc.extra_hosts.as_ref().map_or(0, Vec::len),
            compose: labels.get("com.docker.compose.project").map(|p| {
                (
                    p.clone(),
                    labels
                        .get("com.docker.compose.service")
                        .cloned()
                        .unwrap_or_default(),
                )
            }),
        }
    }
}

/// A port the old container published on the server.
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub host: u16,
    pub container: u16,
    pub udp: bool,
    /// Only on the server itself (127.0.0.1): not open to the Internet.
    pub local: bool,
}

impl Port {
    /// Its field in the form: "5432/tcp".
    pub fn key(&self) -> String {
        format!(
            "{}/{}",
            self.container,
            if self.udp { "udp" } else { "tcp" }
        )
    }
}

/// What a published port becomes under DevHub.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PortChoice {
    /// Open on the server as before (same port when it is free).
    Public,
    /// An HTTPS address of DevHub (its subdomain, or its port without a domain).
    Web,
    /// Not published: the project's containers still reach it on their network.
    Closed,
}

impl PortChoice {
    pub fn parse(s: &str) -> Option<PortChoice> {
        match s {
            "public" => Some(PortChoice::Public),
            "web" => Some(PortChoice::Web),
            "close" => Some(PortChoice::Closed),
            _ => None,
        }
    }
    pub fn default_for(p: &Port) -> PortChoice {
        if p.local {
            PortChoice::Closed
        } else {
            PortChoice::Public
        }
    }
}

/// What DevHub would make of the container.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// The name it proposes (a-z, 0-9, -).
    pub name: String,
    pub image: String,
    pub env: BTreeMap<String, String>,
    pub command: Vec<String>,
    pub entrypoint: Vec<String>,
    pub ports: Vec<Port>,
    /// (bind = a folder of the server; its name or path; where it is mounted).
    pub mounts: Vec<(bool, String, String)>,
    pub networks: Vec<db::ExtraNet>,
    pub memory_mb: Option<i64>,
    pub cpus: Option<f64>,
    pub autostart: bool,
    pub compose: Option<(String, String)>,
    /// Settings DevHub doesn't keep (it can't give them to its containers).
    pub left: Vec<String>,
    /// Why it can't be taken over at all.
    pub blockers: Vec<String>,
}

/// "Le Fournil_dev.db-1" → "le-fournil-dev-db-1": a project name, 32 characters at most.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_ascii_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if !(c == '-' && (out.is_empty() || out.ends_with('-'))) {
            out.push(c);
        }
    }
    let out: String = out.chars().take(32).collect();
    out.trim_matches('-').to_string()
}

/// A short id ("3f2a9c1b0d4e") Docker adds to a container's names on a network.
fn is_short_id(s: &str) -> bool {
    s.len() == 12 && s.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn plan(s: &Seen) -> Plan {
    let mut left = Vec::new();
    let mut blockers = Vec::new();
    let name = match &s.compose {
        Some((p, sv)) if !sv.is_empty() => slug(&format!("{p}-{sv}")),
        _ => slug(&s.name),
    };
    let name = if name.is_empty() {
        "conteneur".to_string()
    } else {
        name
    };
    // The variables it was given, not those of its image.
    let env: BTreeMap<String, String> = s
        .env
        .iter()
        .filter(|e| !s.image_env.contains(e))
        .filter_map(|e| {
            e.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    // Like `docker run --entrypoint`, a different entrypoint drops the image's command: the
    // container's command then goes with it, whatever it is.
    let (entrypoint, command) = if s.entrypoint != s.image_entrypoint {
        (
            if s.entrypoint.is_empty() {
                vec![String::new()]
            } else {
                s.entrypoint.clone()
            },
            s.cmd.clone(),
        )
    } else {
        (
            Vec::new(),
            if s.cmd != s.image_cmd {
                s.cmd.clone()
            } else {
                Vec::new()
            },
        )
    };
    let ports = s
        .ports
        .iter()
        .map(|(ip, host, container, proto)| Port {
            host: *host,
            container: *container,
            udp: proto == "udp",
            local: ip.starts_with("127.") || ip == "::1",
        })
        .collect();
    match s.network_mode.as_str() {
        "host" => blockers.push("il est sur le réseau du serveur (network_mode: host) : DevHub ne met ses conteneurs que sur leurs propres réseaux".to_string()),
        m if m.starts_with("container:") => blockers.push("il partage le réseau d'un autre conteneur (network_mode: container) : DevHub ne sait pas le refaire".to_string()),
        _ => {}
    }
    for (bind, src, dest) in &s.mounts {
        if *bind && (src.ends_with(".sock") || dest.ends_with(".sock")) {
            blockers.push(format!(
                "il pilote Docker ou un autre service du serveur ({src}) : garde-le en « Suivre »"
            ));
        }
    }
    let mut networks: Vec<db::ExtraNet> = Vec::new();
    for (net, aliases) in &s.networks {
        if matches!(net.as_str(), "bridge" | "host" | "none") || docker::is_devhub_network(net) {
            continue;
        }
        // Its service name first: the one the other services use.
        let service = s
            .compose
            .as_ref()
            .map(|c| c.1.clone())
            .filter(|x| !x.is_empty());
        let mut a: Vec<String> = service.iter().cloned().collect();
        for x in aliases.iter().filter(|x| !is_short_id(x) && !x.is_empty()) {
            if !a.contains(x) {
                a.push(x.clone());
            }
        }
        // The other containers may reach it by its old name, or by its service.
        if !s.name.is_empty() && !a.contains(&s.name) {
            a.push(s.name.clone());
        }
        networks.push(db::ExtraNet {
            network: net.clone(),
            aliases: a,
        });
    }
    if !s.user.is_empty() && s.user != s.image_user {
        left.push(format!(
            "l'utilisateur {} (celui de l'image à la place)",
            s.user
        ));
    }
    if !s.working_dir.is_empty() && s.working_dir != s.image_working_dir {
        left.push(format!(
            "le dossier de travail {} (celui de l'image à la place)",
            s.working_dir
        ));
    }
    if s.privileged {
        left.push("le mode privilégié".to_string());
    }
    if !s.cap_add.is_empty() {
        left.push(format!("les droits ajoutés ({})", s.cap_add.join(", ")));
    }
    if s.devices > 0 {
        left.push("les périphériques du serveur".to_string());
    }
    if s.extra_hosts > 0 {
        left.push("les noms d'hôtes ajoutés (extra_hosts)".to_string());
    }
    for m in &s.other_mounts {
        left.push(format!("le montage temporaire {m}"));
    }
    Plan {
        name,
        image: s.image.clone(),
        env,
        command,
        entrypoint,
        ports,
        mounts: s.mounts.clone(),
        networks,
        memory_mb: (s.memory > 0).then(|| (s.memory / 1_048_576).max(6)),
        cpus: (s.nano_cpus > 0).then(|| (s.nano_cpus as f64 / 1e9 * 100.0).round() / 100.0),
        autostart: !matches!(s.restart.as_str(), "" | "no"),
        compose: s.compose.clone(),
        left,
        blockers,
    }
}

/// A copy to make before the new container starts: from a volume or a folder of the server
/// into one of DevHub's volumes.
#[derive(Clone, Debug, PartialEq)]
pub struct Copy {
    pub bind: bool,
    pub from: String,
    pub to: String,
}

/// Where each mount's data goes for the project `name`: /workspace into its own volume,
/// the others into `devhub-vol-<name>.<folder>`, like the volumes added in its settings.
pub fn volumes(name: &str, plan: &Plan) -> (Vec<db::VolumeMount>, Vec<Copy>) {
    let mut mounts: Vec<db::VolumeMount> = Vec::new();
    let mut copies = Vec::new();
    for (bind, src, dest) in &plan.mounts {
        let dest = dest.trim_end_matches('/');
        let to = if dest == "/workspace" {
            docker::volume_name(name)
        } else {
            let last = slug(dest.rsplit('/').next().unwrap_or(""));
            let base = format!(
                "{}.{}",
                docker::volume_name(name),
                if last.is_empty() {
                    "vol".to_string()
                } else {
                    last
                }
            );
            let v = (1..)
                .map(|i| {
                    if i == 1 {
                        base.clone()
                    } else {
                        format!("{base}-{i}")
                    }
                })
                .find(|n| !mounts.iter().any(|m| &m.volume == n))
                .unwrap();
            mounts.push(db::VolumeMount {
                volume: v.clone(),
                path: dest.to_string(),
            });
            v
        };
        copies.push(Copy {
            bind: *bind,
            from: src.clone(),
            to,
        });
    }
    (mounts, copies)
}

/// One container to take over: the old one, and the project that replaces it.
pub struct Job {
    pub old: docker::Other,
    pub project: db::Project,
    pub copies: Vec<Copy>,
}

/// Where the containers go: a project of their own each, a new project of several containers
/// (a whole compose project), or an existing one.
pub enum Into {
    Own,
    New(String),
    Stack(String),
}

/// Reads what Docker knows of `o`.
pub async fn seen(st: &AppState, o: &docker::Other) -> R<Seen> {
    let info = st
        .docker
        .inspect_container(&o.id, None)
        .await
        .map_err(|e| format!("{e}"))?;
    let image = match info.image.as_deref() {
        Some(id) => st
            .docker
            .inspect_image(id, None::<bollard::query_parameters::InspectImageOptions>)
            .await
            .ok(),
        None => None,
    };
    Ok(Seen::from_inspect(&info, image.as_ref()))
}

/// Checks everything and records the new projects (they show as being built), then takes the
/// containers over in the background, one after the other. `items`: each old container with
/// its project name and the choice made for each of its ports (by `Port::key`).
pub async fn start(
    st: &AppState,
    items: Vec<(docker::Other, String, HashMap<String, PortChoice>)>,
    into: Into,
    actor: &str,
) -> R<Vec<String>> {
    if items.is_empty() {
        return Err("aucun conteneur à reprendre".into());
    }
    // A new project's name is free text (« Ma pile »): its identifier is made from it.
    let mut stack_title = String::new();
    let into = match into {
        Into::New(input) => {
            let c = st.db.lock().unwrap();
            let (id, title) = ops::ident_for(&input, "projet", 32, |id| {
                ops::valid_name(id).is_err()
                    || db::name_in_use(&c, id).is_some()
                    || items.iter().any(|(_, n, _)| n == id)
            })?;
            stack_title = ops::title_for(&id, &title);
            Into::New(id)
        }
        other => other,
    };
    let stack = match &into {
        Into::Own => None,
        Into::New(s) => Some(s.clone()),
        Into::Stack(s) => {
            if db::get_stack(&st.db.lock().unwrap(), s).is_none() {
                return Err(format!("projet introuvable : {s}"));
            }
            Some(s.clone())
        }
    };
    let mut jobs: Vec<Job> = Vec::new();
    let mut taken_ports: Vec<u16> = Vec::new();
    for (o, name, choices) in items {
        if !o.attachable() {
            return Err(format!(
                "{} appartient à DevHub ou à un autre DevHub",
                o.name
            ));
        }
        // Free text too (« Base clients »): an identifier free among the projects and the
        // other containers taken over with it.
        let (name, title) = {
            let c = st.db.lock().unwrap();
            ops::ident_for(&name, "conteneur", 32, |id| {
                ops::valid_name(id).is_err()
                    || db::name_in_use(&c, id).is_some()
                    || jobs.iter().any(|j| j.project.name == id)
                    || stack.as_deref() == Some(id)
            })?
        };
        let title = ops::title_for(&name, &title);
        let plan = plan(&seen(st, &o).await?);
        if let Some(b) = plan.blockers.first() {
            return Err(format!("{} ne peut pas être repris : {b}", o.name));
        }
        if let Into::Stack(s) = &into {
            crate::stacks::check_caps(st, s, &name, plan.memory_mb, plan.cpus)?;
        }
        let mut ports = Vec::new();
        {
            let c = st.db.lock().unwrap();
            let used: Vec<u16> = db::list_projects(&c)
                .map_err(|e| format!("{e:#}"))?
                .iter()
                .flat_map(|p| p.ports.iter().map(|m| m.host))
                .collect();
            for p in &plan.ports {
                let choice = choices
                    .get(&p.key())
                    .copied()
                    .unwrap_or_else(|| PortChoice::default_for(p));
                let (host, tcp, udp) = match choice {
                    PortChoice::Closed => continue,
                    PortChoice::Public
                        if !used.contains(&p.host) && !taken_ports.contains(&p.host) =>
                    {
                        (p.host, !p.udp, p.udp)
                    }
                    PortChoice::Public => (
                        db::allocate_public_port(&c, p.container, p.udp, &taken_ports, &[])
                            .map_err(|e| format!("{e:#}"))?,
                        !p.udp,
                        p.udp,
                    ),
                    PortChoice::Web if p.udp => {
                        return Err(format!(
                            "le port {} est en UDP : il ne peut pas avoir d'adresse HTTPS",
                            p.container
                        ))
                    }
                    PortChoice::Web => (
                        db::allocate_port(&c, st.cfg.port_range, &taken_ports)
                            .map_err(|e| format!("{e:#}"))?,
                        false,
                        false,
                    ),
                };
                taken_ports.push(host);
                ports.push(db::PortMap {
                    container: p.container,
                    host,
                    tcp,
                    udp,
                    ..Default::default()
                });
            }
        }
        let (mounts, copies) = volumes(&name, &plan);
        let project = db::Project {
            name: name.clone(),
            template: "custom".into(),
            image: plan.image.clone(),
            git_url: None,
            ports,
            env: plan.env.clone(),
            mcp_token: crate::random_token(32),
            created_at: db::now(),
            public: false,
            memory_mb: plan.memory_mb,
            cpus: plan.cpus,
            pinned: false,
            mcp_last_used: None,
            service: true,
            mounts,
            description: String::new(),
            volume: None,
            autostart: plan.autostart,
            auto_domain: true,
            docker_access: false,
            links: Vec::new(),
            alias: plan
                .compose
                .as_ref()
                .map(|c| c.1.clone())
                .filter(|s| !s.is_empty() && *s != name),
            command: plan.command.clone(),
            entrypoint: plan.entrypoint.clone(),
            title,
            build: None,
            stack: stack.clone(),
            networks: plan.networks.clone(),
            taken_from: plan.compose.as_ref().map(|c| c.0.clone()),
            stack_env: stack
                .as_deref()
                .and_then(|s| db::get_stack(&st.db.lock().unwrap(), s))
                .map(|s| s.env)
                .unwrap_or_default(),
        };
        jobs.push(Job {
            old: o,
            project,
            copies,
        });
    }
    // A mounted file of the server can't become a volume: found out before anything changes.
    let binds: Vec<&Copy> = jobs
        .iter()
        .flat_map(|j| j.copies.iter())
        .filter(|c| c.bind)
        .collect();
    if !binds.is_empty() {
        let helper = helper_image(st).await.map_err(|e| format!("{e:#}"))?;
        for c in binds {
            let code = helper_run(
                &st.docker,
                &helper,
                "check",
                "test -d /from || exit 3",
                &[format!("{}:/from:ro", c.from)],
            )
            .await
            .map_err(|e| format!("{e:#}"))?;
            if code == 3 {
                return Err(format!("{} est un fichier du serveur, pas un dossier : DevHub ne peut le mettre dans un volume. Garde ce conteneur en « Suivre », ou monte un dossier à la place.", c.from));
            } else if code != 0 {
                return Err(format!("{} illisible (code {code})", c.from));
            }
        }
    }
    let names: Vec<String> = jobs.iter().map(|j| j.project.name.clone()).collect();
    {
        let c = st.db.lock().unwrap();
        if let Into::New(s) = &into {
            let stack = db::Stack {
                name: s.clone(),
                title: stack_title.clone(),
                created_at: db::now(),
                ..Default::default()
            };
            db::save_stack(&c, &stack).map_err(|e| format!("{e:#}"))?;
            db::audit(
                &c,
                actor,
                "stack.create",
                &format!("{s} ({})", names.join(", ")),
            );
        }
        for j in &jobs {
            db::save_project(&c, &j.project).map_err(|e| format!("{e:#}"))?;
            db::unfollow(&c, &j.old.name);
            db::audit(
                &c,
                actor,
                "container.takeover",
                &format!("{} → {}", j.old.name, j.project.name),
            );
        }
    }
    for j in &jobs {
        ops::set_step(
            st,
            &j.project.name,
            format!("En attente : reprise de {}", j.old.name),
        );
    }
    let st = st.clone();
    tokio::spawn(async move {
        for j in jobs {
            let name = j.project.name.clone();
            match run(&st, &j).await {
                Ok(()) => {
                    st.builds.lock().unwrap().remove(&name);
                    db::audit(&st.db.lock().unwrap(), "system", "project.ready", &name);
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    st.builds.lock().unwrap().insert(
                        name.clone(),
                        ops::Build {
                            step: String::new(),
                            error: Some(msg.clone()),
                        },
                    );
                    db::audit(
                        &st.db.lock().unwrap(),
                        "system",
                        "project.error",
                        &format!("{name}: {msg}"),
                    );
                }
            }
        }
    });
    Ok(names)
}

/// Stops the old container, copies its data, makes the new one, then removes the old one.
/// On a failure before that, the old container is started again as it was.
async fn run(st: &AppState, j: &Job) -> anyhow::Result<()> {
    let d = &st.docker;
    let name = &j.project.name;
    let helper = helper_image(st).await?;
    let was_running = j.old.state == "running";
    ops::set_step(st, name, format!("Arrêt de {}", j.old.name));
    d.stop_container(
        &j.old.id,
        Some(StopContainerOptions {
            t: Some(30),
            signal: None,
        }),
    )
    .await
    .map(|_| ())
    .or_else(|e| match e {
        // Already stopped.
        bollard::errors::Error::DockerResponseServerError {
            status_code: 304, ..
        } => Ok(()),
        e => Err(e),
    })?;
    let res = async {
        for c in &j.copies {
            ops::set_step(st, name, format!("Copie des données de {}", c.from));
            let code = helper_run(
                d,
                &helper,
                name,
                "cp -a /from/. /to/",
                &[format!("{}:/from:ro", c.from), format!("{}:/to", c.to)],
            )
            .await?;
            anyhow::ensure!(code == 0, "copie de {} impossible (code {code})", c.from);
        }
        ops::set_step(st, name, "Création du conteneur".into());
        docker::create(d, &j.project, &st.limits()).await
    }
    .await;
    if let Err(e) = res {
        let _ = d
            .remove_container(
                &docker::container_name(name),
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await;
        if was_running {
            let _ = d.start_container(&j.old.id, None).await;
        }
        return Err(e.context(format!("{} remis comme avant", j.old.name)));
    }
    ops::set_step(st, name, format!("Suppression de {}", j.old.name));
    d.remove_container(
        &j.old.id,
        Some(RemoveContainerOptions {
            force: true,
            v: false,
            ..Default::default()
        }),
    )
    .await?;
    Ok(())
}

/// An image with `sh` and `cp`: DevHub's own (always there), else docker:cli.
async fn helper_image(st: &AppState) -> anyhow::Result<String> {
    if let Some(me) = &st.cfg.self_container {
        if let Some(id) = st
            .docker
            .inspect_container(me, None)
            .await
            .ok()
            .and_then(|i| i.image)
        {
            return Ok(id);
        }
    }
    let img = crate::imagebuild::BUILDER_IMAGE;
    if st
        .docker
        .inspect_image(img, None::<bollard::query_parameters::InspectImageOptions>)
        .await
        .is_err()
    {
        docker::pull(&st.docker, img).await?;
    }
    Ok(img.to_string())
}

/// Runs `script` in a short-lived container without network, with `binds`; its exit code.
async fn helper_run(
    d: &bollard::Docker,
    image: &str,
    project: &str,
    script: &str,
    binds: &[String],
) -> anyhow::Result<i64> {
    // Project names have no dot: this one can't be a project's container.
    let name = format!("{}-copy.{project}", docker::prefix());
    let _ = d
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
    let cfg = ContainerCreateBody {
        image: Some(image.to_string()),
        entrypoint: Some(vec!["sh".into(), "-c".into()]),
        cmd: Some(vec![script.to_string()]),
        labels: Some(HashMap::from([(
            "devhub.role".to_string(),
            "copy".to_string(),
        )])),
        host_config: Some(HostConfig {
            binds: Some(binds.to_vec()),
            network_mode: Some("none".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    d.create_container(
        Some(CreateContainerOptions {
            name: Some(name.to_string()),
            ..Default::default()
        }),
        cfg,
    )
    .await?;
    d.start_container(&name, None).await?;
    let code = match d
        .wait_container(&name, None::<WaitContainerOptions>)
        .next()
        .await
    {
        Some(Ok(r)) => r.status_code,
        Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => code,
        _ => -1,
    };
    let _ = d
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg() -> Seen {
        Seen {
            name: "lefournil-dev-db-1".into(),
            image: "postgres:16".into(),
            env: vec![
                "POSTGRES_PASSWORD=secret".into(),
                "PATH=/usr/bin".into(),
                "PGDATA=/var/lib/postgresql/data".into(),
            ],
            cmd: vec!["postgres".into()],
            entrypoint: vec!["docker-entrypoint.sh".into()],
            image_env: vec![
                "PATH=/usr/bin".into(),
                "PGDATA=/var/lib/postgresql/data".into(),
            ],
            image_cmd: vec!["postgres".into()],
            image_entrypoint: vec!["docker-entrypoint.sh".into()],
            ports: vec![
                ("0.0.0.0".into(), 5432, 5432, "tcp".into()),
                ("127.0.0.1".into(), 9187, 9187, "tcp".into()),
            ],
            mounts: vec![
                (
                    false,
                    "lefournil-dev_pgdata".into(),
                    "/var/lib/postgresql/data".into(),
                ),
                (
                    true,
                    "/srv/lefournil/init".into(),
                    "/docker-entrypoint-initdb.d".into(),
                ),
            ],
            networks: vec![(
                "lefournil-dev_default".into(),
                vec![
                    "lefournil-dev-db-1".into(),
                    "db".into(),
                    "3f2a9c1b0d4e".into(),
                ],
            )],
            network_mode: "lefournil-dev_default".into(),
            restart: "unless-stopped".into(),
            compose: Some(("lefournil-dev".into(), "db".into())),
            ..Default::default()
        }
    }

    #[test]
    fn plan_keeps_what_the_container_was_given() {
        let p = plan(&pg());
        assert_eq!(p.name, "lefournil-dev-db");
        assert_eq!(p.image, "postgres:16");
        // Only its own variables, not the image's.
        assert_eq!(
            p.env.into_iter().collect::<Vec<_>>(),
            vec![("POSTGRES_PASSWORD".to_string(), "secret".to_string())]
        );
        assert!(p.command.is_empty() && p.entrypoint.is_empty());
        assert_eq!(
            p.ports,
            vec![
                Port {
                    host: 5432,
                    container: 5432,
                    udp: false,
                    local: false
                },
                Port {
                    host: 9187,
                    container: 9187,
                    udp: false,
                    local: true
                }
            ]
        );
        assert_eq!(PortChoice::default_for(&p.ports[0]), PortChoice::Public);
        assert_eq!(PortChoice::default_for(&p.ports[1]), PortChoice::Closed);
        // Still "db" on the compose network, for the services compose keeps running.
        assert_eq!(
            p.networks,
            vec![db::ExtraNet {
                network: "lefournil-dev_default".into(),
                aliases: vec!["db".into(), "lefournil-dev-db-1".into()]
            }]
        );
        assert!(p.autostart);
        assert_eq!(p.memory_mb, None);
        assert!(p.blockers.is_empty() && p.left.is_empty());
    }

    #[test]
    fn plan_commands_and_limits() {
        let mut s = pg();
        s.cmd = vec!["postgres".into(), "-c".into(), "max_connections=50".into()];
        s.memory = 512 * 1_048_576;
        s.nano_cpus = 1_500_000_000;
        s.restart = "no".into();
        s.user = "999".into();
        let p = plan(&s);
        assert_eq!(p.command, vec!["postgres", "-c", "max_connections=50"]);
        assert!(p.entrypoint.is_empty());
        assert_eq!(
            (p.memory_mb, p.cpus, p.autostart),
            (Some(512), Some(1.5), false)
        );
        assert_eq!(p.left.len(), 1);
        // Another entrypoint: the command goes with it, even the image's own.
        let mut s = pg();
        s.entrypoint = vec!["/start.sh".into()];
        let p = plan(&s);
        assert_eq!(
            (p.entrypoint, p.command),
            (vec!["/start.sh".to_string()], vec!["postgres".to_string()])
        );
        // No entrypoint at all.
        let mut s = pg();
        s.entrypoint = Vec::new();
        assert_eq!(plan(&s).entrypoint, vec![String::new()]);
    }

    #[test]
    fn plan_blockers() {
        let mut s = pg();
        s.network_mode = "host".into();
        assert_eq!(plan(&s).blockers.len(), 1);
        let mut s = pg();
        s.mounts.push((
            true,
            "/var/run/docker.sock".into(),
            "/var/run/docker.sock".into(),
        ));
        assert_eq!(plan(&s).blockers.len(), 1);
    }

    #[test]
    fn data_goes_into_devhub_volumes() {
        let mut p = plan(&pg());
        p.mounts
            .push((false, "lefournil-dev_code".into(), "/workspace".into()));
        p.mounts.push((false, "other".into(), "/data/data/".into()));
        let (mounts, copies) = volumes("shop-db", &p);
        assert_eq!(
            mounts,
            vec![
                db::VolumeMount {
                    volume: "devhub-vol-shop-db.data".into(),
                    path: "/var/lib/postgresql/data".into()
                },
                db::VolumeMount {
                    volume: "devhub-vol-shop-db.docker-entrypoint-initdb-d".into(),
                    path: "/docker-entrypoint-initdb.d".into()
                },
                db::VolumeMount {
                    volume: "devhub-vol-shop-db.data-2".into(),
                    path: "/data/data".into()
                },
            ]
        );
        assert_eq!(
            copies[1],
            Copy {
                bind: true,
                from: "/srv/lefournil/init".into(),
                to: "devhub-vol-shop-db.docker-entrypoint-initdb-d".into()
            }
        );
        // /workspace is the project's own volume.
        assert_eq!(copies[2].to, "devhub-vol-shop-db");
    }

    #[test]
    fn names() {
        assert_eq!(slug("Le Fournil_dev.db-1"), "le-fournil-dev-db-1");
        assert_eq!(slug("--a--b--"), "a-b");
        assert_eq!(slug(&"x".repeat(40)).len(), 32);
        let mut s = pg();
        s.compose = None;
        assert_eq!(plan(&s).name, "lefournil-dev-db-1");
    }
}
