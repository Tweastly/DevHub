//! Réseau: what connects the projects to the Internet and to each other, on one page for
//! all of them. Web addresses (automatic subdomains, or ports of the IP without a domain,
//! custom domains, paths of a project of several containers) with who may open them, the
//! ports open on the server, the private networks with who is on them, and the links
//! between projects. One project at a time: the list on the left, the chosen project's
//! network sheet on the right (its path drawn in plain words, its addresses with their access,
//! what it talks to). A profile sees the projects it may see; containers made outside DevHub
//! are for admins.

use super::*;
use crate::{docker, proxy};
use axum::extract::{Path, Query, State};
use std::collections::{BTreeMap, HashSet};

/// The project a row belongs to, as the page shows it: a project of several containers
/// with the container's short name, else the project itself, and the Réseau tab to open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Owner {
    pub project: String,
    pub container: Option<String>,
    pub href: String,
}

fn owner(p: &Project) -> Owner {
    match &p.stack {
        Some(s) => Owner {
            project: s.clone(),
            container: Some(p.short_label().to_string()),
            href: format!("/stacks/{s}/network"),
        },
        None => Owner {
            project: p.name.clone(),
            container: None,
            href: format!("/projects/{}/network", p.name),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// The address DevHub gives the project (subdomain, or a port of the IP).
    Auto,
    /// One of its own domain names.
    Domain,
    /// A path of a project's address that leads to another of its containers.
    Path,
}

/// One address of the web: where it goes (`to`, "api:8080" or "3000") and who may open it.
#[derive(Clone, Debug)]
pub(crate) struct Web {
    pub owner: Owner,
    /// The container (DevHub project) behind it: the one its access and domain belong to.
    pub project: String,
    pub url: String,
    pub to: String,
    pub public: bool,
    pub kind: Kind,
}

/// Every web address of these projects: each project of several containers' own address and
/// paths first, then each container's automatic addresses and custom domains. An address
/// listed twice (a container named like its project) appears once.
pub(crate) fn web_rows(
    st: &AppState,
    projects: &[Project],
    stacks: &[db::Stack],
    domains: &HashMap<String, Vec<(String, u16)>>,
    routes: &HashMap<String, Vec<db::Route>>,
) -> Vec<Web> {
    let target = |p: &Project, port: u16| match p.stack {
        Some(_) => format!("{}:{port}", p.short_name()),
        None => port.to_string(),
    };
    let mut out = Vec::new();
    for s in stacks {
        let members: Vec<Project> = projects
            .iter()
            .filter(|p| p.stack.as_deref() == Some(s.name.as_str()))
            .cloned()
            .collect();
        let entry = db::stack_entry(s, &members);
        let Some(url) = proxy::stack_url(st, &s.name, entry.as_ref()) else {
            continue;
        };
        let e = entry.expect("an address has an entry container");
        let o = Owner {
            project: s.name.clone(),
            container: None,
            href: format!("/stacks/{}/network", s.name),
        };
        out.push(Web {
            owner: o.clone(),
            project: e.name.clone(),
            url: url.clone(),
            to: target(&e, e.first_http().map(|m| m.container).unwrap_or(0)),
            public: e.public,
            kind: Kind::Auto,
        });
        for r in routes.get(&s.name).into_iter().flatten() {
            let Some(c) = members.iter().find(|m| m.name == r.project) else {
                continue;
            };
            out.push(Web {
                owner: o.clone(),
                project: c.name.clone(),
                url: format!("{url}{}", r.path),
                to: target(c, r.port),
                public: c.public,
                kind: Kind::Path,
            });
        }
    }
    for p in projects {
        if p.auto_domain {
            let first = p.first_http().map(|m| m.container);
            for m in p.http_ports() {
                let url = proxy::url_for(
                    st,
                    p,
                    if Some(m.container) == first {
                        None
                    } else {
                        Some(m.container)
                    },
                );
                out.push(Web {
                    owner: owner(p),
                    project: p.name.clone(),
                    url,
                    to: target(p, m.container),
                    public: p.public,
                    kind: Kind::Auto,
                });
            }
        }
        for (h, port) in domains.get(&p.name).into_iter().flatten() {
            out.push(Web {
                owner: owner(p),
                project: p.name.clone(),
                url: format!("https://{h}"),
                to: target(p, *port),
                public: p.public,
                kind: Kind::Domain,
            });
        }
    }
    let mut seen = HashSet::new();
    out.retain(|w| seen.insert(w.url.clone()));
    out
}

/// A port open on the server: its number there, the container's, and what to give people.
#[derive(Clone, Debug)]
pub(crate) struct Open {
    pub owner: Owner,
    pub project: String,
    /// The port as the project's ports list writes it ("25565/tcp", "3000"), to close it.
    pub spec: String,
    pub port: u16,
    pub app: u16,
    /// "TCP", "UDP" or "HTTPS" (a site without a domain, served by DevHub on a port of the IP).
    pub proto: &'static str,
    pub address: String,
    /// Anyone may connect, or only signed-in DevHub profiles (a site) / the addresses opened
    /// from the access page (a private TCP/UDP port, `portguard`).
    pub public: bool,
}

/// Ports the projects open on the server, by number: their public TCP and UDP ports and,
/// without a domain, the port of the IP each web port is served on.
pub(crate) fn open_ports(st: &AppState, projects: &[Project]) -> Vec<Open> {
    let mut out = Vec::new();
    for p in projects {
        for m in p.public_ports() {
            out.push(Open {
                owner: owner(p),
                project: p.name.clone(),
                spec: m.spec(),
                port: m.host,
                app: m.container,
                proto: if m.udp { "UDP" } else { "TCP" },
                address: proxy::public_address(st, m),
                public: !m.guarded,
            });
        }
        if st.cfg.ip_mode && p.auto_domain {
            for m in p.http_ports() {
                out.push(Open {
                    owner: owner(p),
                    project: p.name.clone(),
                    spec: m.spec(),
                    port: m.host,
                    app: m.container,
                    proto: "HTTPS",
                    address: proxy::url_for(st, p, Some(m.container)),
                    public: p.public,
                });
            }
        }
    }
    out.sort_by_key(|o| (o.port, o.proto));
    out
}

/// A container on a private network and the names the others reach it by.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Member {
    /// The DevHub project (container) it is, or None for a container made outside DevHub.
    pub project: Option<String>,
    pub container: String,
    pub names: Vec<String>,
    /// It reaches the network's project, which doesn't reach it back by name (a link).
    pub joins: bool,
    /// Its address on the network, while it runs.
    pub ip: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NetKind {
    /// A project of several containers: all of them, by their short names.
    Stack,
    /// A project's own network, with the projects linked to it.
    Project,
    /// A network made outside DevHub (docker compose) that a project took over is still on.
    Outside,
    /// A shared network made from this page (`lan.rs`): the projects added to it.
    Shared,
}

#[derive(Clone, Debug)]
pub(crate) struct Net {
    pub name: String,
    pub kind: NetKind,
    /// The project it belongs to (Stack, Project).
    pub owner: Option<Owner>,
    pub members: Vec<Member>,
    pub subnet: Option<String>,
}

/// The private networks worth showing, from DevHub's own records: each project of several
/// containers' network, each project's network that others join (a project alone on its own
/// is just isolated, counted apart), and the networks made outside DevHub projects are on.
/// Returns them and the number of projects alone on their network.
pub(crate) fn plan_networks(projects: &[Project], stacks: &[db::Stack]) -> (Vec<Net>, usize) {
    let mut nets = Vec::new();
    let member = |p: &Project, names: Vec<String>, joins: bool| Member {
        project: Some(p.name.clone()),
        container: docker::container_name(&p.name),
        names,
        joins,
        ip: None,
    };
    for s in stacks {
        let members: Vec<Member> = projects
            .iter()
            .filter(|p| p.stack.as_deref() == Some(s.name.as_str()))
            .map(|p| {
                let mut names = vec![p.short_name().to_string()];
                if p.short_name() != p.name {
                    names.push(p.name.clone());
                }
                member(p, names, false)
            })
            .collect();
        let o = Owner {
            project: s.name.clone(),
            container: None,
            href: format!("/stacks/{}/network", s.name),
        };
        nets.push(Net {
            name: docker::stack_network(&s.name),
            kind: NetKind::Stack,
            owner: Some(o),
            members,
            subnet: None,
        });
    }
    let mut alone = 0;
    for p in projects {
        let incoming: Vec<&Project> = projects
            .iter()
            .filter(|o| o.links.contains(&p.name))
            .collect();
        if incoming.is_empty() {
            // A container of a project of several containers is shown on the project's network.
            if p.stack.is_none() {
                alone += 1;
            }
            continue;
        }
        let mut names = vec![p.name.clone()];
        names.extend(p.alias.clone().filter(|a| a != &p.name && !a.is_empty()));
        let mut members = vec![member(p, names, false)];
        members.extend(
            incoming
                .into_iter()
                .map(|o| member(o, vec![o.name.clone()], true)),
        );
        nets.push(Net {
            name: docker::network_name(&p.name),
            kind: NetKind::Project,
            owner: Some(owner(p)),
            members,
            subnet: None,
        });
    }
    let mut outside: BTreeMap<&str, Vec<Member>> = BTreeMap::new();
    for p in projects {
        for x in &p.networks {
            let names = if docker::lan_name(&x.network).is_some() {
                docker::lan_aliases(p)
            } else {
                x.aliases.clone()
            };
            outside
                .entry(&x.network)
                .or_default()
                .push(member(p, names, false));
        }
    }
    nets.extend(outside.into_iter().map(|(n, members)| {
        let kind = if docker::lan_name(n).is_some() {
            NetKind::Shared
        } else {
            NetKind::Outside
        };
        Net {
            name: n.to_string(),
            kind,
            owner: None,
            members,
            subnet: None,
        }
    }));
    (nets, alone)
}

/// What Docker says of a network: its subnet and the running containers on it (name → IPv4).
async fn inspect(
    d: &bollard::Docker,
    net: &str,
) -> Option<(Option<String>, Vec<(String, Option<String>)>)> {
    let n = d.inspect_network::<String>(net, None).await.ok()?;
    let subnet = n
        .ipam
        .and_then(|i| i.config)
        .and_then(|c| c.into_iter().find_map(|c| c.subnet));
    let mut on: Vec<(String, Option<String>)> = n
        .containers
        .unwrap_or_default()
        .into_values()
        .filter_map(|c| {
            Some((
                c.name?,
                c.ipv4_address
                    .and_then(|a| a.split('/').next().map(str::to_string))
                    .filter(|a| !a.is_empty()),
            ))
        })
        .collect();
    on.sort();
    Some((subnet, on))
}

/// Adds Docker's view to a planned network: addresses of the running members and, for an
/// admin, the other containers on it (DevHub's own container left out).
fn merge(
    net: &mut Net,
    live: Option<(Option<String>, Vec<(String, Option<String>)>)>,
    admin: bool,
    me: Option<&str>,
) {
    let Some((subnet, on)) = live else { return };
    net.subnet = subnet;
    for (name, ip) in on {
        if let Some(m) = net.members.iter_mut().find(|m| m.container == name) {
            m.ip = ip;
        } else if admin && Some(name.as_str()) != me {
            net.members.push(Member {
                project: None,
                container: name.clone(),
                names: vec![name],
                joins: false,
                ip,
            });
        }
    }
}

/// One link: `from` reaches `to` by its name, on `to`'s network.
pub(crate) struct Link<'a> {
    pub from: &'a Project,
    pub to: &'a str,
    /// "ma-base:5432", when the target's port is known.
    pub address: Option<String>,
    /// The variable it usually reads (DATABASE_URL…), for a database.
    pub var: Option<&'static str>,
}

pub(crate) fn links(projects: &[Project]) -> Vec<Link<'_>> {
    let by_name = |n: &str| projects.iter().find(|o| o.name == n);
    let mut out = Vec::new();
    for p in projects {
        for t in &p.links {
            let target = by_name(t);
            let port = target.and_then(|o| {
                o.connection()
                    .map(|c| c.2)
                    .or_else(|| o.ports.first().map(|m| m.container))
            });
            out.push(Link {
                from: p,
                to: t,
                address: port.map(|port| format!("{t}:{port}")),
                var: target.and_then(|o| o.connection().map(|c| c.0)),
            });
        }
    }
    out
}

/// A box of the diagram: a project (its containers together on its network) or a project of
/// one container.
pub(crate) struct Zone<'a> {
    pub owner: Owner,
    /// Its private network, shown on the box.
    pub network: String,
    pub nodes: Vec<&'a Project>,
}

/// The diagram's boxes: one per project of several containers, one per other project. Those
/// visitors reach (a site or a direct port) first, the internal ones (databases…) after.
pub(crate) fn zones<'a>(projects: &'a [Project], stacks: &[db::Stack]) -> Vec<Zone<'a>> {
    let mut out: Vec<Zone> = Vec::new();
    for p in projects {
        match p
            .stack
            .as_deref()
            .filter(|s| stacks.iter().any(|x| x.name == *s))
        {
            Some(s) => match out.iter_mut().find(|z| {
                z.owner.container.is_none()
                    && z.owner.project == s
                    && z.network == docker::stack_network(s)
            }) {
                Some(z) => z.nodes.push(p),
                None => out.push(Zone {
                    owner: Owner {
                        project: s.to_string(),
                        container: None,
                        href: format!("/stacks/{s}/network"),
                    },
                    network: docker::stack_network(s),
                    nodes: vec![p],
                }),
            },
            None => out.push(Zone {
                owner: owner(p),
                network: docker::network_name(&p.name),
                nodes: vec![p],
            }),
        }
    }
    let exposed = |z: &Zone| z.nodes.iter().any(|p| !p.ports.is_empty());
    out.sort_by_key(|z| !exposed(z));
    out
}

/// "Qui parle à qui" for these projects: Internet enters by DevHub (Caddy, HTTPS) or by a
/// direct TCP / UDP port, each project in its network's box, and an arrow to what each
/// container reaches (linked projects, the containers of its project it names in its
/// variables). Hovering or focusing a container lights up what it reaches and what reaches it.
/// `focus`: the container the page is about.
pub(crate) fn diagram(ctx: &Ctx, projects: &[Project], focus: Option<&str>) -> Markup {
    let zones = zones(projects, &ctx.stacks);
    let direct = projects.iter().flat_map(|p| p.public_ports()).count();
    // What each container reaches: linked projects and, inside a project, the wiring by variables.
    let mut to: HashMap<&str, Vec<String>> = HashMap::new();
    for p in projects {
        to.entry(&p.name)
            .or_default()
            .extend(p.links.iter().cloned());
    }
    for z in zones.iter().filter(|z| z.nodes.len() > 1) {
        let members: Vec<Project> = z.nodes.iter().map(|p| (*p).clone()).collect();
        for w in super::stack::wiring(&members) {
            if let Some(p) = z.nodes.iter().find(|p| p.name == w.from) {
                to.entry(&p.name).or_default().push(w.to);
            }
        }
    }
    let short = |n: &str| {
        projects
            .iter()
            .find(|p| p.name == n)
            .map(|p| {
                if p.stack.is_some() {
                    p.short_name().to_string()
                } else {
                    p.name.clone()
                }
            })
            .unwrap_or_else(|| n.to_string())
    };
    let entry = |p: &Project| -> Option<String> {
        let s = ctx.stack_of(p)?;
        let members: Vec<Project> = projects
            .iter()
            .filter(|m| m.stack == p.stack)
            .cloned()
            .collect();
        db::stack_entry(s, &members).map(|e| e.name)
    };
    html! {
        div.flow.gflow data-flow {
            div.node.edge-in { b { "Internet" } span { "visiteurs" } }
            span.arrow.pub aria-hidden="true" { "→" }
            div.gates {
                div.node.gate { b { "DevHub" } span { "Caddy · HTTPS · 443" } }
                @if direct > 0 { div.node.gate.direct { b { "Ports directs" } span { "TCP / UDP · " (direct) } } }
            }
            span.arrow.pub aria-hidden="true" { "→" }
            div.zones {
                @for z in &zones {
                    div class={"zone" @if z.nodes.len() > 1 { " multi" }} {
                        span.zl title=[focus.is_none().then_some(z.network.as_str())] { a href=(z.owner.href) { (ctx.label(&z.owner.project)) } @if focus.is_some() { span.dim { " · " (z.network) } } }
                        div.nodes {
                            @for p in &z.nodes {
                                @let role = super::stack::Role::of(p, entry(p).as_deref());
                                @let web = p.first_http().is_some();
                                @let targets = dedup_names(to.get(p.name.as_str()).cloned().unwrap_or_default());
                                @let state = crate::ops::shown_state(&ctx.st, &p.name, &ctx.status(&p.name).state);
                                @let lan: Vec<&str> = p.networks.iter().filter_map(|x| docker::lan_name(&x.network)).collect();
                                div class={"node" @if web && p.public { " sel" } @if focus == Some(p.name.as_str()) { " me" }} tabindex="0"
                                    data-name=(p.name) data-to=(targets.join(" ")) data-lan=[(!lan.is_empty()).then(|| lan.join(" "))] {
                                    b { span class={"dot " (state)} data-live={(p.name) ":dot"} {} @if p.title.trim().is_empty() { (short(&p.name)) } @else { (p.title) } }
                                    span {
                                        @if let Some(port) = super::stack::net_port(p) { ":" (port) " · " }
                                        (role.label())
                                    }
                                    @if web || p.public_ports().next().is_some() || !lan.is_empty() {
                                        span.ways {
                                            @if web { @if p.public { span.w.pub { (icon_c("globe", "sm")) "site public" } } @else { span.w { (icon_c("lock", "sm")) "site privé" } } }
                                            @for m in p.public_ports() { span.w.pub { (m.proto().to_uppercase()) " :" (m.host) } }
                                            @for l in &lan { span.w.lan title="Réseau partagé" { (icon_c("network", "sm")) (l) } }
                                        }
                                    }
                                    @if !targets.is_empty() { span.to { "→ " (targets.iter().map(|t| short(t)).collect::<Vec<_>>().join(", ")) } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn dedup_names(mut v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.retain(|x| seen.insert(x.clone()));
    v
}

/// "1 publique · 4 privées", in each language (the plural is in the word).
fn web_split(public: usize, private: usize) -> String {
    if crate::i18n::en() {
        return format!("{public} public · {private} private");
    }
    let s = |n: usize| if n > 1 { "s" } else { "" };
    format!(
        "{public} publique{} · {private} privée{}",
        s(public),
        s(private)
    )
}

/// The page and its three side pages (`?tab=`). The page itself is the projects: the list
/// and the network sheet of the one chosen (`?project=`). What is needed less often has a
/// page of its own, linked from the bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Part {
    /// The list of projects and the sheet of the one chosen.
    Projects,
    /// « Qui parle à qui », for the whole server.
    Schema,
    /// Shared networks, and Docker's own view of every network.
    Shared,
    /// Named network configurations.
    Presets,
}

impl Part {
    fn of(q: &HashMap<String, String>) -> Part {
        match q.get("tab").map(String::as_str) {
            Some("schema") => Part::Schema,
            Some("shared") => Part::Shared,
            Some("presets") => Part::Presets,
            _ => Part::Projects,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Part::Projects => "",
            Part::Schema => "schema",
            Part::Shared => "shared",
            Part::Presets => "presets",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Part::Projects => "Réseau",
            Part::Schema => "Qui parle à qui",
            Part::Shared => "Réseaux partagés",
            Part::Presets => "Configurations",
        }
    }
}

/// In the list, what stands for the containers made outside DevHub (admins): not a project
/// name (« ~ » is not allowed in one).
const OUTSIDE: &str = "~hors";

/// The page's address: a side page, or the sheet of one project (`?project=`).
pub(crate) fn here(part: Part, project: Option<&str>) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    if part != Part::Projects {
        q.append_pair("tab", part.key());
    }
    if let Some(p) = project {
        q.append_pair("project", p);
    }
    let q = q.finish();
    if q.is_empty() {
        HERE_PATH.to_string()
    } else {
        format!("{HERE_PATH}?{q}")
    }
}

/// A button that opens the form's window (`dialog.fdlg` with this id, opened by app.js).
fn opens(id: &str, label: &str) -> Markup {
    html! { button.btn.sm type="button" data-dialog=(id) { (icon_c("plus", "sm")) (label) } }
}

fn window_head(ic: &str, title: &str, lead: &str) -> Markup {
    html! {
        div.fdlg-h {
            span.fdlg-ic { (icon(ic)) }
            div { h2 { (title) } @if !lead.is_empty() { p { (lead) } } }
        }
    }
}

fn window_foot(ok: &str) -> Markup {
    html! {
        div.fdlg-ft {
            span.cdlg-esc { "Échap pour fermer" }
            button.btn.sm type="button" data-close { "Annuler" }
            button.btn.sm.primary type="submit" { (ok) }
        }
    }
}

/// What a configuration sets, one line each: (icon, text).
fn preset_lines(
    pr: &db::NetPreset,
    shared: &[db::SharedNet],
    label: &dyn Fn(&str) -> String,
) -> Vec<(&'static str, String)> {
    let say = crate::lan::say;
    let mut v = Vec::new();
    match pr.public {
        Some(true) => v.push(("globe", say("Accès public".into(), "Public access".into()))),
        Some(false) => v.push(("lock", say("Accès privé".into(), "Private access".into()))),
        None => {}
    }
    match pr.auto_domain {
        Some(true) => v.push((
            "link",
            say("Adresse automatique".into(), "Automatic address".into()),
        )),
        Some(false) => v.push((
            "link",
            say(
                "Sans adresse automatique".into(),
                "No automatic address".into(),
            ),
        )),
        None => {}
    }
    if !pr.ports.is_empty() {
        let p = pr.ports.join(", ");
        v.push(("plug", say(format!("Ouvre {p}"), format!("Opens {p}"))));
    }
    if !pr.networks.is_empty() {
        let n = pr
            .networks
            .iter()
            .map(|n| {
                shared
                    .iter()
                    .find(|s| &s.name == n)
                    .map(|s| s.label().to_string())
                    .unwrap_or_else(|| n.clone())
            })
            .collect::<Vec<_>>()
            .join(", ");
        v.push(("network", say(format!("Rejoint {n}"), format!("Joins {n}"))));
    }
    if !pr.links.is_empty() {
        let l = pr
            .links
            .iter()
            .map(|l| label(l))
            .collect::<Vec<_>>()
            .join(", ");
        v.push(("link", say(format!("Lié à {l}"), format!("Linked to {l}"))));
    }
    v
}

/// One of a project's containers on its path, as the picture shows it.
pub(crate) struct Stop<'a> {
    pub p: &'a Project,
    pub icon: &'static str,
    pub name: String,
    pub what: String,
    /// Visitors reach it by a web address, through DevHub: open to all, or signed-in only.
    pub web: Option<bool>,
    /// Its ports open straight on the server (TCP, UDP), without going through DevHub.
    pub direct: Vec<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Rel {
    /// The project reaches another one by its name (a link).
    Out,
    /// Another project reaches this one.
    In,
    /// They are on the same shared network: they all reach each other.
    Shared,
}

/// What the project talks to: one box on the right of its path.
pub(crate) struct Far {
    pub rel: Rel,
    /// The other project, or the shared network.
    pub key: String,
    pub title: String,
    /// The line under it, in plain words.
    pub note: String,
    pub href: Option<String>,
    /// Its containers: (name, icon, what it is).
    pub nodes: Vec<(String, &'static str, String)>,
    /// The identifier of each of them, in the same order.
    pub ids: Vec<String>,
    /// A cable each: (the project's container, the container of this box it goes to; None
    /// for the box itself).
    pub wires: Vec<(usize, Option<usize>)>,
}

/// What a profile that manages the project sets by hand on its path: the pieces it puts on
/// a container (drag, or press the piece then the container), and the things drawn it can
/// take off. Each gesture ends in the form the sheet already has (a window, or a
/// confirmation): nothing here does more than those forms do.
#[derive(Default)]
pub(crate) struct Kit {
    /// Its containers this profile manages.
    pub managed: Vec<String>,
    /// Those a domain name can lead to (they have a web port).
    pub http: Vec<String>,
    /// What it may be linked to: (container, label, its project).
    pub targets: Vec<(String, String, String)>,
    /// The shared networks one of its containers may still join: (name, label).
    pub nets: Vec<(String, String)>,
    /// This profile creates shared networks.
    pub new_net: bool,
    /// Its own domain names: (host, the container it leads to).
    pub names: Vec<(String, String)>,
}

/// The `id` of a form of the sheet, for what the path takes off with it.
pub(crate) fn form_id(kind: &str, a: &str, b: &str) -> String {
    let clean = |x: &str| {
        x.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    format!("rsf-{kind}-{}-{}", clean(a), clean(b))
}

/// A project's path, from DevHub's own records: its containers with how visitors reach
/// each, then what it talks to (the projects it is linked to, those linked to it, and the
/// shared networks it is on with who else is there).
pub(crate) fn path_of<'a>(
    ctx: &'a Ctx,
    sel: &str,
    web: &[Web],
    open: &[Open],
    links: &[Link],
    shared: &[db::SharedNet],
) -> (Vec<Stop<'a>>, Vec<Far>) {
    use super::stack::{container_icon, Role};
    let say = crate::lan::say;
    let members: Vec<&Project> = ctx
        .projects
        .iter()
        .filter(|p| owner(p).project == sel)
        .collect();
    let stack = ctx.stacks.iter().find(|s| s.name == sel);
    let entry: Option<String> = stack.and_then(|s| {
        let owned: Vec<Project> = members.iter().map(|p| (*p).clone()).collect();
        db::stack_entry(s, &owned).map(|e| e.name)
    });
    // In plain words: « Front » and « Web » are a site.
    let plain = |r: Role| match r {
        Role::Entry | Role::Web => "Site web",
        r => r.label(),
    };
    // What visitors reach first, the data last.
    let mut members = members;
    members.sort_by_key(|p| Role::of(p, entry.as_deref()) as u8);
    let stops: Vec<Stop> = members
        .iter()
        .map(|p| {
            let role = Role::of(p, entry.as_deref());
            let on_web = web.iter().find(|w| w.project == p.name).map(|w| w.public);
            let what = match p.first_http().filter(|_| on_web.is_some()) {
                Some(m) => format!("{} · port {}", plain(role), m.container),
                None => plain(role).to_string(),
            };
            Stop {
                p,
                icon: container_icon(ctx, p, role),
                name: if stack.is_some() {
                    p.short_label().to_string()
                } else {
                    ctx.label(&p.name).to_string()
                },
                what,
                web: on_web,
                direct: open
                    .iter()
                    .filter(|o| o.project == p.name && o.proto != "HTTPS")
                    .map(|o| o.port)
                    .collect(),
            }
        })
        .collect();
    let at = |name: &str| stops.iter().position(|s| s.p.name == name);
    let node_of = |t: &Project| -> (String, &'static str, String) {
        let role = Role::of(t, None);
        (
            if t.stack.is_some() {
                t.short_label().to_string()
            } else {
                ctx.label(&t.name).to_string()
            },
            container_icon(ctx, t, role),
            plain(role).to_string(),
        )
    };
    let mut far: Vec<Far> = Vec::new();
    let mut wire = |rel: Rel,
                    key: String,
                    title: String,
                    note: String,
                    node: (String, &'static str, String),
                    id: &str,
                    from: usize| {
        let i = match far.iter().position(|f| f.rel == rel && f.key == key) {
            Some(i) => i,
            None => {
                far.push(Far {
                    rel,
                    href: Some(here(Part::Projects, Some(&key))),
                    key,
                    title,
                    note,
                    nodes: Vec::new(),
                    ids: Vec::new(),
                    wires: Vec::new(),
                });
                far.len() - 1
            }
        };
        let f = &mut far[i];
        let n = match f.nodes.iter().position(|x| x.0 == node.0) {
            Some(n) => n,
            None => {
                f.nodes.push(node);
                f.ids.push(id.to_string());
                f.nodes.len() - 1
            }
        };
        if !f.wires.contains(&(from, Some(n))) {
            f.wires.push((from, Some(n)));
        }
    };
    for l in links {
        let (Some(from), None) = (at(&l.from.name), at(l.to)) else {
            continue;
        };
        let Some(t) = ctx.projects.iter().find(|p| p.name == l.to) else {
            continue;
        };
        let o = owner(t).project;
        let (title, who) = (ctx.label(&o).to_string(), stops[from].name.clone());
        wire(
            Rel::Out,
            o,
            say(
                format!("Réseau privé : {title}"),
                format!("Private network: {title}"),
            ),
            say(
                format!("{who} le joint par son nom"),
                format!("{who} reaches it by its name"),
            ),
            node_of(t),
            &t.name,
            from,
        );
    }
    for l in links {
        let (None, Some(to)) = (at(&l.from.name), at(l.to)) else {
            continue;
        };
        let o = owner(l.from).project;
        let title = ctx.label(&o).to_string();
        wire(
            Rel::In,
            o,
            say(format!("Projet : {title}"), format!("Project: {title}")),
            say(
                format!("il joint {} par son nom", l.to),
                format!("it reaches {} by its name", l.to),
            ),
            node_of(l.from),
            &l.from.name,
            to,
        );
    }
    for n in shared {
        let on = crate::lan::members(&ctx.projects, &n.name);
        let ours: Vec<usize> = on.iter().filter_map(|m| at(m)).collect();
        if ours.is_empty() {
            continue;
        }
        let peers: Vec<&Project> = on
            .iter()
            .filter(|m| at(m).is_none())
            .filter_map(|m| ctx.projects.iter().find(|p| &p.name == m))
            .collect();
        far.push(Far {
            rel: Rel::Shared,
            key: n.name.clone(),
            title: say(
                format!("Réseau partagé : {}", n.label()),
                format!("Shared network: {}", n.label()),
            ),
            note: if peers.is_empty() {
                say(
                    "personne d'autre pour l'instant".into(),
                    "nobody else for now".into(),
                )
            } else {
                say(
                    "tous s'y joignent par leur nom".into(),
                    "all reach each other by name".into(),
                )
            },
            href: None,
            nodes: peers
                .iter()
                .map(|p| {
                    let mut x = node_of(p);
                    if p.stack.is_some() {
                        x.0 = format!("{} / {}", ctx.label(&owner(p).project), x.0);
                    }
                    x
                })
                .collect(),
            ids: peers.iter().map(|p| p.name.clone()).collect(),
            wires: ours.into_iter().map(|i| (i, None)).collect(),
        });
    }
    (stops, far)
}

/// « Le chemin jusqu'à <projet> »: the project's real path, drawn in plain words. Visitors,
/// then DevHub (the server's front door, which checks who comes in) or a port open straight
/// on the server, then the project's containers on its private network with how each is
/// reached, then what the project talks to. Drawn twice from the same facts: from left to
/// right with cables on a wide screen, from top to bottom on a narrow one (app.css shows one).
#[cfg(test)]
pub(crate) fn path(
    ctx: &Ctx,
    sel: &str,
    web: &[Web],
    open: &[Open],
    links: &[Link],
    shared: &[db::SharedNet],
) -> Markup {
    path_with(ctx, sel, web, open, links, shared, None)
}

/// The path, and with a [`Kit`] what is set on it by hand (`data-dnd`, the gesture is in
/// app.js). Above the picture, the pieces (`data-piece`, `data-value`): each names the
/// window it opens (`data-win`, with the fields that take the container and the value) or
/// the form it sends (`data-form`). They go on a container (`data-node`, with the pieces it
/// takes, `data-accept`, and what it has already, `data-has`). What is drawn and can be
/// taken off names the forms that do it (`data-rm`) and goes on « Retirer » (`.dnd-bin`).
/// Every change still goes through a form of the sheet.
pub(crate) fn path_with(
    ctx: &Ctx,
    sel: &str,
    web: &[Web],
    open: &[Open],
    links: &[Link],
    shared: &[db::SharedNet],
    kit: Option<&Kit>,
) -> Markup {
    let say = crate::lan::say;
    let (stops, far) = path_of(ctx, sel, web, open, links, shared);
    if stops.is_empty() {
        return html! {};
    }
    let kit = kit.filter(|k| !k.managed.is_empty());
    let manages = |name: &str| kit.is_some_and(|k| k.managed.iter().any(|m| m == name));
    // What takes a thing drawn off: (the forms, the words under the finger, on « Retirer »).
    type Off = Option<(String, String, String)>;
    let off = |forms: Vec<String>, fr: String, en: String| -> Off {
        (!forms.is_empty()).then(|| {
            (
                forms.join(" "),
                say(format!("Retirer {fr}\u{a0}?"), format!("Remove {en}?")),
                say(
                    format!("Lâche ici pour retirer {fr}"),
                    format!("Drop here to remove {en}"),
                ),
            )
        })
    };
    let far_off = |f: &Far, j: Option<usize>| -> Off {
        match f.rel {
            Rel::Out => {
                let j = j?;
                let from: Vec<&Stop> = f
                    .wires
                    .iter()
                    .filter(|(_, n)| *n == Some(j))
                    .map(|(i, _)| &stops[*i])
                    .filter(|s| manages(&s.p.name))
                    .collect();
                let who = from.first()?.name.clone();
                off(
                    from.iter()
                        .map(|s| form_id("unlink", &s.p.name, &f.ids[j]))
                        .collect(),
                    format!("la liaison de {who} vers {}", f.nodes[j].0),
                    format!("the link from {who} to {}", f.nodes[j].0),
                )
            }
            Rel::In => None,
            Rel::Shared => {
                let ours: Vec<&Stop> = f
                    .wires
                    .iter()
                    .map(|(i, _)| &stops[*i])
                    .filter(|s| manages(&s.p.name))
                    .collect();
                let who = ours.first()?.name.clone();
                let net = shared
                    .iter()
                    .find(|n| n.name == f.key)
                    .map(|n| n.label().to_string())
                    .unwrap_or_else(|| f.key.clone());
                off(
                    ours.iter()
                        .map(|s| form_id("leave", &f.key, &s.p.name))
                        .collect(),
                    format!("{who} du réseau partagé {net}"),
                    format!("{who} from the shared network {net}"),
                )
            }
        }
    };
    let lands = |kind: &str| -> (
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    ) {
        match kind {
            "port" => (Some("dlg-port"), Some("project"), None),
            "domain" => (Some("dlg-domain"), Some("target"), None),
            "link" => (Some("dlg-link"), Some("from"), Some("target")),
            "lan" => (Some("dlg-join"), Some("project"), Some("network")),
            "newlan" => (Some("dlg-newlan"), Some("project"), None),
            _ => (None, None, None),
        }
    };
    // As a piece too: a container put on it is linked to it, or joins it.
    let far_piece = |f: &Far, j: Option<usize>| -> Option<(&'static str, String)> {
        kit?;
        match (f.rel, j) {
            (Rel::Out, Some(j)) => Some(("link", f.ids[j].clone())),
            (Rel::Shared, _) => Some(("lan", f.key.clone())),
            _ => None,
        }
    };
    let ports_off: Off = off(
        open.iter()
            .filter(|o| o.owner.project == sel && o.proto != "HTTPS" && manages(&o.project))
            .map(|o| form_id("port", &o.project, &o.spec))
            .collect(),
        "un port ouvert".into(),
        "an open port".into(),
    );
    let mut direct: Vec<u16> = stops
        .iter()
        .flat_map(|s| s.direct.iter().copied())
        .collect();
    direct.sort();
    let (any_pub, any_priv) = (
        stops.iter().any(|s| s.web == Some(true)),
        stops.iter().any(|s| s.web == Some(false)),
    );
    let (any_link, any_lan) = (
        far.iter().any(|f| f.rel != Rel::Shared),
        far.iter().any(|f| f.rel == Rel::Shared),
    );
    let ports = format!(
        "Port{} {}{}",
        if direct.len() > 1 { "s" } else { "" },
        direct
            .iter()
            .take(2)
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(", "),
        if direct.len() > 2 { "…" } else { "" }
    );
    let zone = say(
        format!("Réseau privé : {}", ctx.label(sel)),
        format!("Private network: {}", ctx.label(sel)),
    );
    let together = (stops.len() > 1).then(|| {
        say(
            format!("ses {} conteneurs se parlent entre eux", stops.len()),
            format!("its {} containers talk to each other", stops.len()),
        )
    });
    let at = |pos: Option<(i32, i32, i32)>| {
        pos.map(|(x, y, w)| format!("left:{x}px;top:{y}px;width:{w}px"))
    };
    let stop = |s: &Stop, pos: Option<(i32, i32, i32)>| {
        let state = crate::ops::shown_state(&ctx.st, &s.p.name, &ctx.status(&s.p.name).state);
        let mine = manages(&s.p.name);
        // The pieces it takes: the access it doesn't have yet, a domain name with a web port.
        let accept = mine.then(|| {
            let mut v = vec!["port", "link", "lan", "newlan"];
            match s.web {
                Some(true) => v.push("priv"),
                Some(false) => v.push("pub"),
                None => {}
            }
            if kit.is_some_and(|k| k.http.contains(&s.p.name)) {
                v.push("domain");
            }
            v.join(" ")
        });
        let has = mine.then(|| {
            let linked = links
                .iter()
                .filter(|l| l.from.name == s.p.name)
                .map(|l| format!("link:{}", l.to));
            linked
                .chain(
                    s.p.networks
                        .iter()
                        .filter_map(|n| docker::lan_name(&n.network))
                        .map(|n| format!("lan:{n}")),
                )
                .collect::<Vec<_>>()
                .join(" ")
        });
        html! {
            a.rs-node href={"/projects/" (s.p.name)} style=[at(pos)] draggable=[mine.then_some("false")]
                data-node=[mine.then_some(&s.p.name)] data-label=[mine.then_some(&s.name)] data-accept=[accept] data-has=[has] {
                span.ic { (icon(s.icon)) }
                span.tx {
                    b { span class={"dot " (state)} data-live={(s.p.name) ":dot"} title=(state_label(&state)) {} (s.name) }
                    span { (s.what) }
                    @match s.web {
                        Some(true) => { span.a.on { (icon_c("globe", "sm")) "ouvert à tous" } },
                        Some(false) => { span.a { (icon_c("lock", "sm")) "connexion demandée" } },
                        None if !s.direct.is_empty() => { span.a.on { (icon_c("plug", "sm")) "port ouvert à tous" } },
                        None => { span.a.none { "invisible d'Internet" } },
                    }
                }
            }
        }
    };
    let visitors = |pos: Option<(i32, i32, i32)>| {
        html! {
            div.rs-node.out style=[at(pos)] { span.ic { (icon("players")) } span.tx { b { "Visiteurs" } span { "tout Internet" } } }
        }
    };
    let gate = |pos: Option<(i32, i32, i32)>| {
        html! {
            div.rs-node.gate style=[at(pos)] { span.ic { (icon("door")) } span.tx { b { "DevHub" } span { "la porte d'entrée" } span { "vérifie qui entre" } } }
        }
    };
    let gate_direct = |pos: Option<(i32, i32, i32)>| {
        html! {
            div.rs-node.gate.direct style=[at(pos)] data-rm=[ports_off.as_ref().map(|o| &o.0)] data-hint=[ports_off.as_ref().map(|o| &o.1)] data-bin=[ports_off.as_ref().map(|o| &o.2)] { span.ic { (icon("plug")) } span.tx { b { (ports) } span { "entrée directe" } span { "sans vérification" } } }
        }
    };
    let far_node = |f: &Far, j: usize, pos: Option<(i32, i32, i32)>| {
        html! {
            @let n = &f.nodes[j];
            @let inner = html! { span.ic { (icon(n.1)) } span.tx { b { (n.0) } span { (n.2) } } };
            @let (o, pc) = (far_off(f, Some(j)), far_piece(f, Some(j)));
            @let (rm, hint, bin) = (o.as_ref().map(|o| &o.0), o.as_ref().map(|o| &o.1), o.as_ref().map(|o| &o.2));
            @let (piece, value) = (pc.as_ref().map(|p| p.0), pc.as_ref().map(|p| &p.1));
            @let (win, nf, vf) = piece.map(lands).unwrap_or((None, None, None));
            @match &f.href {
                Some(h) => { a.rs-node.far href=(h) style=[at(pos)] draggable=[pc.as_ref().map(|_| "false")] data-piece=[piece] data-value=[value] data-win=[win] data-node-field=[nf] data-value-field=[vf] data-rm=[rm] data-hint=[hint] data-bin=[bin] { (inner) } },
                None => { div.rs-node.far style=[at(pos)] data-piece=[piece] data-value=[value] data-win=[win] data-node-field=[nf] data-value-field=[vf] data-rm=[rm] data-hint=[hint] data-bin=[bin] { (inner) } },
            }
        }
    };
    // A shared network: its frame is the piece, and what leaves it.
    let lan_attrs = |f: &Far| -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        if f.rel != Rel::Shared {
            return (None, None, None, None);
        }
        let o = far_off(f, None);
        (
            far_piece(f, None).map(|p| p.1),
            o.as_ref().map(|o| o.0.clone()),
            o.as_ref().map(|o| o.1.clone()),
            o.map(|o| o.2),
        )
    };
    // Its own domain names, under the front door: each is taken off from here.
    let names = |pos: Option<String>| {
        html! {
            @if let Some(k) = kit.filter(|k| !k.names.is_empty()) {
                div.rs-names style=[pos] {
                    span.k { "Noms de domaine" }
                    @for (host, to) in &k.names {
                        @let who = stops.iter().find(|s| &s.p.name == to).map(|s| s.name.as_str()).unwrap_or(to);
                        span.rs-name title={(host) " → " (who)} data-rm=(form_id("dom", to, host)) data-hint=(say(format!("Retirer {host}\u{a0}?"), format!("Remove {host}?"))) data-bin=(say(format!("Lâche ici pour retirer {host}"), format!("Drop here to remove {host}"))) {
                            b { (host) } em { "→ " (who) }
                        }
                    }
                }
            }
        }
    };
    let names_h = kit
        .map(|k| k.names.len() as i32)
        .filter(|n| *n > 0)
        .map(|n| 12 + 18 + n * 31)
        .unwrap_or(0);

    // ---- Wide: columns at fixed places, so that the cables join the right boxes ----
    const VIS_W: i32 = 128;
    const GATE_X: i32 = 150;
    const GATE_W: i32 = 156;
    const ZONE_X: i32 = 340;
    const ZONE_W: i32 = 206;
    const NODE_X: i32 = 348;
    const NODE_W: i32 = 190;
    const FAR_X: i32 = 608;
    const FAR_W: i32 = 172;
    const FNODE_X: i32 = 620;
    const FNODE_W: i32 = 148;
    const WIDTH: i32 = 780;
    const TOP: i32 = 24;
    const NODE_H: i32 = 70;
    const STEP: i32 = 80;
    const GATE_H: i32 = 72;
    const VIS_H: i32 = 54;
    const FNODE_H: i32 = 52;
    const FSTEP: i32 = 60;
    let n = stops.len() as i32;
    let mid_h = 26 + n * STEP - 10 + if n > 1 { 32 } else { 14 };
    let far_h = |f: &Far| {
        if f.nodes.is_empty() {
            54
        } else {
            22 + f.nodes.len() as i32 * FSTEP - 8 + 28
        }
    };
    let far_total: i32 = far.iter().map(far_h).sum::<i32>() + 22 * (far.len() as i32 - 1).max(0);
    let gates = 1 + i32::from(!direct.is_empty());
    let gates_h = gates * GATE_H + (gates - 1) * 14;
    let body = mid_h.max(far_total).max(gates_h + names_h);
    let height = TOP + body + 10;
    let mid_top = TOP + (body - mid_h) / 2;
    let node_y = |i: usize| mid_top + 26 + i as i32 * STEP;
    let gate_top = TOP + (body - gates_h - names_h) / 2;
    let (gate_cy, direct_cy) = (gate_top + GATE_H / 2, gate_top + GATE_H + 14 + GATE_H / 2);
    let vis_top = gate_top + (gates_h - VIS_H) / 2;
    let mut far_tops: Vec<i32> = Vec::new();
    let mut y = TOP + (body - far_total) / 2;
    for f in &far {
        far_tops.push(y);
        y += far_h(f) + 22;
    }
    let curve = |x1: i32, y1: i32, x2: i32, y2: i32| {
        let m = (x1 + x2) / 2;
        format!("M{x1} {y1} C{m} {y1} {m} {y2} {x2} {y2}")
    };
    // (class, path, an arrow at its start, an arrow at its end)
    let mut cables: Vec<(&'static str, String, bool, bool)> = vec![(
        "base",
        curve(VIS_W, vis_top + VIS_H / 2, GATE_X, gate_cy),
        false,
        false,
    )];
    if !direct.is_empty() {
        cables.push((
            "base",
            curve(VIS_W, vis_top + VIS_H / 2, GATE_X, direct_cy),
            false,
            false,
        ));
    }
    let web_stops: Vec<usize> = (0..stops.len())
        .filter(|i| stops[*i].web.is_some())
        .collect();
    for (k, i) in web_stops.iter().enumerate() {
        let s = &stops[*i];
        let from = gate_cy + (k as i32 * 2 - (web_stops.len() as i32 - 1)) * 7;
        let to = node_y(*i) + NODE_H / 2 - if s.direct.is_empty() { 0 } else { 10 };
        cables.push((
            if s.web == Some(true) { "pub" } else { "priv" },
            curve(GATE_X + GATE_W, from, NODE_X, to),
            false,
            true,
        ));
    }
    for (i, s) in stops
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.direct.is_empty())
    {
        let to = node_y(i) + NODE_H / 2 + if s.web.is_some() { 10 } else { 0 };
        cables.push((
            "pub",
            curve(GATE_X + GATE_W, direct_cy, NODE_X, to),
            false,
            true,
        ));
    }
    let mut leaving: HashMap<usize, i32> = HashMap::new();
    for (f, top) in far.iter().zip(&far_tops) {
        for (from, node) in &f.wires {
            let k = leaving.entry(*from).or_insert(0);
            let y1 = node_y(*from) + NODE_H / 2 - 14 + (*k % 4) * 9;
            *k += 1;
            let (x2, y2) = match node {
                Some(j) => (FNODE_X, top + 22 + *j as i32 * FSTEP + FNODE_H / 2),
                None => (FAR_X, top + far_h(f) / 2),
            };
            cables.push(match f.rel {
                Rel::Out => ("link", curve(NODE_X + NODE_W, y1, x2, y2), false, true),
                Rel::In => ("link", curve(NODE_X + NODE_W, y1, x2, y2), true, false),
                Rel::Shared => ("lan", curve(NODE_X + NODE_W, y1, x2, y2), true, true),
            });
        }
    }
    let wide = html! {
        div.rs-scroll {
            div.rs style={"width:" (WIDTH) "px;height:" (height) "px"} {
                span.rs-col style={"left:0;top:" (vis_top - 20) "px"} { "Internet" }
                span.rs-col style={"left:" (GATE_X) "px;top:" (gate_top - 20) "px"} { "Ton serveur" }
                div.rs-zone style={"left:" (ZONE_X) "px;top:" (mid_top) "px;width:" (ZONE_W) "px;height:" (mid_h) "px"} {
                    span.zl { (zone) }
                    @if let Some(t) = &together { span.zf { (t) } }
                }
                @for (f, top) in far.iter().zip(&far_tops) {
                    @let (value, rm, hint, bin) = lan_attrs(f);
                    div class={"rs-zone" (if f.rel == Rel::Shared { " lan" } else { "" })} style={"left:" (FAR_X) "px;top:" (top) "px;width:" (FAR_W) "px;height:" (far_h(f)) "px"}
                        data-piece=[value.as_ref().map(|_| "lan")] data-value=[&value] data-win=[value.as_ref().map(|_| "dlg-join")] data-node-field=[value.as_ref().map(|_| "project")] data-value-field=[value.as_ref().map(|_| "network")] data-rm=[rm] data-hint=[hint] data-bin=[bin] {
                        span.zl title=(f.title) { (f.title) }
                        span.zf title=(f.note) { (f.note) }
                    }
                }
                svg.rs-wires viewBox={"0 0 " (WIDTH) " " (height)} width=(WIDTH) height=(height) aria-hidden="true" {
                    defs {
                        @for c in ["pub", "priv", "link", "lan"] {
                            marker id={"rs-to-" (c)} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto" { path class=(c) d="M1 1 9 5 1 9z" {} }
                            marker id={"rs-from-" (c)} viewBox="0 0 10 10" refX="2" refY="5" markerWidth="7" markerHeight="7" orient="auto" { path class=(c) d="M9 1 1 5 9 9z" {} }
                        }
                    }
                    @for (c, d, start, end) in &cables {
                        path class={"c " (c)} d=(d) marker-start=[start.then(|| format!("url(#rs-from-{c})"))] marker-end=[end.then(|| format!("url(#rs-to-{c})"))] {}
                    }
                }
                (visitors(Some((0, vis_top, VIS_W))))
                (gate(Some((GATE_X, gate_top, GATE_W))))
                @if !direct.is_empty() { (gate_direct(Some((GATE_X, gate_top + GATE_H + 14, GATE_W)))) }
                (names(Some(format!("left:0;top:{}px;width:{}px", gate_top + gates_h + 12, GATE_X + GATE_W))))
                @for (i, s) in stops.iter().enumerate() { (stop(s, Some((NODE_X, node_y(i), NODE_W)))) }
                @for (f, top) in far.iter().zip(&far_tops) {
                    @for j in 0..f.nodes.len() { (far_node(f, j, Some((FNODE_X, top + 22 + j as i32 * FSTEP, FNODE_W)))) }
                }
            }
        }
        @if kit.is_some() { div.dnd-bin hidden { (icon_c("x", "sm")) span {} } }
    };

    // ---- Narrow: the same path from top to bottom, each step under the one before ----
    let tall = html! {
        (visitors(None))
        span.rs-down {}
        div.rs-gates { (gate(None)) @if !direct.is_empty() { (gate_direct(None)) } (names(None)) }
        span.rs-down.two {
            @if any_pub || !direct.is_empty() { em.pub { "ouvert à tous" } }
            @if any_priv { em.priv { "connexion demandée" } }
            @if !any_pub && !any_priv && direct.is_empty() { em.shut { "rien n'entre : ni adresse, ni port ouvert" } }
        }
        div.rs-zone {
            span.zl { (zone) }
            @for s in &stops { (stop(s, None)) }
            @if let Some(t) = &together { span.zf { (t) } }
        }
        @for f in &far {
            span.rs-down.two { @if f.rel == Rel::Shared { em.lan { "réseau partagé" } } @else { em.link { "liaison" } } }
            @let (value, rm, hint, bin) = lan_attrs(f);
            div class={"rs-zone" (if f.rel == Rel::Shared { " lan" } else { "" })} data-piece=[value.as_ref().map(|_| "lan")] data-value=[&value] data-win=[value.as_ref().map(|_| "dlg-join")] data-node-field=[value.as_ref().map(|_| "project")] data-value-field=[value.as_ref().map(|_| "network")] data-rm=[rm] data-hint=[hint] data-bin=[bin] {
                span.zl { (f.title) }
                @for j in 0..f.nodes.len() { (far_node(f, j, None)) }
                span.zf { (f.note) }
            }
        }
    };

    // The pieces: what each does is said when it is held (`data-hint`).
    let piece = |kind: &str, value: &str, hint: String, cls: &str, inner: Markup| {
        html! {
            @let (win, nf, vf) = lands(kind);
            // The access is the container's own form (its switch, below).
            @let form = matches!(kind, "pub" | "priv").then(|| form_id("acc", "{node}", "").replace("_node_", "{node}"));
            button class={"rs-piece" (cls)} type="button" data-piece=(kind) data-value=(value) data-hint=(hint) data-win=[win] data-node-field=[nf] data-value-field=[vf] data-form=[form] { (inner) }
        }
    };
    let pieces = html! {
        @if let Some(k) = kit {
            div.rs-kit {
                div.kt {
                    b.kt-mouse { "Glisse une pièce sur un conteneur" } b.kt-touch { "Touche une pièce, puis un conteneur" }
                    span.kt-mouse { "pour retirer, glisse un élément du schéma vers « Retirer »" } span.kt-touch { "pour retirer, touche un élément du schéma" }
                }
                div.kg {
                    span.k { "Depuis Internet" }
                    (piece("pub", "", say("Ouvert à tous : choisis le conteneur à ouvrir".into(), "Open to all: pick the container to open".into()), " pub", html! { (icon_c("globe", "sm")) "Ouvert à tous" }))
                    (piece("priv", "", say("Connexion demandée : choisis le conteneur à protéger".into(), "Sign-in required: pick the container to protect".into()), "", html! { (icon_c("lock", "sm")) "Connexion demandée" }))
                    (piece("port", "", say("Port : choisis le conteneur où l'ouvrir".into(), "Port: pick the container to open it on".into()), "", html! { (icon_c("plug", "sm")) "Port" }))
                    @if !k.http.is_empty() {
                        (piece("domain", "", say("Nom de domaine : choisis le conteneur où il mène".into(), "Domain name: pick the container it leads to".into()), "", html! { (icon_c("link", "sm")) "Nom de domaine" }))
                    }
                }
                @if !k.targets.is_empty() {
                    div.kg.many {
                        span.k { "Projets" }
                        @for (name, label, project) in &k.targets {
                            (piece("link", name, say(format!("{label} : choisis le conteneur qui doit le joindre"), format!("{label}: pick the container that must reach it")), "", html! { (ctx.avatar(project, "sm", None)) (label) }))
                        }
                    }
                }
                @if !k.nets.is_empty() || k.new_net {
                    div.kg.many {
                        span.k { "Réseaux partagés" }
                        @for (name, label) in &k.nets {
                            (piece("lan", name, say(format!("{label} : choisis le conteneur à y ajouter"), format!("{label}: pick the container to add to it")), " lan", html! { (icon_c("network", "sm")) (label) }))
                        }
                        @if k.new_net {
                            (piece("newlan", "", say("Nouveau réseau partagé : choisis le conteneur à y mettre".into(), "New shared network: pick the container to put on it".into()), " new", html! { (icon_c("plus", "sm")) "Nouveau" }))
                        }
                    }
                }
            }
            div.dnd-bar hidden role="status" { span {} button.rm type="button" hidden { "Retirer" } button.no type="button" { "Annuler" } }
        }
    };

    html! {
        div.rs-path data-dnd=[kit.map(|_| say("Poser ici".into(), "Put here".into()))] {
        (pieces)
        div.rs-wide { (wide) }
        div.rs-tall { (tall) @if kit.is_some() { div.dnd-bin hidden { (icon_c("x", "sm")) span {} } } }
        div.rs-legend {
            @if any_pub || !direct.is_empty() { span { i.pub {} "ouvert à tous" } }
            @if any_priv { span { i.priv {} "il faut être connecté à DevHub" } }
            @if any_link { span { i.link {} "liaison : un projet en joint un autre par son nom" } }
            @if any_lan { span { i.lan {} "réseau partagé : tous s'y joignent" } }
            span { i.zone {} "réseau privé : invisible des autres projets" }
        }
        }
    }
}

pub async fn page(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let admin = ctx.profile.admin;
    let builder = crate::lan::builds(&ctx.profile);
    let part = Part::of(&q);
    let en = crate::i18n::en();
    let say = crate::lan::say;
    let plural = |n: usize| if n > 1 { "s" } else { "" };
    // Each project once (of one container or of several), in the order of the list.
    let mut owners: Vec<String> = Vec::new();
    for p in &ctx.projects {
        let o = owner(p).project;
        if !owners.contains(&o) {
            owners.push(o);
        }
    }

    // Deleting a shared network counts the projects this profile doesn't see too.
    let everyone = if builder && !admin && part == Part::Shared {
        db::list_projects(&st.db.lock().unwrap()).unwrap_or_default()
    } else {
        Vec::new()
    };
    let (domains, routes) = {
        let c = st.db.lock().unwrap();
        let domains: HashMap<String, Vec<(String, u16)>> = ctx
            .projects
            .iter()
            .map(|p| (p.name.clone(), db::domains_of(&c, &p.name)))
            .collect();
        let routes: HashMap<String, Vec<db::Route>> = ctx
            .stacks
            .iter()
            .map(|s| (s.name.clone(), db::routes_of(&c, &s.name)))
            .collect();
        (domains, routes)
    };
    let web = web_rows(&st, &ctx.projects, &ctx.stacks, &domains, &routes);
    let open = open_ports(&st, &ctx.projects);
    let links: Vec<Link> = links(&ctx.projects);
    let (shared, presets) = {
        let c = st.db.lock().unwrap();
        (db::shared_networks(&c), db::net_presets(&c))
    };
    let all_shared = shared.clone();
    // Containers made outside DevHub: their published ports are open on the server too.
    let others = if admin && matches!(part, Part::Projects | Part::Shared) {
        docker::others(&st.docker, &ctx.names(), st.cfg.self_container.as_deref()).await
    } else {
        Vec::new()
    };
    let outside_ports: Vec<(&docker::Other, u16, u16, String)> = others
        .iter()
        .flat_map(|o| {
            o.ports
                .iter()
                .map(move |(h, c, pr)| (o, *h, *c, pr.to_uppercase()))
        })
        .collect();

    // The project whose sheet is shown: the one asked for (`?project=`), else the first.
    let asked: Option<&str> = q
        .get("project")
        .map(String::as_str)
        .filter(|n| owners.iter().any(|o| o == n) || (*n == OUTSIDE && !outside_ports.is_empty()));
    let sel: &str =
        asked
            .or(owners.first().map(String::as_str))
            .unwrap_or(if outside_ports.is_empty() {
                ""
            } else {
                OUTSIDE
            });
    let mine = |p: &Project| owner(p).project == sel;
    let in_sel = |name: &str| ctx.projects.iter().any(|p| p.name == name && mine(p));

    // Docker's own view (names, subnets, addresses): the chosen project's networks on its
    // sheet, all of them under « Réseaux partagés ».
    let mut nets = plan_networks(&ctx.projects, &ctx.stacks).0;
    if part == Part::Projects {
        nets.retain(|x| {
            x.owner.as_ref().is_some_and(|o| o.project == sel)
                || x.members
                    .iter()
                    .any(|m| m.project.as_deref().is_some_and(|p| in_sel(p)))
        });
    }
    if matches!(part, Part::Projects | Part::Shared) {
        let live =
            futures_util::future::join_all(nets.iter().map(|n| inspect(&st.docker, &n.name))).await;
        for (n, l) in nets.iter_mut().zip(live) {
            merge(n, l, admin, st.cfg.self_container.as_deref());
        }
    }
    // The other Docker networks of the server, for an admin.
    let known: HashSet<&str> = nets.iter().map(|n| n.name.as_str()).collect();
    let other_nets: Vec<(String, String, Vec<String>)> = if admin && part == Part::Shared {
        let list = st
            .docker
            .list_networks::<String>(None)
            .await
            .unwrap_or_default();
        let mut v: Vec<(String, String, Vec<String>)> = Vec::new();
        for n in list {
            let Some(name) = n.name else { continue };
            if known.contains(name.as_str())
                || docker::is_devhub_network(&name)
                || matches!(name.as_str(), "host" | "none")
            {
                continue;
            }
            let on: Vec<String> = others
                .iter()
                .filter(|o| o.networks.contains(&name))
                .map(|o| o.name.clone())
                .collect();
            v.push((name, n.driver.unwrap_or_default(), on));
        }
        v.sort();
        v
    } else {
        Vec::new()
    };

    // Forms come back to where they were sent from: the part, and the project's sheet.
    let url_here = here(
        part,
        if part == Part::Projects && !sel.is_empty() {
            Some(sel)
        } else {
            None
        },
    );
    let back = html! { input type="hidden" name="back" value=(url_here); };
    // Public / Privé: a switch for a profile that manages the container (the project's tab
    // does the same), the word alone for the others. The access is the container's, for all
    // its addresses.
    // A TCP/UDP port: open to all, or « connexion demandée » (only the addresses opened from
    // the access page, `portguard`), switched by who manages its container.
    let guard_ok = crate::portguard::supported(&st);
    let port_toggle = |o: &Open| {
        html! {
            span class={"r2-acc" (if o.public { " on" } else { "" })} {
                span.w { @if o.public { (icon_c("plug", "sm")) "Ouvert à tous" } @else { (icon_c("lock", "sm")) "Connexion demandée" } }
                @if !o.public { a.link.sm href={"/access?project=" (o.owner.project)} { "Accès" } }
                @if ctx.profile.manages(&o.project) && (guard_ok || !o.public) {
                    form.inline method="post" id=(form_id("guard", &o.project, &o.spec)) action={"/projects/" (o.project) "/port-guard"}
                        data-confirm=[o.public.then(|| if en { format!("Ask to sign in for port {}?", o.port) } else { format!("Demander une connexion pour le port {} ?", o.port) })]
                        data-confirm-body=[o.public.then_some(if en { "Only the addresses opened from DevHub's access page will get in. The others see a message with the link (Minecraft, HTTP, databases…). The container is recreated." } else { "Seules les adresses ouvertes depuis la page d'accès de DevHub pourront entrer. Les autres voient un message avec le lien (Minecraft, HTTP, bases de données…). Le conteneur est recréé." })]
                        data-tone="neutral" data-confirm-ok=[o.public.then_some(if en { "Ask to sign in" } else { "Demander une connexion" })]
                        data-ask=[(!o.public).then(|| if en { format!("Open port {} to all?", o.port) } else { format!("Ouvrir le port {} à tous ?", o.port) })]
                        data-ask-body=[(!o.public).then_some(if en { "Anyone will be able to connect, without DevHub. The container is recreated." } else { "Tout le monde pourra s'y connecter, sans passer par DevHub. Le conteneur est recréé." })]
                        data-ask-ok=[(!o.public).then_some(if en { "Open to all" } else { "Ouvrir à tous" })] data-ask-tone="warn" {
                        (back)
                        input type="hidden" name="spec" value=(o.spec);
                        input type="hidden" name="on" value=(if o.public { "1" } else { "0" });
                        button.switch type="submit" role="switch" aria-checked=(o.public) title=(if o.public { "Demander une connexion" } else { "Ouvrir à tous" }) aria-label=(if o.public { "Demander une connexion" } else { "Ouvrir à tous" }) { span {} }
                    }
                }
            }
        }
    };
    let toggle = |project: &str, public: bool| {
        html! {
            span class={"r2-acc" (if public { " on" } else { "" })} {
                span.w { @if public { (icon_c("globe", "sm")) "Public" } @else { (icon_c("lock", "sm")) "Privé" } }
                @if ctx.profile.manages(project) {
                    form.inline method="post" id=(form_id("acc", project, "")) action={"/projects/" (project) "/" (if public { "private" } else { "public" })}
                        data-confirm=[(!public).then(|| if en { format!("Make {project} public?") } else { format!("Rendre {project} public ?") })]
                        data-confirm-body="Toutes ses adresses s'ouvriront sans connexion à DevHub." data-tone="warn" data-confirm-ok="Rendre public"
                        data-ask=[public.then(|| if en { format!("Make {project} private?") } else { format!("Rendre {project} privé ?") })]
                        data-ask-body=[public.then_some(if en { "Its addresses will only open for people signed in to DevHub." } else { "Ses adresses ne s'ouvriront plus que pour les personnes connectées à DevHub." })]
                        data-ask-ok=[public.then_some(if en { "Make private" } else { "Rendre privé" })] {
                        (back)
                        button.switch type="submit" role="switch" aria-checked=(public) title=(if public { "Rendre privé" } else { "Rendre public" }) aria-label=(if public { "Rendre privé" } else { "Rendre public" }) { span {} }
                    }
                }
            }
        }
    };
    let link_from: Vec<&Project> = ctx
        .projects
        .iter()
        .filter(|p| ctx.profile.manages(&p.name))
        .collect();
    let label = |p: &Project| {
        let o = owner(p);
        match o.container {
            Some(c) => format!("{} / {c}", ctx.label(&o.project)),
            None => ctx.label(&o.project).to_string(),
        }
    };
    let label_of = |name: &str| {
        ctx.projects
            .iter()
            .find(|p| p.name == name)
            .map(|p| label(p))
            .unwrap_or_else(|| name.to_string())
    };
    let state_dot = |name: &str| {
        let s = crate::ops::shown_state(&ctx.st, name, &ctx.status(name).state);
        html! { span class={"dot " (s)} title=(state_label(&s)) {} }
    };
    // How a project is reached from the Internet, in a few words: (icon, words, open to all).
    let reach = |o: &str| -> (&'static str, String, bool) {
        let rows: Vec<&Web> = web.iter().filter(|w| w.owner.project == o).collect();
        let public = rows.iter().filter(|w| w.public).count();
        let direct = open
            .iter()
            .filter(|x| x.owner.project == o && x.proto != "HTTPS")
            .count();
        let port = if direct > 0 {
            say(" · port ouvert".into(), " · open port".into())
        } else {
            String::new()
        };
        match (rows.len(), public) {
            (0, _) if direct > 0 => ("plug", say("Port ouvert".into(), "Open port".into()), true),
            (0, _) => ("", say("Interne".into(), "Internal".into()), false),
            (n, p) if p == n => ("globe", format!("Public{port}"), true),
            (_, 0) => (
                "lock",
                format!("{}{port}", say("Privé".into(), "Private".into())),
                direct > 0,
            ),
            (n, p) => ("globe", format!("{}{port}", web_split(p, n - p)), true),
        }
    };

    let head = html! {
        div.page-head.nhead {
            div {
                h1 { (part.title()) }
                p.lead {
                    @match part {
                        Part::Projects => "Choisis un projet : qui peut l'ouvrir depuis Internet, et à quels projets il parle.",
                        Part::Schema => "Tout le serveur d'un coup d'œil : les visiteurs entrent par DevHub ou par un port direct, et chaque projet reste sur son réseau.",
                        Part::Shared => "Un réseau partagé est un réseau local privé commun à plusieurs projets : tous ceux que tu y mets se joignent par leur nom, et restent isolés des autres.",
                        Part::Presets => "Des réglages réseau nommés (par exemple « Site public » ou « Interne seulement »), à appliquer à un projet en un clic. Changer une configuration ensuite ne change pas les projets.",
                    }
                }
            }
        }
        (flash(&q))
    };

    let content = match part {
        // ---- The projects, and the network sheet of the one chosen ----
        Part::Projects => {
            let members: Vec<&Project> = ctx.projects.iter().filter(|p| mine(p)).collect();
            let is_stack = ctx.stacks.iter().any(|s| s.name == sel);
            let managed: Vec<&Project> = members
                .iter()
                .copied()
                .filter(|p| ctx.profile.manages(&p.name))
                .collect();
            // Its addresses, by the container behind them: the access is the container's.
            let mut units: Vec<(&Project, Vec<&Web>)> = Vec::new();
            for w in web.iter().filter(|w| w.owner.project == sel) {
                let Some(p) = members.iter().copied().find(|p| p.name == w.project) else {
                    continue;
                };
                match units.iter_mut().find(|(u, _)| u.name == p.name) {
                    Some((_, v)) => v.push(w),
                    None => units.push((p, vec![w])),
                }
            }
            let direct: Vec<&Open> = open
                .iter()
                .filter(|o| o.owner.project == sel && o.proto != "HTTPS")
                .collect();
            let out: Vec<&Link> = links
                .iter()
                .filter(|l| mine(l.from) && !in_sel(l.to))
                .collect();
            let inc: Vec<&Link> = links
                .iter()
                .filter(|l| in_sel(l.to) && !mine(l.from))
                .collect();
            // The shared networks it is on: (network, its container there, the other projects there).
            let joined: Vec<(&db::SharedNet, &Project, Vec<String>)> = shared
                .iter()
                .flat_map(|n| {
                    let on = crate::lan::members(&ctx.projects, &n.name);
                    let with: Vec<String> = dedup_names(
                        on.iter()
                            .filter(|m| !in_sel(m))
                            .map(|m| {
                                ctx.projects
                                    .iter()
                                    .find(|p| p.name == **m)
                                    .map(|p| ctx.label(&owner(p).project).to_string())
                                    .unwrap_or_else(|| (*m).clone())
                            })
                            .collect(),
                    );
                    members
                        .iter()
                        .copied()
                        .filter(|p| on.contains(&p.name))
                        .map(|p| (n, p, with.clone()))
                        .collect::<Vec<_>>()
                })
                .collect();
            // Web ports a domain may point at: (value "container:port", label).
            let domain_targets: Vec<(String, String)> = managed
                .iter()
                .flat_map(|p| {
                    p.http_ports().map(move |m| {
                        (
                            format!("{}:{}", p.name, m.container),
                            if is_stack {
                                format!("{} :{}", p.short_label(), m.container)
                            } else {
                                format!(":{}", m.container)
                            },
                        )
                    })
                })
                .collect();
            // Projects it may be linked to: the others, databases first.
            let targets: Vec<&Project> = ctx
                .projects
                .iter()
                .filter(|o| o.is_database() && !mine(o))
                .chain(ctx.projects.iter().filter(|o| !o.is_database() && !mine(o)))
                .collect();
            let joinable: Vec<&db::SharedNet> = shared
                .iter()
                .filter(|n| {
                    let on = crate::lan::members(&ctx.projects, &n.name);
                    managed.iter().any(|p| !on.contains(&p.name))
                })
                .collect();
            // Which of its containers a form is about: chosen when it has several.
            let which = |field: &str, label: &str| {
                html! {
                    @if let [p] = managed.as_slice() { input type="hidden" name=(field) value=(p.name); }
                    @else {
                        label.field { span.lbl { (label) }
                            select.sel name=(field) required { @for p in &managed { option value=(p.name) selected[q.get("from") == Some(&p.name)] { (p.short_label()) } } }
                        }
                    }
                }
            };
            let bad_domain = q.contains_key("err") && q.contains_key("host");
            let bad_port = q.contains_key("err") && q.contains_key("port");
            let bad_net = q.contains_key("err") && q.contains_key("new");
            // What is set by hand on the picture, with the same forms as below.
            let kit = Kit {
                managed: managed.iter().map(|p| p.name.clone()).collect(),
                http: managed
                    .iter()
                    .filter(|p| p.http_ports().next().is_some())
                    .map(|p| p.name.clone())
                    .collect(),
                targets: targets
                    .iter()
                    .map(|o| (o.name.clone(), label(o), owner(o).project))
                    .collect(),
                nets: joinable
                    .iter()
                    .map(|n| (n.name.clone(), n.label().to_string()))
                    .collect(),
                new_net: builder,
                names: web
                    .iter()
                    .filter(|w| {
                        w.owner.project == sel
                            && w.kind == Kind::Domain
                            && ctx.profile.manages(&w.project)
                    })
                    .map(|w| {
                        (
                            w.url
                                .split_once("://")
                                .map(|x| x.1)
                                .unwrap_or(&w.url)
                                .to_string(),
                            w.project.clone(),
                        )
                    })
                    .collect(),
            };
            html! {
                @if owners.is_empty() && outside_ports.is_empty() {
                    div.card { div.card-b.muted { "Aucun projet pour l'instant." } }
                } @else {
                    div class={"r2-two" (if asked.is_some() { " picked" } else { "" })} {
                        nav.card.r2-sidebar aria-label="Projets" {
                            @for o in &owners {
                                @let (ic, words, open_to_all) = reach(o);
                                a class={"r2-side" (if o == sel { " on" } else { "" }) (if open_to_all { " pub" } else { "" })} href=(here(Part::Projects, Some(o))) aria-current=[(o == sel).then_some("true")] {
                                    (ctx.avatar(o, "sm", None))
                                    b { (ctx.label(o)) }
                                    span.s { @if !ic.is_empty() { (icon_c(ic, "sm")) } (words) }
                                }
                            }
                            @if !outside_ports.is_empty() {
                                a class={"r2-side pub" (if sel == OUTSIDE { " on" } else { "" })} href=(here(Part::Projects, Some(OUTSIDE))) aria-current=[(sel == OUTSIDE).then_some("true")] {
                                    span.avatar.sm.r2-out { (icon_c("box", "sm")) }
                                    b { "Hors DevHub" }
                                    span.s { (icon_c("plug", "sm")) (say(format!("{0} port{1} ouvert{1}", outside_ports.len(), plural(outside_ports.len())), format!("{} open port{}", outside_ports.len(), plural(outside_ports.len())))) }
                                }
                            }
                        }
                        div.r2-sheet {
                            a.r2-back.only-m href=(HERE_PATH) { (icon_c("chevron-left", "sm")) "Tous les projets" }
                            @if sel == OUTSIDE {
                                div.card.r2-sh {
                                    div.h {
                                        span.avatar.sm.r2-out { (icon_c("box", "sm")) }
                                        span.n { b { "Hors DevHub" } span.muted { "conteneurs créés en dehors de DevHub" } }
                                    }
                                    section.sec {
                                        div.t { h3 { "Depuis Internet" } span.sub { "des ports ouverts à tous, que DevHub ne règle pas" } }
                                        @for (o, h, c, pr) in &outside_ports {
                                            div.r2-addr {
                                                a.u href={"/containers/" (o.name)} { (o.name) }
                                                span.tag { (pr) }
                                                span.to { (proxy::public_host(&st)) ":" (h) " → " (c) }
                                                span.end { span.pill.public { (icon_c("plug", "sm")) "Ouvert à tous" } }
                                            }
                                        }
                                    }
                                }
                            } @else {
                                div.card.r2-sh {
                                    div.h {
                                        (ctx.avatar(sel, "sm", None))
                                        span.n { b { (ctx.label(sel)) } @if is_stack { span.muted { (members.len()) " " (say(format!("conteneur{}", plural(members.len())), format!("container{}", plural(members.len())))) } } }
                                        a.btn.sm.ghost.end href=(if is_stack { format!("/stacks/{sel}") } else { format!("/projects/{sel}") }) { "Page du projet →" }
                                    }

                                    section.sec.rs-sec #path {
                                        div.t { h3 { (say(format!("Le chemin jusqu'à {}", ctx.label(sel)), format!("The way to {}", ctx.label(sel)))) } span.sub { "qui entre, par où, et à qui ce projet parle" } }
                                        (path_with(&ctx, sel, &web, &open, &links, &shared, Some(&kit)))
                                    }

                                    section.sec #internet {
                                        div.t { h3 { "Depuis Internet" } span.sub { @if !units.is_empty() { "allumé : ouvert à tous · éteint : il faut être connecté à DevHub" } @else if direct.iter().any(|o| !o.public) { "allumé : ouvert à tous · éteint : seulement les adresses ouvertes depuis DevHub" } @else if !direct.is_empty() { "des ports ouverts à tous, sans connexion à DevHub" } } }
                                        @if units.is_empty() && direct.is_empty() {
                                            p.r2-none { "Rien n'est joignable depuis Internet : ni adresse web, ni port ouvert." }
                                        }
                                        @for (p, rows) in &units {
                                            div.r2-unit {
                                                div.r2-uh {
                                                    @if is_stack { b.mono { (p.short_label()) } } @else { b { "Accès au site" } }
                                                    @if rows.len() > 1 { span.muted { (say(format!("ses {} adresses", rows.len()), format!("its {} addresses", rows.len()))) } }
                                                    span.end { (toggle(&p.name, p.public)) }
                                                }
                                                @for w in rows {
                                                    @let h = w.url.split_once("://").map(|x| x.1).unwrap_or(&w.url);
                                                    // Without a domain, the address is a port of the IP: closed from here.
                                                    @let ip_port = open.iter().find(|o| w.kind == Kind::Auto && o.proto == "HTTPS" && o.project == w.project && o.address == w.url).filter(|o| ctx.profile.manages(&o.project));
                                                    div.r2-addr {
                                                        a.u href=(w.url) target="_blank" rel="noopener" { (h) }
                                                        @match w.kind { Kind::Domain => { span.tag { "domaine perso" } }, Kind::Path => { span.tag { "chemin" } }, Kind::Auto => {} }
                                                        span.to { "→ " (w.to) }
                                                        @if w.kind == Kind::Domain && ctx.profile.manages(&w.project) {
                                                            form.inline.end method="post" id=(form_id("dom", &w.project, h)) action={"/projects/" (w.project) "/domain-remove"} data-confirm={"Retirer " (h) " ?"} data-confirm-body={"Cette adresse ne mènera plus à " (w.project) ". Tu pourras la rajouter plus tard."} data-tone="neutral" data-confirm-ok="Retirer" {
                                                                (back) input type="hidden" name="host" value=(h);
                                                                button.icon-btn.sm.bare type="submit" title="Retirer" aria-label={"Retirer " (h)} { (icon_c("x", "sm")) }
                                                            }
                                                        }
                                                        @if let Some(o) = ip_port {
                                                            form.inline.end method="post" action={"/projects/" (o.project) "/port-remove"} data-confirm={"Fermer le port " (o.port) " ?"} data-confirm-body={"Il est retiré des ports de " (o.project) " : son adresse ne répondra plus. Le conteneur est recréé, les fichiers sont gardés."} data-tone="warn" data-confirm-ok="Fermer le port" {
                                                                (back) input type="hidden" name="spec" value=(o.spec);
                                                                button.icon-btn.sm.bare type="submit" title="Fermer le port" aria-label={"Fermer le port " (o.port)} { (icon_c("x", "sm")) }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        @for o in &direct {
                                            div.r2-addr {
                                                span.u.plain { (o.spec) }
                                                @if let Some(c) = &o.owner.container { span.tag { (c) } }
                                                span.to { (o.address) " → " (o.app) }
                                                span.end {
                                                    (port_toggle(o))
                                                    @if ctx.profile.manages(&o.project) {
                                                        form.inline method="post" id=(form_id("port", &o.project, &o.spec)) action={"/projects/" (o.project) "/port-remove"} data-confirm={"Fermer le port " (o.port) " ?"} data-confirm-body={"Il est retiré des ports de " (o.project) " : son adresse ne répondra plus. Le conteneur est recréé, les fichiers sont gardés."} data-tone="warn" data-confirm-ok="Fermer le port" {
                                                            (back) input type="hidden" name="spec" value=(o.spec);
                                                            button.icon-btn.sm.bare type="submit" title="Fermer le port" aria-label={"Fermer le port " (o.port)} { (icon_c("x", "sm")) }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        @if !managed.is_empty() {
                                            div.r2-acts {
                                                @if !domain_targets.is_empty() { (opens("dlg-domain", "Ajouter un domaine")) }
                                                (opens("dlg-port", "Ouvrir un port"))
                                            }
                                        }
                                    }

                                    section.sec #between {
                                        div.t { h3 { "Entre projets" } span.sub { "une liaison branche ce projet sur le réseau privé d'un autre : il le joint par son nom, sans passer par Internet" } }
                                        @if is_stack { p.r2-none { "Ses conteneurs se joignent déjà entre eux par leur nom court." } }
                                        @else if out.is_empty() && inc.is_empty() && joined.is_empty() { p.r2-none { "Ce projet ne parle à aucun autre : il est seul sur son réseau privé." } }
                                        @for l in &out {
                                            div.r2-addr {
                                                span.u.plain { (icon_c("link", "sm")) @if is_stack { span.mono { (l.from.short_label()) } " " } (say("joint ".into(), "reaches ".into())) b { (label_of(l.to)) } }
                                                span.to { @if let Some(a) = &l.address { (a) } @if let Some(v) = l.var { " · " (v) } }
                                                @if ctx.profile.manages(&l.from.name) {
                                                    form.inline.end method="post" id=(form_id("unlink", &l.from.name, l.to)) action={"/projects/" (l.from.name) "/unlink"} data-confirm={"Délier " (l.to) " ?"} data-confirm-body={(l.from.name) " ne joindra plus " (l.to) ". Ses variables restent telles quelles."} data-tone="neutral" data-confirm-ok="Délier" {
                                                        (back) input type="hidden" name="target" value=(l.to);
                                                        button.icon-btn.sm.bare type="submit" title="Délier" aria-label={"Délier " (l.to)} { (icon_c("x", "sm")) }
                                                    }
                                                }
                                            }
                                        }
                                        @for l in &inc {
                                            div.r2-addr {
                                                span.u.plain { (icon_c("link", "sm")) (say("joint par ".into(), "reached by ".into())) a.link href=(here(Part::Projects, Some(&owner(l.from).project))) { b { (label(l.from)) } } }
                                                span.to { @if let Some(a) = &l.address { (a) } }
                                            }
                                        }
                                        @for (n, p, with) in &joined {
                                            div.r2-addr {
                                                span.u.plain { (icon_c("network", "sm")) b { (n.label()) } @if is_stack { " " span.mono { (p.short_label()) } } }
                                                span.to.words { @if with.is_empty() { (say("réseau partagé, seul dessus pour l'instant".into(), "shared network, alone on it for now".into())) } @else { (say("réseau partagé avec ".into(), "shared network with ".into())) (with.join(", ")) } }
                                                @if ctx.profile.manages(&p.name) {
                                                    form.inline.end method="post" id=(form_id("leave", &n.name, &p.name)) action={"/network/shared/" (n.name) "/leave"} data-confirm=(say(format!("Retirer {} du réseau {} ?", ctx.label(&p.name), n.label()), format!("Remove {} from the network {}?", ctx.label(&p.name), n.label()))) data-confirm-body="Il ne joindra plus les autres projets de ce réseau, ni eux lui." data-tone="neutral" data-confirm-ok="Retirer" {
                                                        (back) input type="hidden" name="project" value=(p.name);
                                                        button.icon-btn.sm.bare type="submit" title="Retirer" aria-label={"Retirer " (ctx.label(&p.name))} { (icon_c("x", "sm")) }
                                                    }
                                                }
                                            }
                                        }
                                        @if !managed.is_empty() && (!targets.is_empty() || !joinable.is_empty()) {
                                            div.r2-acts {
                                                @if !targets.is_empty() { (opens("dlg-link", "Lier à un projet")) }
                                                @if !joinable.is_empty() { (opens("dlg-join", "Ajouter à un réseau partagé")) }
                                            }
                                        }
                                    }

                                    details.r2-fold {
                                        summary { "Détails Docker" span.muted { "noms, sous-réseaux, adresses IP" } (icon_c("chevron-down", "sm")) }
                                        div.ndet-list {
                                            @if nets.is_empty() { span { b { "Réseau Docker" } " " (docker::network_name(sel)) } }
                                            @for n in &nets {
                                                span { b { "Réseau Docker" } " " (n.name) @if let Some(s) = &n.subnet { " · " (s) } }
                                                @for m in &n.members {
                                                    span.m {
                                                        b { (m.container) } " "
                                                        @match &m.ip { Some(ip) => (ip), None => "arrêté" }
                                                        @if m.project.is_none() { " · hors DevHub" } @else { " · " (say("répond à ".into(), "answers to ".into())) (m.names.join(", ")) }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                @if !domain_targets.is_empty() {
                                    dialog.fdlg #dlg-domain data-open-now[bad_domain] {
                                        form method="post" action="/network/domain" {
                                            (window_head("globe", "Ajouter un domaine", "Un nom de domaine à toi, qui mène à un site de ce projet."))
                                            div.fdlg-b {
                                                (back)
                                                label.field { span.lbl { "Nom de domaine" }
                                                    span class={"dinput" (if bad_domain { " bad" } else { "" })} {
                                                        @if let Some(apps) = &st.cfg.apps_domain {
                                                            input name="host" placeholder="app" required pattern="[a-zA-Z0-9\\-]+" aria-label="Nom du sous-domaine" value=[q.get("host")];
                                                            span { "." (apps) }
                                                        } @else {
                                                            input name="host" placeholder="app.example.com" required aria-label="Nom d'hôte" value=[q.get("host")];
                                                        }
                                                    }
                                                }
                                                @if let [(v, _)] = domain_targets.as_slice() { input type="hidden" name="target" value=(v); }
                                                @else {
                                                    label.field { span.lbl { "Vers" }
                                                        select.sel name="target" required {
                                                            @for (v, l) in &domain_targets { option value=(v) selected[q.get("target") == Some(v)] { (l) } }
                                                        }
                                                    }
                                                }
                                                p.help {
                                                    @if st.cfg.ip_mode { "Un enregistrement A vers " span.mono { (st.cfg.domain) } " ; le certificat HTTPS est créé à la première visite." }
                                                    @else { "Le certificat HTTPS est créé à la première visite." }
                                                }
                                            }
                                            (window_foot("Ajouter le domaine"))
                                        }
                                    }
                                }
                                @if !managed.is_empty() {
                                    dialog.fdlg #dlg-port data-open-now[bad_port] {
                                        form method="post" action="/network/port" {
                                            (window_head("plug", "Ouvrir un port", "Un site web reçoit une adresse HTTPS. Un port TCP ou UDP (jeux) est ouvert à tout Internet, sans connexion à DevHub."))
                                            div.fdlg-b {
                                                (back)
                                                (which("project", "Conteneur"))
                                                div.field { span.lbl { "Type de port" }
                                                    div.seg.radio role="radiogroup" aria-label="Type de port" {
                                                        @for (v, l) in [("web", "Site web"), ("tcp", "TCP"), ("udp", "UDP")] {
                                                            label { input type="radio" name="kind" value=(v) checked[v == q.get("kind").map(String::as_str).unwrap_or("web")]; span { (l) } }
                                                        }
                                                    }
                                                }
                                                label.field { span.lbl { "Port de l'app" }
                                                    input.mono-input name="port" type="number" min="1" max="65535" required placeholder="3000" value=[q.get("port")];
                                                }
                                                p.help { "Le conteneur est recréé, les fichiers sont gardés." }
                                            }
                                            (window_foot("Ouvrir le port"))
                                        }
                                    }
                                }
                                @if !managed.is_empty() && !targets.is_empty() {
                                    dialog.fdlg #dlg-link {
                                        form method="post" action="/network/link" {
                                            (window_head("link", &say(format!("Lier {} à un projet", ctx.label(sel)), format!("Link {} to a project", ctx.label(sel))), "Il le joindra par son nom, sur le réseau privé de l'autre projet. L'autre ne le joint pas en retour."))
                                            div.fdlg-b {
                                                (back)
                                                (which("from", "Conteneur qui joint"))
                                                label.field { span.lbl { "Projet à lier" }
                                                    select.sel name="target" required {
                                                        option value="" { "Lier un projet…" }
                                                        @for o in &targets { option value=(o.name) { (label(o)) @if o.is_database() { " · " (o.template) } } }
                                                    }
                                                }
                                                label.row.tight.check { input type="checkbox" name="env" value="1" checked; span { "Ajouter son URL de connexion aux variables (bases de données)" } }
                                            }
                                            (window_foot("Lier"))
                                        }
                                    }
                                }
                                @if !managed.is_empty() && !joinable.is_empty() {
                                    dialog.fdlg #dlg-join {
                                        form method="post" action="/network/join" {
                                            (window_head("network", &say(format!("Ajouter {} à un réseau partagé", ctx.label(sel)), format!("Add {} to a shared network", ctx.label(sel))), "Il joindra les autres projets de ce réseau par leur nom, et eux le joindront."))
                                            div.fdlg-b {
                                                (back)
                                                (which("project", "Conteneur"))
                                                label.field { span.lbl { "Réseau partagé" }
                                                    select.sel name="network" required { @for n in &joinable { option value=(n.name) { (n.label()) } } }
                                                }
                                            }
                                            (window_foot("Ajouter"))
                                        }
                                    }
                                }
                                // A new shared network, with one of its containers on it at once
                                // (the piece « Nouveau » of the path).
                                @if !managed.is_empty() && builder {
                                    dialog.fdlg #dlg-newlan data-open-now[bad_net] {
                                        form method="post" action="/network/join" {
                                            (window_head("network", "Nouveau réseau partagé", "Un réseau local privé commun à plusieurs projets : tous ceux que tu y mets se joignent par leur nom."))
                                            div.fdlg-b {
                                                (back)
                                                (which("project", "Conteneur à y mettre"))
                                                label.field { span.lbl { "Nom" }
                                                    input name="new" required maxlength="60" placeholder="Base commune" aria-label="Nom du réseau" data-ident="30" value=[q.get("new")];
                                                    span.help { "Majuscules, espaces et accents permis · identifiant : " code data-ident-out { "base-commune" } ". Sur ce réseau, chaque projet répond à son identifiant." }
                                                }
                                                label.field { span.lbl { "Description " span.dim { "facultatif" } }
                                                    input name="description" maxlength="120" placeholder="À quoi il sert" aria-label="Description";
                                                }
                                            }
                                            (window_foot("Créer le réseau"))
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                nav.r2-also aria-label="Autres pages du réseau" {
                    span { "Plus rarement utile :" }
                    a href=(here(Part::Schema, None)) { (icon_c("eye", "sm")) "Schéma « Qui parle à qui »" }
                    a href=(here(Part::Shared, None)) { (icon_c("network", "sm")) "Réseaux partagés" b { (shared.len()) } }
                    a href=(here(Part::Presets, None)) { (icon_c("sliders", "sm")) "Configurations" b { (presets.len()) } }
                    @if admin { a href="/address" { "Adresse de DevHub" } }
                }
            }
        }

        // ---- Who talks to whom, on the whole server ----
        Part::Schema => html! {
            @if ctx.projects.is_empty() {
                div.card { div.card-b.muted { "Aucun projet pour l'instant : le schéma apparaîtra avec le premier." } }
            } @else {
                div.card.stalk.net-map {
                    div.card-h {
                        h3 { "Qui parle à qui" }
                        span.sub { "chaque cadre est le réseau privé d'un projet" }
                        span.end.hide-m.dim style="font-size:12px" { "survole un conteneur : en vert ce qu'il joint, en jaune ce qui le joint" }
                    }
                    div.card-b { (diagram(&ctx, &ctx.projects, None)) }
                }
            }
        },

        // ---- Shared networks, and Docker's details folded away ----
        Part::Shared => html! {
                div.card #shared {
                    div.card-h {
                        h3 { "Réseaux partagés" }
                        span.sub { "tous ses projets se joignent" }
                        @if builder { div.end { (opens("dlg-shared", "Créer un réseau")) } }
                    }
                    @if shared.is_empty() {
                        div.card-b.muted { "Aucun. Crée un réseau, puis ajoute-y les projets qui doivent se parler : ils restent isolés des autres." }
                    } @else {
                        div.nnets {
                            @for (i, n) in shared.iter().enumerate() {
                                @let on = crate::lan::members(&ctx.projects, &n.name);
                                @let net = nets.iter().find(|x| x.name == docker::lan_network(&n.name));
                                @let add: Vec<&&Project> = link_from.iter().filter(|p| !on.contains(&p.name)).collect();
                                div.nnet {
                                    div.hd {
                                        (icon_c("network", "sm"))
                                        b { (n.label()) }
                                        @if !n.description.is_empty() { span.desc { (n.description) } }
                                        @if admin || (builder && crate::lan::may_delete(&ctx.profile, &crate::lan::members(&everyone, &n.name))) {
                                            form.inline.end method="post" action={"/network/shared/" (n.name) "/delete"} data-confirm=(say(format!("Supprimer le réseau {} ?", n.label()), format!("Delete the network {}?", n.label()))) data-confirm-body="Ses projets le quittent et ne se joignent plus par ce réseau. Leurs autres réseaux ne changent pas." data-tone="danger" data-confirm-ok="Supprimer le réseau" {
                                                (back)
                                                button.icon-btn.sm.bare type="submit" title="Supprimer" aria-label={"Supprimer le réseau " (n.label())} { (icon_c("trash", "sm")) }
                                            }
                                        }
                                    }
                                    div.nchips {
                                        @if on.is_empty() { span.muted { "Aucun projet pour l'instant." } }
                                        @for m in &on {
                                            span.nchip {
                                                (state_dot(m)) (label_of(m))
                                                @if ctx.profile.manages(m) {
                                                    form.inline method="post" action={"/network/shared/" (n.name) "/leave"} data-confirm=(say(format!("Retirer {} du réseau {} ?", ctx.label(m), n.label()), format!("Remove {} from the network {}?", ctx.label(m), n.label()))) data-confirm-body="Il ne joindra plus les autres projets de ce réseau, ni eux lui." data-tone="neutral" data-confirm-ok="Retirer" {
                                                        (back) input type="hidden" name="project" value=(m);
                                                        button.x type="submit" title="Retirer" aria-label={"Retirer " (ctx.label(m))} { (icon_c("x", "sm")) }
                                                    }
                                                }
                                            }
                                        }
                                        @if !add.is_empty() { button.nchip.add type="button" data-dialog={"dlg-join-" (i)} { (icon_c("plus", "sm")) "Ajouter un projet" } }
                                    }
                                    details.ndet {
                                        summary { "Détails" (icon_c("chevron-down", "sm")) }
                                        div {
                                            span { b { "Réseau Docker" } " " (docker::lan_network(&n.name)) @if let Some(s) = net.and_then(|x| x.subnet.as_ref()) { " · " (s) } }
                                            @for m in net.map(|x| x.members.as_slice()).unwrap_or(&[]) {
                                                span {
                                                    b { (m.container) } " "
                                                    @match &m.ip { Some(ip) => (ip), None => "arrêté" }
                                                    @if m.project.is_none() { " · hors DevHub" } @else { " · " (say("répond à ".into(), "answers to ".into())) (m.names.join(", ")) }
                                                }
                                            }
                                        }
                                    }
                                }
                                @if !add.is_empty() {
                                    dialog.fdlg id={"dlg-join-" (i)} {
                                        form method="post" action={"/network/shared/" (n.name) "/join"} {
                                            (window_head("network", &say(format!("Ajouter un projet à {}", n.label()), format!("Add a project to {}", n.label())), "Il joindra les autres projets de ce réseau par leur nom, et eux le joindront."))
                                            div.fdlg-b {
                                                (back)
                                                label.field { span.lbl { "Projet" }
                                                    select.sel name="project" aria-label={"Projet à ajouter au réseau " (n.name)} required {
                                                        @for p in &add { option value=(p.name) { (label(p)) } }
                                                    }
                                                }
                                            }
                                            (window_foot("Ajouter"))
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            @if builder {
                dialog.fdlg #dlg-shared data-open-now[q.contains_key("shared")] {
                    form method="post" action="/network/shared" {
                        (window_head("network", "Créer un réseau partagé", "Seuls les projets que tu y ajoutes sont dessus : ils se joignent par leur nom et restent isolés des autres."))
                        div.fdlg-b {
                            (back)
                            label.field { span.lbl { "Nom" }
                                input name="name" required maxlength="60" placeholder="Base commune" aria-label="Nom du réseau" data-ident="30" value=[q.get("name").filter(|_| q.contains_key("shared"))];
                                span.help { "Majuscules, espaces et accents permis · identifiant : " code data-ident-out { "base-commune" } ". Sur ce réseau, chaque projet répond à son identifiant." }
                            }
                            label.field { span.lbl { "Description " span.dim { "facultatif" } }
                                input name="description" maxlength="120" placeholder="À quoi il sert" aria-label="Description";
                            }
                        }
                        (window_foot("Créer le réseau"))
                    }
                }
            }
            // Each project's own network, as Docker has it: for troubleshooting.
            @let private: Vec<&Net> = nets.iter().filter(|n| n.kind != NetKind::Shared).collect();
            details.card.nfold {
                summary { div.t { h3 { "Réseau de chaque projet" } span.sub { (say(format!("{} réseau{} privé{}, avec les noms et les adresses donnés par Docker", private.len(), if private.len() > 1 { "x" } else { "" }, plural(private.len())), format!("{} private network{}, with the names and addresses Docker gives", private.len(), plural(private.len())))) } } span.end { (icon_c("chevron-down", "sm")) } }
                @if private.is_empty() {
                    div.card-b.muted { "Aucun réseau partagé : chaque projet est seul sur son réseau. Lie un projet (une base de données…) dans son onglet Réseau pour qu'un autre le joigne par son nom." }
                } @else {
                    div.net-list {
                        @for n in &private {
                            div.net-item {
                                div.net-h {
                                    span.ic { (icon_c(match n.kind { NetKind::Stack => "layers", NetKind::Project => "link", NetKind::Outside | NetKind::Shared => "network" }, "sm")) }
                                    @match &n.owner {
                                        Some(o) => { a.link href=(o.href) { b { (ctx.label(&o.project)) } } },
                                        None => { b.mono { (n.name) } },
                                    }
                                    span.tag { @match n.kind { NetKind::Stack => "projet", NetKind::Project => "liaisons", NetKind::Outside => "hors DevHub", NetKind::Shared => "partagé" } }
                                    span.mono.dim.end.hide-m { @if n.owner.is_some() { (n.name) } @if let Some(s) = &n.subnet { " · " (s) } }
                                }
                                div.lk-list {
                                    @for m in &n.members {
                                        div.lk-row {
                                            @match &m.project {
                                                Some(p) => { (state_dot(p)) },
                                                None => { span.dot.unknown {} },
                                            }
                                            span.mono { b { (m.names.first().cloned().unwrap_or_default()) } @for x in m.names.iter().skip(1) { span.dim { " · " (x) } } }
                                            span.muted {
                                                @if m.joins { (if en { "reaches " } else { "joint " }) (n.owner.as_ref().map(|o| ctx.label(&o.project)).unwrap_or("")) }
                                                @else if m.project.is_none() { a.link href={"/containers/" (m.container)} { "hors DevHub" } }
                                            }
                                            span.mono.dim.end { @match &m.ip { Some(ip) => (ip), None => "arrêté" } }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div.card-f.help { "Chaque projet a son propre réseau : les autres projets ne le joignent que s'ils y sont liés. Les conteneurs d'un même projet se joignent par leur nom court (" code { "db" } ", " code { "api" } "…)." }
            }

            @if !other_nets.is_empty() {
                details.card.nfold {
                    summary { div.t { h3 { "Autres réseaux Docker" } span.sub { (other_nets.len()) " sur le serveur, hors DevHub" } } span.end { (icon_c("chevron-down", "sm")) } }
                    table.tbl {
                        thead { tr { th { "Réseau" } th.hide-m { "Pilote" } th { "Conteneurs" } } }
                        tbody {
                            @for (name, driver, on) in &other_nets {
                                tr {
                                    td.mono { (name) }
                                    td.hide-m.dim { (driver) }
                                    td { @if on.is_empty() { span.dim { "—" } } @for (i, c) in on.iter().enumerate() { @if i > 0 { ", " } a.link href={"/containers/" (c)} { (c) } } }
                                }
                            }
                        }
                    }
                }
            }
        },

        // ---- Named configurations, applied to a project in one go ----
        Part::Presets => html! {
            div.ncfgs #presets {
                @for (i, pr) in presets.iter().enumerate() {
                    @let lines = preset_lines(pr, &all_shared, &label_of);
                    article.ncfg {
                        div.hd {
                            (icon_c("sliders", "sm"))
                            b { (pr.name) }
                            @if builder {
                                form.inline.end method="post" action="/network/preset/delete" data-confirm=(say(format!("Supprimer la configuration « {} » ?", pr.name), format!("Delete the configuration \"{}\"?", pr.name))) data-confirm-body="Les projets à qui elle a été appliquée gardent leurs réglages." data-tone="neutral" data-confirm-ok="Supprimer" {
                                    (back) input type="hidden" name="name" value=(pr.name);
                                    button.icon-btn.sm.bare type="submit" title="Supprimer" aria-label={"Supprimer " (pr.name)} { (icon_c("trash", "sm")) }
                                }
                            }
                        }
                        @if !pr.description.is_empty() { p { (pr.description) } }
                        @if lines.is_empty() { p { "ne change rien" } }
                        @else { ul { @for (ic, t) in &lines { li { (icon_c(ic, "sm")) (t) } } } }
                        @if !link_from.is_empty() { div.ft { button.btn.sm type="button" data-dialog={"dlg-apply-" (i)} { "Appliquer à un projet…" } } }
                    }
                    @if !link_from.is_empty() {
                        dialog.fdlg id={"dlg-apply-" (i)} {
                            form method="post" action="/network/preset/apply" {
                                (window_head("sliders", &say(format!("Appliquer « {} »", pr.name), format!("Apply \"{}\"", pr.name)), "Les réglages du projet choisi changent tout de suite. Une liaison avec une base peut recréer son conteneur (ses fichiers sont gardés)."))
                                div.fdlg-b {
                                    (back) input type="hidden" name="name" value=(pr.name);
                                    @if !lines.is_empty() { ul.fdlg-list { @for (ic, t) in &lines { li { (icon_c(ic, "sm")) (t) } } } }
                                    label.field { span.lbl { "Projet" }
                                        select.sel name="project" aria-label={"Projet auquel appliquer " (pr.name)} required {
                                            option value="" { "Appliquer à…" }
                                            @for p in &link_from { option value=(p.name) { (label(p)) } }
                                        }
                                    }
                                }
                                (window_foot("Appliquer"))
                            }
                        }
                    }
                }
                @if builder {
                    button.ncfg.new type="button" data-dialog="dlg-preset" {
                        (icon("plus"))
                        b { "Nouvelle configuration" }
                        span { "des réglages nommés, appliqués à un projet en une fois" }
                    }
                } @else if presets.is_empty() {
                    div.card { div.card-b.muted { "Aucune configuration pour l'instant." } }
                }
            }
            @if builder {
                dialog.fdlg.wide #dlg-preset data-open-now[q.contains_key("preset")] {
                    form method="post" action="/network/preset" {
                        (window_head("sliders", "Nouvelle configuration", "Des réglages réseau nommés, à appliquer ensuite à un projet en un clic. Un nom déjà pris remplace la configuration de ce nom."))
                        div.fdlg-b {
                            (back)
                            div.two {
                                label.field { span.lbl { "Nom" } input name="name" required maxlength="40" placeholder="Site public" value=[q.get("name").filter(|_| q.contains_key("preset"))]; }
                                label.field { span.lbl { "Description " span.dim { "facultatif" } } input name="description" maxlength="120" placeholder="À quoi elle sert"; }
                            }
                            div.two {
                                label.field { span.lbl { "Accès au site" }
                                    select.sel name="public" { option value="" { "Ne pas changer" } option value="1" { "Public" } option value="0" { "Privé" } }
                                }
                                label.field { span.lbl { "Adresse automatique" }
                                    select.sel name="auto" { option value="" { "Ne pas changer" } option value="1" { "Activée" } option value="0" { "Désactivée" } }
                                }
                            }
                            label.field { span.lbl { "Ports à ouvrir" }
                                input.mono-input name="ports" maxlength="200" placeholder="3000, 25565/tcp, 19132/udp" value=[q.get("ports").filter(|_| q.contains_key("preset"))];
                                span.help { "Ajoutés s'ils manquent, les autres ports du projet restent. Un nombre seul = un site web, /tcp ou /udp = un port public." }
                            }
                            @if !all_shared.is_empty() {
                                div.field { span.lbl { "Rejoindre les réseaux partagés" }
                                    div.checks { @for n in &all_shared { label { input type="checkbox" name="networks" value=(n.name); span { (n.label()) } } } }
                                }
                            }
                            @if !ctx.projects.is_empty() {
                                div.field { span.lbl { "Lier aux projets" }
                                    div.checks {
                                        @for o in ctx.projects.iter().filter(|o| o.is_database()).chain(ctx.projects.iter().filter(|o| !o.is_database())) {
                                            label { input type="checkbox" name="links" value=(o.name); span { (name_and_id(o.label(), &o.name)) @if o.is_database() { span.dim { " · " (o.template) } } } }
                                        }
                                    }
                                    label.row.tight.check { input type="checkbox" name="env" value="1" checked; span { "Ajouter l'URL de connexion des bases aux variables" } }
                                }
                            }
                        }
                        (window_foot("Enregistrer la configuration"))
                    }
                }
            }
        },
    };

    let body = html! { div.net.netpage { (head) (content) } };
    let mut crumbs = vec![
        ("DevHub".into(), Some("/".into())),
        (
            "Réseau".into(),
            (part != Part::Projects).then(|| HERE_PATH.to_string()),
        ),
    ];
    if part != Part::Projects {
        crumbs.push((part.title().into(), None));
    }
    Ok(render(
        &ctx,
        Shell {
            title: part.title(),
            nav: Nav::Network,
            crumbs,
            actions: html! {},
        },
        body,
    ))
}

/// "Ajouter le domaine": a custom domain for one web port of a container the profile manages.
pub async fn add_domain(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<HashMap<String, String>>,
) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or("").trim();
    let host = field("host").to_string();
    let here = came_from(f.get("back").map(String::as_str), Part::Projects);
    let back = |e: &str| {
        let to = [
            ("err", e),
            ("host", host.as_str()),
            ("target", field("target")),
        ]
        .iter()
        .fold(here.clone(), |u, (k, v)| crate::with_param(&u, k, v));
        axum::response::Redirect::to(&to)
    };
    let Some((project, port)) = field("target")
        .rsplit_once(':')
        .and_then(|(p, n)| Some((p.to_string(), n.parse::<u16>().ok()?)))
    else {
        return Ok(back("Choisis le port web vers lequel le domaine mène."));
    };
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    match crate::ops::apply(
        &st,
        &project,
        crate::ops::Change::AddDomain {
            host: host.clone(),
            port: Some(port),
        },
        &who.actor(),
    )
    .await
    {
        Ok(()) => Ok(axum::response::Redirect::to(&crate::with_param(
            &here,
            "ok",
            "Sous-domaine ajouté.",
        ))),
        Err(e) => Ok(back(&e)),
    }
}

/// "Lier": `from` reaches `target` by its name on its private network (the Réseau tab's
/// « Lier un projet »): "manage" on `from`, and `target` must be one the profile sees.
pub async fn link(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<HashMap<String, String>>,
) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| {
        f.get(k)
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let (from, target) = (field("from"), field("target"));
    let who = crate::auth::require_project(&st, &jar, &from, crate::auth::Need::Manage)?;
    let here = came_from(f.get("back").map(String::as_str), Part::Projects);
    let fail = |e: &str| axum::response::Redirect::to(&crate::with_param(&here, "err", e));
    if !who.sees(&target) {
        return Ok(fail("projet introuvable"));
    }
    if target == from {
        return Ok(fail("Un projet ne se lie pas à lui-même."));
    }
    match crate::ops::apply(
        &st,
        &from,
        crate::ops::Change::Link {
            target,
            env: field("env") == "1",
        },
        &who.actor(),
    )
    .await
    {
        Ok(()) => Ok(axum::response::Redirect::to(&here)),
        Err(e) => Ok(fail(&e)),
    }
}

/// "Ouvrir le port" from a project's sheet: one more port for a container the profile
/// manages, added to its list as the Réseau tab does (a site, or a public TCP / UDP port).
pub async fn add_port(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let (n, kind) = (one(&f, "port"), one(&f, "kind"));
    let spec = match kind {
        "tcp" => format!("{n}/tcp"),
        "udp" => format!("{n}/udp"),
        _ => n.to_string(),
    };
    let wanted = crate::ops::load(&st, &project).and_then(|p| {
        let mut v: Vec<String> = p.ports.iter().map(|m| m.spec()).collect();
        v.push(spec);
        crate::ops::parse_ports(&v.join(","))
    });
    let r = match wanted {
        Ok(ports) => crate::ops::apply(
            &st,
            &project,
            crate::ops::Change::Ports(ports),
            &who.actor(),
        )
        .await
        .map(|_| crate::lan::say(format!("Port {n} ouvert."), format!("Port {n} opened."))),
        Err(e) => Err(e),
    };
    Ok(back(
        &f,
        Part::Projects,
        r,
        &[("port", n), ("kind", kind), ("from", &project)],
    ))
}

/// "Ajouter à un réseau partagé" from a project's sheet: the network is chosen in the form
/// (`shared_join` has it in its address). "manage" on the project.
pub async fn join(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let (project, name) = (
        one(&f, "project").to_string(),
        one(&f, "network").to_string(),
    );
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    // « Nouveau » on a project's path: a network made for it (by who may make one), which
    // this container joins at once.
    let new = one(&f, "new").to_string();
    if !new.is_empty() {
        if !crate::lan::builds(&who) {
            return Err(crate::auth::forbidden(&st, &jar));
        }
        let r = match crate::lan::create(&st, &new, one(&f, "description"), &who.actor()).await {
            Ok(n) => match crate::lan::join(&st, &n.name, &project, &who.actor()).await {
                Ok(()) => Ok(crate::lan::say(
                    format!("Réseau {} créé, {project} est dessus.", n.label()),
                    format!("Network {} created, {project} is on it.", n.label()),
                )),
                // Made all the same: it is in the list, to join from there.
                Err(e) => {
                    return Ok(back(
                        &f,
                        Part::Projects,
                        Err(crate::lan::say(
                            format!(
                                "Réseau {} créé, mais {project} ne l'a pas rejoint : {e}",
                                n.label()
                            ),
                            format!(
                                "Network {} created, but {project} did not join it: {e}",
                                n.label()
                            ),
                        )),
                        &[],
                    ))
                }
            },
            Err(e) => Err(e),
        };
        return Ok(back(
            &f,
            Part::Projects,
            r,
            &[("new", &new), ("from", &project)],
        ));
    }
    let r = crate::lan::join(&st, &name, &project, &who.actor())
        .await
        .map(|_| {
            crate::lan::say(
                format!("{project} a rejoint le réseau {name}."),
                format!("{project} joined the network {name}."),
            )
        });
    Ok(back(&f, Part::Projects, r, &[]))
}

const HERE_PATH: &str = "/network";

type Fields = axum::Form<Vec<(String, String)>>;

fn one<'a>(f: &'a [(String, String)], k: &str) -> &'a str {
    f.iter()
        .find(|(a, _)| a == k)
        .map(|(_, v)| v.trim())
        .unwrap_or("")
}

fn many(f: &[(String, String)], k: &str) -> Vec<String> {
    f.iter()
        .filter(|(a, v)| a == k && !v.trim().is_empty())
        .map(|(_, v)| v.trim().to_string())
        .collect()
}

/// Where a form of this page was sent from (its `back` field: the part and the filter), or
/// the part it belongs to. Only this page's own addresses are followed.
fn came_from(back: Option<&str>, part: Part) -> String {
    match back {
        Some(b)
            if (b == HERE_PATH || b.starts_with("/network?"))
                && !b.contains('\\')
                && !b.contains('#') =>
        {
            b.to_string()
        }
        _ => here(part, None),
    }
}

/// Back to the part the form was sent from, with a message.
fn back(
    f: &[(String, String)],
    part: Part,
    r: Result<String, String>,
    keep: &[(&str, &str)],
) -> axum::response::Redirect {
    let from = f.iter().find(|(k, _)| k == "back").map(|(_, v)| v.as_str());
    let mut to = came_from(from, part);
    match &r {
        Ok(m) => to = crate::with_param(&to, "ok", m),
        Err(e) => {
            to = crate::with_param(&to, "err", e);
            for (k, v) in keep {
                to = crate::with_param(&to, k, v);
            }
        }
    }
    axum::response::Redirect::to(&to)
}

type Done = Result<axum::response::Redirect, Response>;

/// Who may create networks and configurations: `lan::builds`.
fn require_builder(st: &AppState, jar: &CookieJar) -> Result<db::Profile, Response> {
    match crate::auth::current_profile(st, jar) {
        None => Err(axum::response::Redirect::to("/login").into_response()),
        Some(p) if crate::lan::builds(&p) => Ok(p),
        Some(_) => Err(crate::auth::forbidden(st, jar)),
    }
}

/// "Créer le réseau": administrators and profiles that manage projects.
pub async fn shared_create(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): Fields,
) -> Done {
    let who = require_builder(&st, &jar)?;
    let name = one(&f, "name").to_string();
    let r = crate::lan::create(&st, &name, one(&f, "description"), &who.actor())
        .await
        .map(|n| {
            crate::lan::say(
                format!("Réseau {} créé.", n.label()),
                format!("Network {} created.", n.label()),
            )
        });
    Ok(back(
        &f,
        Part::Shared,
        r,
        &[("shared", "1"), ("name", &name)],
    ))
}

/// "Supprimer": an administrator, or a profile that manages every project on the network.
pub async fn shared_delete(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    axum::Form(f): Fields,
) -> Done {
    let who = require_builder(&st, &jar)?;
    let on = crate::lan::members(
        &db::list_projects(&st.db.lock().unwrap()).unwrap_or_default(),
        &name,
    );
    if !crate::lan::may_delete(&who, &on) {
        return Ok(back(&f, Part::Shared, Err(crate::lan::say(format!("Le réseau {name} porte des projets que tu ne gères pas : un admin peut le supprimer."), format!("The network {name} holds projects you don't manage: an administrator can delete it."))), &[]));
    }
    let r = crate::lan::delete(&st, &name, &who.actor()).await.map(|_| {
        crate::lan::say(
            format!("Réseau {name} supprimé."),
            format!("Network {name} deleted."),
        )
    });
    Ok(back(&f, Part::Shared, r, &[]))
}

/// "Ajouter" a project to a shared network: "manage" on the project.
pub async fn shared_join(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    axum::Form(f): Fields,
) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let r = crate::lan::join(&st, &name, &project, &who.actor())
        .await
        .map(|_| {
            crate::lan::say(
                format!("{project} a rejoint le réseau {name}."),
                format!("{project} joined the network {name}."),
            )
        });
    Ok(back(&f, Part::Shared, r, &[]))
}

pub async fn shared_leave(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    axum::Form(f): Fields,
) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let r = crate::lan::leave(&st, &name, &project, &who.actor())
        .await
        .map(|_| {
            crate::lan::say(
                format!("{project} a quitté le réseau {name}."),
                format!("{project} left the network {name}."),
            )
        });
    Ok(back(&f, Part::Shared, r, &[]))
}

/// "Enregistrer la configuration": administrators and profiles that manage projects. The
/// same name replaces it. Its links name only projects the profile sees.
pub async fn preset_save(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): Fields,
) -> Done {
    let who = require_builder(&st, &jar)?;
    let tri = |k: &str| match one(&f, k) {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    };
    let typed_ports = one(&f, "ports").to_string();
    let keep = |name: &str| -> Vec<(&'static str, String)> {
        vec![
            ("preset", "1".into()),
            ("name", name.to_string()),
            ("ports", typed_ports.clone()),
        ]
    };
    let ports = match crate::lan::port_specs(&typed_ports) {
        Ok(v) => v,
        Err(e) => {
            let k = keep(one(&f, "name"));
            return Ok(back(
                &f,
                Part::Presets,
                Err(e),
                &k.iter().map(|(a, b)| (*a, b.as_str())).collect::<Vec<_>>(),
            ));
        }
    };
    let preset = db::NetPreset {
        name: one(&f, "name").to_string(),
        description: one(&f, "description").to_string(),
        public: tri("public"),
        auto_domain: tri("auto"),
        networks: many(&f, "networks"),
        links: many(&f, "links"),
        link_env: one(&f, "env") == "1",
        ports,
    };
    let unseen = preset.links.iter().find(|t| !who.sees(t)).map(|t| {
        crate::lan::say(
            format!("projet introuvable : {t}"),
            format!("project not found: {t}"),
        )
    });
    let r = crate::lan::valid_preset_name(&preset.name)
        .and_then(|_| unseen.map_or(Ok(()), Err))
        .and_then(|_| {
            let c = st.db.lock().unwrap();
            db::save_net_preset(&c, &preset).map_err(|e| format!("{e:#}"))?;
            db::audit(&c, &who.actor(), "network.preset-save", &preset.name);
            Ok(crate::lan::say(
                format!("Configuration « {} » enregistrée.", preset.name),
                format!("Configuration \"{}\" saved.", preset.name),
            ))
        });
    let k = keep(&preset.name);
    Ok(back(
        &f,
        Part::Presets,
        r,
        &k.iter().map(|(a, b)| (*a, b.as_str())).collect::<Vec<_>>(),
    ))
}

pub async fn preset_delete(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): Fields,
) -> Done {
    let who = require_builder(&st, &jar)?;
    let name = one(&f, "name").to_string();
    let c = st.db.lock().unwrap();
    let r = db::remove_net_preset(&c, &name)
        .map_err(|e| format!("{e:#}"))
        .map(|_| {
            db::audit(&c, &who.actor(), "network.preset-delete", &name);
            crate::lan::say(
                format!("Configuration « {name} » supprimée."),
                format!("Configuration \"{name}\" deleted."),
            )
        });
    Ok(back(&f, Part::Presets, r, &[]))
}

/// "Appliquer" a configuration to a project: "manage" on the project.
pub async fn preset_apply(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): Fields,
) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let Some(preset) = db::net_preset(&st.db.lock().unwrap(), one(&f, "name")) else {
        return Ok(back(
            &f,
            Part::Presets,
            Err("configuration introuvable".into()),
            &[],
        ));
    };
    // Linking reaches the target's ports: only projects this profile sees.
    if let Some(t) = preset.links.iter().find(|t| !who.sees(t)) {
        return Ok(back(
            &f,
            Part::Presets,
            Err(crate::lan::say(
                format!("projet introuvable : {t}"),
                format!("project not found: {t}"),
            )),
            &[],
        ));
    }
    let r = crate::lan::apply(&st, &preset, &project, &who.actor())
        .await
        .map(|n| match n {
            0 => crate::lan::say(
                format!("{project} avait déjà ces réglages."),
                format!("{project} already had these settings."),
            ),
            _ => crate::lan::say(
                format!("« {} » appliquée à {project}.", preset.name),
                format!("\"{}\" applied to {project}.", preset.name),
            ),
        });
    Ok(back(&f, Part::Presets, r, &[]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::tests::{row, state};
    use crate::db::PortMap;

    fn web(port: u16, host: u16) -> PortMap {
        PortMap {
            container: port,
            host,
            tcp: false,
            udp: false,
            ..Default::default()
        }
    }

    fn stack(name: &str) -> db::Stack {
        db::Stack {
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn addresses_of_projects_and_of_their_containers() {
        let st = state(":memory:");
        let mut site = row("site");
        site.ports = vec![web(3000, 20000), web(8080, 20001)];
        site.auto_domain = true;
        site.public = true;
        let mut front = row("shop-front");
        front.stack = Some("shop".into());
        front.ports = vec![web(80, 20002)];
        front.auto_domain = true;
        let mut api = row("shop-api");
        api.stack = Some("shop".into());
        api.ports = vec![web(8000, 20003)];
        api.auto_domain = true;
        let mut off = row("off");
        off.ports = vec![web(5000, 20004)];
        off.auto_domain = false;
        let projects = vec![site, front, api, off];
        let domains = HashMap::from([(
            "off".to_string(),
            vec![("app.example.com".to_string(), 5000)],
        )]);
        let routes = HashMap::from([(
            "shop".to_string(),
            vec![db::Route {
                stack: "shop".into(),
                path: "/api".into(),
                project: "shop-api".into(),
                port: 8000,
                strip: true,
            }],
        )]);
        let rows = web_rows(&st, &projects, &[stack("shop")], &domains, &routes);
        let find = |u: &str| {
            rows.iter().find(|w| w.url == u).unwrap_or_else(|| {
                panic!(
                    "{u} in {:?}",
                    rows.iter().map(|w| &w.url).collect::<Vec<_>>()
                )
            })
        };
        // Without a domain, the IP's port of each web port.
        let a = find("https://203.0.113.1:20000");
        assert!(a.public && a.to == "3000" && a.kind == Kind::Auto && a.owner.container.is_none());
        assert_eq!(find("https://203.0.113.1:20001").to, "8080");
        // The project's address is its entry container's (a front first): listed once, under the project.
        let e = find("https://203.0.113.1:20002");
        assert!(e.owner.project == "shop" && e.owner.container.is_none() && e.to == "front:80");
        let p = find("https://203.0.113.1:20002/api");
        assert!(
            p.kind == Kind::Path && p.to == "api:8000" && p.owner.href == "/stacks/shop/network"
        );
        let c = find("https://203.0.113.1:20003");
        assert_eq!(c.owner.container.as_deref(), Some("api"));
        let d = find("https://app.example.com");
        assert!(d.kind == Kind::Domain && d.to == "5000" && !d.public);
        // Automatic address off: only its domain.
        assert!(!rows
            .iter()
            .any(|w| w.owner.project == "off" && w.kind == Kind::Auto));
        let urls: Vec<&String> = rows.iter().map(|w| &w.url).collect();
        assert_eq!(
            urls.len(),
            urls.iter().collect::<HashSet<_>>().len(),
            "each address once"
        );
    }

    #[test]
    fn ports_open_on_the_server() {
        let st = state(":memory:");
        let mut mc = row("mc");
        mc.ports = vec![
            PortMap {
                container: 25565,
                host: 25565,
                tcp: true,
                udp: false,
                ..Default::default()
            },
            PortMap {
                container: 19132,
                host: 19132,
                tcp: false,
                udp: true,
                ..Default::default()
            },
        ];
        let mut site = row("site");
        site.ports = vec![web(3000, 20000)];
        site.auto_domain = true;
        let open = open_ports(&st, &[mc, site]);
        let ports: Vec<(u16, &str)> = open.iter().map(|o| (o.port, o.proto)).collect();
        assert_eq!(
            ports,
            vec![(19132, "UDP"), (20000, "HTTPS"), (25565, "TCP")]
        );
        assert!(
            open[0].public && !open[1].public,
            "a site is private unless made public"
        );
        assert_eq!(
            open[2].address, "203.0.113.1",
            "Minecraft's default port is implied"
        );
    }

    #[test]
    fn networks_shared_and_isolated() {
        let mut app = row("app");
        app.links = vec!["pg".into()];
        let mut pg = row("pg");
        pg.template = "postgres".into();
        let lone = row("lone");
        let mut front = row("shop-front");
        front.stack = Some("shop".into());
        let mut db_ = row("shop-db");
        db_.stack = Some("shop".into());
        db_.alias = Some("db".into());
        let mut taken = row("legacy");
        taken.networks = vec![db::ExtraNet {
            network: "legacy_default".into(),
            aliases: vec!["web".into()],
        }];
        let projects = vec![app, pg, lone, front, db_, taken];
        let (nets, alone) = plan_networks(&projects, &[stack("shop")]);
        // app, lone and legacy are alone on their own network; pg is joined by app.
        assert_eq!(alone, 3);
        let shop = nets.iter().find(|n| n.kind == NetKind::Stack).unwrap();
        assert_eq!(shop.name, docker::stack_network("shop"));
        assert_eq!(
            shop.members
                .iter()
                .map(|m| m.names[0].as_str())
                .collect::<Vec<_>>(),
            vec!["front", "db"]
        );
        let pgn = nets.iter().find(|n| n.kind == NetKind::Project).unwrap();
        assert_eq!(pgn.name, docker::network_name("pg"));
        assert!(
            !pgn.members[0].joins
                && pgn.members[1].joins
                && pgn.members[1].project.as_deref() == Some("app")
        );
        let out = nets.iter().find(|n| n.kind == NetKind::Outside).unwrap();
        assert_eq!(
            (out.name.as_str(), out.members[0].names.clone()),
            ("legacy_default", vec!["web".to_string()])
        );

        let l = links(&projects);
        assert_eq!(l.len(), 1);
        assert_eq!(
            (l[0].address.as_deref(), l[0].var),
            (Some("pg:5432"), Some("DATABASE_URL"))
        );
    }

    #[test]
    fn docker_view_added_for_admins_only() {
        let (nets, _) = plan_networks(
            &[
                {
                    let mut a = row("a");
                    a.links = vec!["b".into()];
                    a
                },
                row("b"),
            ],
            &[],
        );
        let live = || {
            Some((
                Some("172.20.0.0/16".to_string()),
                vec![
                    (docker::container_name("b"), Some("172.20.0.2".to_string())),
                    ("stranger".to_string(), None),
                    ("devhub".to_string(), None),
                ],
            ))
        };
        let mut n = nets[0].clone();
        merge(&mut n, live(), true, Some("devhub"));
        assert_eq!(n.subnet.as_deref(), Some("172.20.0.0/16"));
        assert_eq!(n.members[0].ip.as_deref(), Some("172.20.0.2"));
        assert_eq!(n.members[1].ip, None, "a stopped member has no address");
        assert_eq!(
            n.members
                .iter()
                .filter(|m| m.project.is_none())
                .map(|m| m.container.as_str())
                .collect::<Vec<_>>(),
            vec!["stranger"]
        );
        let mut n = nets[0].clone();
        merge(&mut n, live(), false, Some("devhub"));
        assert!(
            n.members.iter().all(|m| m.project.is_some()),
            "only an admin sees containers made outside DevHub"
        );
    }

    /// The page, or one of its side pages (`tab`), as the profile behind `jar` sees it;
    /// `project`: the project whose sheet is asked for.
    async fn tab(st: &AppState, jar: &CookieJar, tab: &str, project: Option<&str>) -> String {
        let mut q = HashMap::new();
        if !tab.is_empty() {
            q.insert("tab".to_string(), tab.to_string());
        }
        if let Some(p) = project {
            q.insert("project".to_string(), p.to_string());
        }
        page(State(st.clone()), jar.clone(), Query(q))
            .await
            .map_err(|_| "denied")
            .unwrap()
            .into_string()
    }

    fn signed_in(st: &AppState, profile: i64) -> CookieJar {
        db::create_session(
            &st.db.lock().unwrap(),
            &format!("tok{profile}"),
            3600,
            None,
            Some(profile),
        )
        .unwrap();
        CookieJar::new().add(axum_extra::extract::cookie::Cookie::new(
            crate::auth::COOKIE,
            format!("tok{profile}"),
        ))
    }

    #[tokio::test]
    async fn quick_actions_for_who_manages() {
        let st = state(":memory:");
        {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![web(3000, 20000)];
            site.auto_domain = true;
            site.links = vec!["pg".into()];
            db::save_project(&c, &site).unwrap();
            db::save_project(&c, &{
                let mut pg = row("pg");
                pg.template = "postgres".into();
                pg
            })
            .unwrap();
            db::add_domain(&c, "app.example.com", "site", 3000).unwrap();
        }
        let jar = signed_in(&st, 1);
        // Every action of the project on its sheet: its access, its addresses and ports, its links.
        let owner = tab(&st, &jar, "", Some("site")).await;
        for form in [
            r#"action="/projects/site/public""#,
            r#"action="/projects/site/domain-remove""#,
            r#"action="/projects/site/port-remove""#,
            r#"action="/network/domain""#,
            r#"action="/network/port""#,
            r#"action="/projects/site/unlink""#,
            r#"action="/network/link""#,
        ] {
            assert!(owner.contains(form), "{form}");
        }
        // Its only web port: the domain form leads there without asking.
        assert!(owner.contains(r#"name="target" value="site:3000""#));
        // One switch for the container, whatever the number of its addresses.
        assert_eq!(owner.matches(r#"role="switch""#).count(), 1);
        // Forms come back to the sheet they were sent from.
        assert!(
            owner.contains(r#"name="back" value="/network?project=site""#)
                && !owner.contains(r#"name="back" value="/network""#)
        );
        // A profile that only sees the project: no form, the access shown as it is.
        let viewer = db::save_profile(
            &st.db.lock().unwrap(),
            &db::Profile {
                id: 0,
                name: "Lecteur".into(),
                projects: vec!["site".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let jar = signed_in(&st, viewer);
        let read = tab(&st, &jar, "", Some("site")).await;
        assert!(
            read.contains("app.example.com") && read.contains("Privé"),
            "it sees the project's addresses and their access"
        );
        let read = read + &tab(&st, &jar, "shared", None).await;
        assert!(
            !read.contains(r#"action="/projects/site/"#) && !read.contains(r#"role="switch""#),
            "no action on a project it doesn't manage"
        );
        assert!(
            !read.contains("/network/domain")
                && !read.contains("/network/link")
                && !read.contains("/network/port")
                && !read.contains("/network/join")
        );
    }

    #[tokio::test]
    async fn link_form_checks() {
        let st = state(":memory:");
        db::save_project(&st.db.lock().unwrap(), &row("app")).unwrap();
        let jar = signed_in(&st, 1);
        let form = |from: &str, target: &str| {
            axum::Form(HashMap::from([
                ("from".to_string(), from.to_string()),
                ("target".to_string(), target.to_string()),
            ]))
        };
        let to = |r: axum::response::Redirect| {
            r.into_response().headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        };
        let r = link(State(st.clone()), jar.clone(), form("app", "app"))
            .await
            .map_err(|_| "denied")
            .unwrap();
        assert!(to(r).starts_with("/network?err="));
        let r = link(State(st.clone()), jar.clone(), form("app", "nothing"))
            .await
            .map_err(|_| "denied")
            .unwrap();
        assert!(
            to(r).starts_with("/network?err=projet+introuvable"),
            "a project that doesn't exist"
        );
        let bad = axum::Form(HashMap::from([
            ("host".to_string(), "x.example.com".to_string()),
            ("target".to_string(), "app".to_string()),
        ]));
        let r = add_domain(State(st.clone()), jar.clone(), bad)
            .await
            .map_err(|_| "denied")
            .unwrap();
        let back = to(r);
        assert!(
            back.starts_with("/network?err=") && back.contains("host=x.example.com"),
            "the typed name is kept: {back}"
        );
        // Sent from a project's sheet, it comes back there.
        let from_sheet = axum::Form(HashMap::from([
            ("from".to_string(), "app".to_string()),
            ("target".to_string(), "app".to_string()),
            ("back".to_string(), "/network?project=app".to_string()),
        ]));
        let r = link(State(st.clone()), jar.clone(), from_sheet)
            .await
            .map_err(|_| "denied")
            .unwrap();
        assert!(to(r).starts_with("/network?project=app&err="));
    }

    #[test]
    fn diagram_boxes_and_arrows() {
        let st = state(":memory:");
        let mut site = row("site");
        site.ports = vec![web(3000, 20000)];
        site.public = true;
        site.links = vec!["pg".into()];
        let mut pg = row("pg");
        pg.template = "postgres".into();
        let mut front = row("shop-front");
        front.stack = Some("shop".into());
        front.ports = vec![web(80, 20001)];
        front.env.insert("API_URL".into(), "http://api:8000".into());
        let mut api = row("shop-api");
        api.stack = Some("shop".into());
        api.alias = Some("api".into());
        api.ports = vec![web(8000, 20002)];
        let projects = vec![pg, site, front, api];
        let stacks = vec![stack("shop")];
        // Boxes visitors reach first; a project of several containers in one box.
        let z = zones(&projects, &stacks);
        assert_eq!(
            z.iter()
                .map(|z| z.owner.project.as_str())
                .collect::<Vec<_>>(),
            vec!["site", "shop", "pg"]
        );
        assert_eq!(
            (z[1].network.as_str(), z[1].nodes.len()),
            (docker::stack_network("shop").as_str(), 2)
        );
        {
            let c = st.db.lock().unwrap();
            db::create_session(&c, "t", 3600, None, Some(1)).unwrap();
            db::save_stack(&c, &stack("shop")).unwrap();
        }
        let jar = CookieJar::new().add(axum_extra::extract::cookie::Cookie::new(
            crate::auth::COOKIE,
            "t",
        ));
        let ctx = super::super::ctx(&st, &jar).map_err(|_| "denied").unwrap();
        let html = diagram(&ctx, &projects, Some("site")).into_string();
        // Links between projects and the wiring inside a project, for the highlight.
        assert!(html.contains(r#"data-name="site" data-to="pg""#), "{html}");
        assert!(
            html.contains(r#"data-name="shop-front" data-to="shop-api""#),
            "{html}"
        );
        assert!(html.contains("site public") && html.contains("site privé"));
        assert!(
            html.contains(r#"class="node sel me""#),
            "the page's own container stands out"
        );
    }

    #[tokio::test]
    async fn named_configurations_saved_and_applied() {
        let st = state(":memory:");
        let jar = signed_in(&st, 1);
        {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![web(3000, 20000)];
            db::save_project(&c, &site).unwrap();
            db::add_shared_network(
                &c,
                &db::SharedNet {
                    name: "front".into(),
                    description: "les sites".into(),
                    created_at: 1,
                    title: String::new(),
                },
            )
            .unwrap();
        }
        let form = |v: &[(&str, &str)]| {
            axum::Form(
                v.iter()
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        let to = |r: axum::response::Redirect| {
            r.into_response().headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        };
        // A name is required.
        let r = preset_save(
            State(st.clone()),
            jar.clone(),
            form(&[("name", ""), ("public", "1")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).contains("err="));
        let r = preset_save(
            State(st.clone()),
            jar.clone(),
            form(&[
                ("name", "Site public"),
                ("public", "1"),
                ("auto", ""),
                ("networks", "front"),
            ]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).contains("ok="));
        let saved = db::net_preset(&st.db.lock().unwrap(), "Site public").unwrap();
        assert_eq!(
            (saved.public, saved.auto_domain, saved.networks.clone()),
            (Some(true), None, vec!["front".to_string()])
        );
        // Shown with what it sets, and offered for the projects.
        let html = tab(&st, &jar, "presets", None).await;
        assert!(html.contains("Site public") && html.contains(r#"action="/network/preset/apply""#));
        assert!(
            html.contains("Accès public") && html.contains("Rejoint front"),
            "what it sets, in words"
        );
        let html = tab(&st, &jar, "shared", None).await;
        assert!(html.contains(r#"action="/network/shared/front/join""#));
        assert!(html.contains("les sites"), "the network's description");
        // Applied: the project is public and on the shared network (its container doesn't exist yet).
        let r = preset_apply(
            State(st.clone()),
            jar.clone(),
            form(&[("name", "Site public"), ("project", "site")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).contains("ok="), "applied");
        let p = db::get_project(&st.db.lock().unwrap(), "site")
            .unwrap()
            .unwrap();
        assert!(p.public);
        assert_eq!(
            p.networks
                .iter()
                .map(|x| x.network.as_str())
                .collect::<Vec<_>>(),
            vec![docker::lan_network("front").as_str()]
        );
        let html = tab(&st, &jar, "shared", None).await;
        assert!(
            html.contains(r#"action="/network/shared/front/leave""#),
            "listed as a member"
        );
    }

    #[tokio::test]
    async fn made_by_who_manages_projects() {
        let st = state(":memory:");
        let (maker, viewer) = {
            let c = st.db.lock().unwrap();
            for n in ["site", "api", "pg"] {
                db::save_project(&c, &row(n)).unwrap();
            }
            let maker = db::save_profile(
                &c,
                &db::Profile {
                    id: 0,
                    name: "Dev".into(),
                    projects: vec!["site".into(), "api".into()],
                    can_manage: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let viewer = db::save_profile(
                &c,
                &db::Profile {
                    id: 0,
                    name: "Lecteur".into(),
                    projects: vec!["site".into()],
                    ..Default::default()
                },
            )
            .unwrap();
            (maker, viewer)
        };
        let form = |v: &[(&str, &str)]| {
            axum::Form(
                v.iter()
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        let to = |r: axum::response::Redirect| {
            r.into_response().headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        };
        let jar = signed_in(&st, maker);
        // A profile that manages projects: the forms are there, and it makes a configuration with ports.
        let html = tab(&st, &jar, "shared", None).await + &tab(&st, &jar, "presets", None).await;
        assert!(
            html.contains(r#"action="/network/shared""#)
                && html.contains(r#"action="/network/preset""#)
                && html.contains(r#"name="ports""#)
        );
        let r = preset_save(
            State(st.clone()),
            jar.clone(),
            form(&[("name", "Jeu"), ("ports", "25565/tcp 8080")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).contains("ok="));
        assert_eq!(
            db::net_preset(&st.db.lock().unwrap(), "Jeu").unwrap().ports,
            vec!["25565/tcp".to_string(), "8080".to_string()]
        );
        let r = preset_save(
            State(st.clone()),
            jar.clone(),
            form(&[("name", "Faux"), ("ports", "80/xyz")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        let back = to(r);
        assert!(
            back.contains("err=") && back.contains("ports=80%2Fxyz"),
            "the typed ports are kept: {back}"
        );
        // A link to a project it doesn't see is refused.
        let r = preset_save(
            State(st.clone()),
            jar.clone(),
            form(&[("name", "Base"), ("links", "pg")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).contains("err=projet+introuvable"));
        assert!(db::net_preset(&st.db.lock().unwrap(), "Base").is_none());
        // Shown with its ports.
        let html = tab(&st, &jar, "presets", None).await;
        assert!(html.contains("25565/tcp"));
        // It creates a network; deletes it while only its projects are on it, not once another is.
        for (net, members) in [("mine", vec!["site", "api"]), ("ours", vec!["site", "pg"])] {
            // Allowed (the Docker network itself isn't made in tests: the row is added below).
            assert!(
                shared_create(State(st.clone()), jar.clone(), form(&[("name", net)]))
                    .await
                    .is_ok(),
                "{net}"
            );
            let _ = db::add_shared_network(
                &st.db.lock().unwrap(),
                &db::SharedNet {
                    name: net.into(),
                    description: String::new(),
                    created_at: 1,
                    title: String::new(),
                },
            );
            for m in members {
                let mut p = db::get_project(&st.db.lock().unwrap(), m).unwrap().unwrap();
                p.networks.push(db::ExtraNet {
                    network: docker::lan_network(net),
                    aliases: vec![m.into()],
                });
                db::save_project(&st.db.lock().unwrap(), &p).unwrap();
            }
        }
        let html = tab(&st, &jar, "shared", None).await;
        assert!(
            html.contains(r#"action="/network/shared/mine/delete""#)
                && !html.contains(r#"action="/network/shared/ours/delete""#)
        );
        let r = shared_delete(
            State(st.clone()),
            jar.clone(),
            Path("ours".into()),
            form(&[]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).contains("err="));
        assert_eq!(db::shared_networks(&st.db.lock().unwrap()).len(), 2, "kept");
        // A profile that only sees projects makes nothing.
        let read = signed_in(&st, viewer);
        let html = tab(&st, &read, "", None).await
            + &tab(&st, &read, "shared", None).await
            + &tab(&st, &read, "presets", None).await;
        assert!(html.contains("Jeu"), "it sees the configurations");
        assert!(
            !html.contains(r#"action="/network/shared""#)
                && !html.contains(r#"action="/network/preset""#)
                && !html.contains("/delete")
                && !html.contains("data-dialog")
        );
        assert!(
            shared_create(State(st.clone()), read.clone(), form(&[("name", "x")]))
                .await
                .is_err()
        );
        assert!(
            preset_save(State(st.clone()), read.clone(), form(&[("name", "x")]))
                .await
                .is_err()
        );
        assert!(
            preset_delete(State(st.clone()), read, form(&[("name", "Jeu")]))
                .await
                .is_err()
        );
    }

    #[test]
    fn addresses_of_the_page_and_where_forms_come_back() {
        assert_eq!(here(Part::Projects, None), "/network");
        assert_eq!(here(Part::Shared, None), "/network?tab=shared");
        assert_eq!(here(Part::Projects, Some("shop")), "/network?project=shop");
        assert_eq!(
            here(Part::Presets, Some("le fournil")),
            "/network?tab=presets&project=le+fournil"
        );
        let q = |t: &str| HashMap::from([("tab".to_string(), t.to_string())]);
        assert_eq!(
            (
                Part::of(&q("schema")),
                Part::of(&q("shared")),
                Part::of(&q("presets")),
                Part::of(&q("nope")),
                Part::of(&HashMap::new())
            ),
            (
                Part::Schema,
                Part::Shared,
                Part::Presets,
                Part::Projects,
                Part::Projects
            )
        );
        // The tabs of before (a bookmark) lead to the page, not to an error.
        assert_eq!(
            (Part::of(&q("internet")), Part::of(&q("between"))),
            (Part::Projects, Part::Projects)
        );
        // A form's `back` is followed only to this page.
        assert_eq!(
            came_from(Some("/network?tab=presets&project=shop"), Part::Shared),
            "/network?tab=presets&project=shop"
        );
        assert_eq!(came_from(Some("/network"), Part::Shared), "/network");
        for bad in [
            "//evil.example",
            "/networks",
            "/network/../x",
            "https://evil.example/network?x",
            "/network?x=\\evil",
            "/projects/a",
        ] {
            assert_eq!(
                came_from(Some(bad), Part::Shared),
                "/network?tab=shared",
                "{bad}"
            );
        }
        assert_eq!(came_from(None, Part::Projects), "/network");
        // With a message, and what was typed kept only on an error.
        let to = |r: axum::response::Redirect| {
            r.into_response().headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        };
        let f = vec![(
            "back".to_string(),
            "/network?tab=presets&project=shop".to_string(),
        )];
        assert_eq!(
            to(back(&f, Part::Shared, Ok("fait".into()), &[("name", "x")])),
            "/network?tab=presets&project=shop&ok=fait"
        );
        assert_eq!(
            to(back(
                &[],
                Part::Presets,
                Err("non".into()),
                &[("preset", "1"), ("name", "x")]
            )),
            "/network?tab=presets&err=non&preset=1&name=x"
        );
    }

    #[tokio::test]
    async fn the_projects_then_a_page_for_what_is_needed_less() {
        let st = state(":memory:");
        {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![web(3000, 20000)];
            site.auto_domain = true;
            site.links = vec!["pg".into()];
            db::save_project(&c, &site).unwrap();
            db::save_project(&c, &{
                let mut pg = row("pg");
                pg.template = "postgres".into();
                pg
            })
            .unwrap();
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
            db::save_net_preset(
                &c,
                &db::NetPreset {
                    name: "Site public".into(),
                    public: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let jar = signed_in(&st, 1);
        // The page: every project in the list, and the rest one link away, with its count.
        let home = tab(&st, &jar, "", None).await;
        for link in [
            r#"href="/network?project=site""#,
            r#"href="/network?project=pg""#,
            r#"href="/network?tab=schema""#,
            r#"href="/network?tab=shared""#,
            r#"href="/network?tab=presets""#,
        ] {
            assert!(home.contains(link), "{link}");
        }
        for n in ["Réseaux partagés<b>1</b>", "Configurations<b>1</b>"] {
            assert!(home.contains(n), "{n}");
        }
        // Nobody chose a project: the first one's sheet, with its path, and nothing picked.
        assert!(
            home.contains("rs-node")
                && home.contains("Le chemin jusqu")
                && !home.contains(r#"class="r2-two picked""#)
        );
        assert!(
            !home.contains("data-flow")
                && !home.contains("<table")
                && !home.contains("Site public")
                && !home.contains("/network/preset")
                && !home.contains(r#"action="/network/shared""#),
            "nothing of the other pages"
        );
        // A project's sheet: its address, its link, and Docker's names folded in <details>.
        let site = tab(&st, &jar, "", Some("site")).await;
        assert!(
            site.contains("203.0.113.1:20000")
                && site.contains("pg:5432")
                && site.contains(r#"class="r2-two picked""#)
        );
        let net = docker::network_name("pg");
        assert!(
            site.split("<details").skip(1).any(|d| d.contains(&net))
                && !site.split("<details").next().unwrap().contains(&net),
            "the Docker name only under Détails Docker"
        );
        // Qui parle à qui: the whole server, nothing to fill in.
        let schema = tab(&st, &jar, "schema", None).await;
        assert!(
            schema.contains("data-flow")
                && schema.contains("Qui parle à qui")
                && !schema.contains("<dialog")
        );
        // Réseaux partagés: creating one, and Docker's names folded there too.
        let shared = tab(&st, &jar, "shared", None).await;
        assert!(shared.contains(r#"action="/network/shared""#));
        let lan = docker::lan_network("front");
        assert!(
            shared.split("<details").skip(1).any(|d| d.contains(&lan))
                && !shared.split("<details").next().unwrap().contains(&lan),
            "the Docker name only under Détails"
        );
        assert!(!shared.contains("data-flow") && !shared.contains("/network/domain"));
        // Configurations: each with what it sets, and its window to apply it.
        let presets = tab(&st, &jar, "presets", None).await;
        assert!(
            presets.contains("Site public")
                && presets.contains("Accès public")
                && presets.contains(r#"data-dialog="dlg-apply-0""#)
                && presets.contains(r#"id="dlg-apply-0""#)
        );
        assert!(!presets.contains("data-flow") && !presets.contains("/network/domain"));
        // Every form sits in a window that a button opens: none is laid out in a page.
        for (html, form) in [
            (&site, "/network/domain"),
            (&site, "/network/port"),
            (&site, "/network/link"),
            (&site, "/network/join"),
            (&shared, "/network/shared"),
            (&presets, "/network/preset"),
        ] {
            let at = html
                .find(&format!(r#"action="{form}""#))
                .unwrap_or_else(|| panic!("{form}"));
            let before = &html[..at];
            assert!(
                before
                    .rfind("<dialog")
                    .is_some_and(|d| before.rfind("</dialog>").map_or(true, |e| e < d)),
                "{form} is inside a window"
            );
        }
        // The side pages lead back to the page.
        for html in [&schema, &shared, &presets] {
            assert!(html.contains(r#"href="/network""#));
        }
    }

    #[tokio::test]
    async fn one_project_at_a_time() {
        let st = state(":memory:");
        {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![web(3000, 20000)];
            site.auto_domain = true;
            site.links = vec!["pg".into()];
            db::save_project(&c, &site).unwrap();
            let mut blog = row("blog");
            blog.ports = vec![
                web(8080, 20001),
                PortMap {
                    container: 25565,
                    host: 25565,
                    tcp: true,
                    udp: false,
                    ..Default::default()
                },
            ];
            blog.auto_domain = true;
            blog.links = vec!["cache".into()];
            db::save_project(&c, &blog).unwrap();
            db::save_project(&c, &{
                let mut pg = row("pg");
                pg.template = "postgres".into();
                pg
            })
            .unwrap();
            db::save_project(&c, &{
                let mut r = row("cache");
                r.template = "redis".into();
                r
            })
            .unwrap();
        }
        let jar = signed_in(&st, 1);
        // The sheet of the project chosen: its addresses and ports, not the others'.
        let one = tab(&st, &jar, "", Some("site")).await;
        assert!(
            one.contains("203.0.113.1:20000")
                && !one.contains("203.0.113.1:20001")
                && !one.contains("25565")
        );
        assert!(
            one.contains(r#"href="/network?project=site" aria-current="true""#),
            "the list shows the project chosen"
        );
        // The list says how each project is reached, in a few words.
        assert!(
            one.contains("Privé · port ouvert") && one.contains("Interne"),
            "{one}"
        );
        // Its forms keep it, and on a phone a link goes back to the list.
        assert!(
            one.contains(r#"name="back" value="/network?project=site""#),
            "{one}"
        );
        assert!(one.contains("Tous les projets"));
        // Its links only.
        assert!(one.contains("pg:5432") && !one.contains("cache:6379"));
        // Another one: its address, its port open to all, its own link.
        let blog = tab(&st, &jar, "", Some("blog")).await;
        assert!(
            blog.contains("203.0.113.1:20001")
                && blog.contains("25565/tcp")
                && blog.contains("Ouvert à tous")
                && !blog.contains("203.0.113.1:20000")
        );
        assert!(blog.contains("cache:6379") && !blog.contains("pg:5432"));
        // The project a link leads to shows who reaches it, and that nothing comes from the Internet.
        let pg = tab(&st, &jar, "", Some("pg")).await;
        assert!(pg.contains("joint par") && pg.contains("pg:5432") && !pg.contains("cache:6379"));
        assert!(pg.contains("joignable depuis Internet") && !pg.contains(r#"role="switch""#));
        // A name that isn't a project of this profile: the first project, as if none was asked.
        let none = tab(&st, &jar, "", Some("nothing")).await;
        assert!(
            none.contains("203.0.113.1:20001")
                && !none.contains("project=nothing")
                && !none.contains(r#"class="r2-two picked""#)
        );
    }

    #[test]
    fn the_path_of_a_project() {
        let st = state(":memory:");
        {
            let c = st.db.lock().unwrap();
            db::create_session(&c, "t", 3600, None, Some(1)).unwrap();
            db::save_stack(&c, &stack("shop")).unwrap();
            let lan = || {
                vec![db::ExtraNet {
                    network: docker::lan_network("back"),
                    aliases: Vec::new(),
                }]
            };
            let mut front = row("shop-front");
            front.stack = Some("shop".into());
            front.ports = vec![web(80, 20001)];
            front.auto_domain = true;
            front.public = true;
            let mut api = row("shop-api");
            api.stack = Some("shop".into());
            api.alias = Some("api".into());
            api.ports = vec![web(8000, 20002)];
            api.auto_domain = true;
            api.links = vec!["pg".into()];
            api.networks = lan();
            let mut base = row("shop-db");
            base.stack = Some("shop".into());
            base.template = "postgres".into();
            let mut pg = row("pg");
            pg.template = "postgres".into();
            let mut tool = row("tool");
            tool.networks = lan();
            let mut mc = row("mc");
            mc.ports = vec![PortMap {
                container: 25565,
                host: 25565,
                tcp: true,
                udp: false,
                ..Default::default()
            }];
            for p in [front, api, base, pg, tool, mc] {
                db::save_project(&c, &p).unwrap();
            }
            db::add_shared_network(
                &c,
                &db::SharedNet {
                    name: "back".into(),
                    description: String::new(),
                    created_at: 1,
                    title: String::new(),
                },
            )
            .unwrap();
        }
        let jar = CookieJar::new().add(axum_extra::extract::cookie::Cookie::new(
            crate::auth::COOKIE,
            "t",
        ));
        let ctx = super::super::ctx(&st, &jar).map_err(|_| "denied").unwrap();
        let rows = web_rows(
            &st,
            &ctx.projects,
            &ctx.stacks,
            &HashMap::new(),
            &HashMap::new(),
        );
        let open = open_ports(&st, &ctx.projects);
        let l = links(&ctx.projects);
        let shared = db::shared_networks(&st.db.lock().unwrap());
        // What visitors reach first, the data last; each with how it is reached.
        let (stops, far) = path_of(&ctx, "shop", &rows, &open, &l, &shared);
        assert_eq!(
            stops
                .iter()
                .map(|s| (s.name.as_str(), s.web))
                .collect::<Vec<_>>(),
            vec![("front", Some(true)), ("api", Some(false)), ("db", None)]
        );
        assert!(
            stops[0].what.ends_with("port 80") && stops[2].what == "Base de données",
            "{} / {}",
            stops[0].what,
            stops[2].what
        );
        assert!(stops.iter().all(|s| s.direct.is_empty()));
        // What it talks to: the project its API is linked to, and the shared network it is on.
        assert_eq!(
            far.iter()
                .map(|f| (f.rel, f.key.as_str()))
                .collect::<Vec<_>>(),
            vec![(Rel::Out, "pg"), (Rel::Shared, "back")]
        );
        assert_eq!(
            far[0].wires,
            vec![(1, Some(0))],
            "a cable from the API to pg"
        );
        assert_eq!(
            (
                far[1]
                    .nodes
                    .iter()
                    .map(|n| n.0.as_str())
                    .collect::<Vec<_>>(),
                far[1].wires.clone()
            ),
            (vec!["tool"], vec![(1, None)])
        );
        // Seen from the other side: who reaches it, and nothing from the Internet.
        let (stops, far) = path_of(&ctx, "pg", &rows, &open, &l, &shared);
        assert_eq!(
            (
                stops.len(),
                stops[0].web,
                far.len(),
                far[0].rel,
                far[0].key.as_str()
            ),
            (1, None, 1, Rel::In, "shop")
        );
        // A port open straight on the server.
        let (stops, far) = path_of(&ctx, "mc", &rows, &open, &l, &shared);
        assert_eq!(
            (stops[0].web, stops[0].direct.clone(), far.len()),
            (None, vec![25565], 0)
        );
        // Drawn twice (wide with cables, narrow from top to bottom), in plain words.
        let html = path(&ctx, "shop", &rows, &open, &l, &shared).into_string();
        for cable in [
            r#"class="c base""#,
            r#"class="c pub""#,
            r#"class="c priv""#,
            r#"class="c link""#,
            r#"class="c lan""#,
        ] {
            assert_eq!(html.matches(cable).count(), 1, "{cable}");
        }
        for words in [
            "Visiteurs",
            "vérifie qui entre",
            "ouvert à tous",
            "connexion demandée",
            "invisible d",
            "Base de données",
        ] {
            assert!(html.contains(words), "{words}");
        }
        assert!(
            html.contains("rs-wide")
                && html.contains("rs-tall")
                && html.contains(r#"href="/network?project=pg""#)
        );
        let html = path(&ctx, "mc", &rows, &open, &l, &shared).into_string();
        assert!(
            html.contains("Port 25565")
                && html.contains("sans vérification")
                && html.contains("port ouvert à tous")
        );
        assert!(!html.contains(r#"class="c priv""#) && !html.contains(r#"class="c link""#));
        // Not a project of this profile: nothing.
        assert!(path(&ctx, "nothing", &rows, &open, &l, &shared)
            .into_string()
            .is_empty());
    }

    #[tokio::test]
    async fn a_port_or_a_shared_network_from_the_sheet() {
        let st = state(":memory:");
        let viewer = {
            let c = st.db.lock().unwrap();
            db::save_project(&c, &row("app")).unwrap();
            db::add_shared_network(
                &c,
                &db::SharedNet {
                    name: "back".into(),
                    description: String::new(),
                    created_at: 1,
                    title: String::new(),
                },
            )
            .unwrap();
            db::save_profile(
                &c,
                &db::Profile {
                    id: 0,
                    name: "Lecteur".into(),
                    projects: vec!["app".into()],
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let jar = signed_in(&st, 1);
        let form = |v: &[(&str, &str)]| {
            axum::Form(
                v.iter()
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        let to = |r: axum::response::Redirect| {
            r.into_response().headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        };
        // A port that isn't one: back to the sheet, with what was typed for the window.
        let r = add_port(
            State(st.clone()),
            jar.clone(),
            form(&[
                ("project", "app"),
                ("kind", "tcp"),
                ("port", "abc"),
                ("back", "/network?project=app"),
            ]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        let back = to(r);
        assert!(
            back.starts_with("/network?project=app&err=")
                && back.contains("port=abc")
                && back.contains("kind=tcp"),
            "{back}"
        );
        assert!(db::get_project(&st.db.lock().unwrap(), "app")
            .unwrap()
            .unwrap()
            .ports
            .is_empty());
        // A shared network chosen in the form: joined (its container doesn't exist yet), then not twice.
        let r = join(
            State(st.clone()),
            jar.clone(),
            form(&[
                ("project", "app"),
                ("network", "back"),
                ("back", "/network?project=app"),
            ]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).starts_with("/network?project=app&ok="));
        assert_eq!(
            db::get_project(&st.db.lock().unwrap(), "app")
                .unwrap()
                .unwrap()
                .networks
                .iter()
                .map(|x| x.network.clone())
                .collect::<Vec<_>>(),
            vec![docker::lan_network("back")]
        );
        let r = join(
            State(st.clone()),
            jar.clone(),
            form(&[("project", "app"), ("network", "back")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(to(r).starts_with("/network?err="));
        let r = join(
            State(st.clone()),
            jar.clone(),
            form(&[("project", "app"), ("network", "nothing")]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        assert!(
            to(r).starts_with("/network?err="),
            "a network that doesn't exist"
        );
        // A profile that only sees the project changes nothing.
        let read = signed_in(&st, viewer);
        assert!(add_port(
            State(st.clone()),
            read.clone(),
            form(&[("project", "app"), ("kind", "web"), ("port", "3000")])
        )
        .await
        .is_err());
        assert!(join(
            State(st.clone()),
            read,
            form(&[("project", "app"), ("network", "back")])
        )
        .await
        .is_err());
    }

    /// The ids named by an attribute of the page: `data-rm="a b"` gives a and b.
    fn named<'a>(html: &'a str, attr: &str) -> Vec<&'a str> {
        html.split(&format!(r#" {attr}=""#))
            .skip(1)
            .flat_map(|x| x.split('"').next().unwrap().split(' '))
            .collect()
    }

    #[tokio::test]
    async fn set_by_hand_on_the_path() {
        let st = state(":memory:");
        let viewer = {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![
                web(3000, 20000),
                PortMap {
                    container: 25565,
                    host: 25565,
                    tcp: true,
                    udp: false,
                    ..Default::default()
                },
            ];
            site.auto_domain = true;
            site.links = vec!["pg".into()];
            site.networks = vec![db::ExtraNet {
                network: docker::lan_network("back"),
                aliases: vec!["site".into()],
            }];
            db::save_project(&c, &site).unwrap();
            db::save_project(&c, &{
                let mut pg = row("pg");
                pg.template = "postgres".into();
                pg
            })
            .unwrap();
            db::save_project(&c, &{
                let mut t = row("tool");
                t.networks = vec![db::ExtraNet {
                    network: docker::lan_network("back"),
                    aliases: vec!["tool".into()],
                }];
                t
            })
            .unwrap();
            db::add_domain(&c, "shop.example.com", "site", 3000).unwrap();
            for n in ["back", "jobs"] {
                db::add_shared_network(
                    &c,
                    &db::SharedNet {
                        name: n.into(),
                        description: String::new(),
                        created_at: 1,
                        title: String::new(),
                    },
                )
                .unwrap();
            }
            db::save_profile(
                &c,
                &db::Profile {
                    id: 0,
                    name: "Lecteur".into(),
                    projects: vec!["site".into(), "pg".into(), "tool".into()],
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let jar = signed_in(&st, 1);
        let html = tab(&st, &jar, "", Some("site")).await;
        let sheet = html
            .split(r#"id="path""#)
            .nth(1)
            .unwrap()
            .split(r#"id="internet""#)
            .next()
            .unwrap();
        // The pieces: the access, a port, a domain name, the other projects, the networks it
        // is not on yet, a new one. Not the network it is on already.
        for piece in [
            r#"data-piece="pub""#,
            r#"data-piece="priv""#,
            r#"data-piece="port""#,
            r#"data-piece="domain""#,
            r#"data-piece="link" data-value="pg""#,
            r#"data-piece="link" data-value="tool""#,
            r#"data-piece="lan" data-value="jobs""#,
            r#"data-piece="newlan""#,
        ] {
            assert!(
                sheet.contains(&format!(r#"type="button" {piece}"#)),
                "{piece}"
            );
        }
        assert!(!sheet.contains(r#"type="button" data-piece="lan" data-value="back""#));
        // Its container takes them, but not what it has: private, so « Connexion demandée »
        // is not for it, nor pg or the network « back » once more.
        let node = sheet
            .split(r#"data-node="site""#)
            .nth(1)
            .unwrap()
            .split('>')
            .next()
            .unwrap();
        assert!(
            node.contains(r#"data-accept="port link lan newlan pub domain""#)
                && node.contains(r#"data-has="link:pg lan:back""#),
            "{node}"
        );
        assert_eq!(
            sheet.matches(r#"data-node="site""#).count(),
            2,
            "on both drawings"
        );
        // What is drawn names the form that takes it off, and each form is on the sheet.
        for form in [
            "rsf-unlink-site-pg",
            "rsf-leave-back-site",
            "rsf-port-site-25565_tcp",
            "rsf-dom-site-shop.example.com",
        ] {
            assert!(
                named(sheet, "data-rm").contains(&form),
                "{form}: {:?}",
                named(sheet, "data-rm")
            );
        }
        for id in named(&html, "data-rm") {
            assert_eq!(
                html.matches(&format!(
                    r#"<form class="inline end" method="post" id="{id}""#
                ))
                .count()
                    + html
                        .matches(&format!(r#"<form class="inline" method="post" id="{id}""#))
                        .count(),
                1,
                "{id}"
            );
        }
        // A piece opens a window of the sheet, or sends the form of the container's switch.
        for win in named(&html, "data-win") {
            assert!(
                html.contains(&format!(r#"<dialog class="fdlg" id="{win}""#)),
                "{win}"
            );
        }
        assert!(
            sheet.contains(r#"data-form="rsf-acc-{node}-""#)
                && html.contains(r#"id="rsf-acc-site-""#)
        );
        // Words for the bar and for « Retirer », made here.
        assert!(
            sheet.contains("Retirer la liaison de site vers pg")
                && sheet.contains("Lâche ici pour retirer shop.example.com")
                && sheet.contains("Noms de domaine")
        );
        assert!(
            sheet.contains(r#"class="dnd-bin" hidden"#)
                && sheet.contains(r#"class="dnd-bar" hidden"#)
                && sheet.contains(r#"data-dnd="Poser ici""#)
        );
        // Seen from pg: the link is site's, nothing to take off from here; pg takes pieces.
        let pg = tab(&st, &jar, "", Some("pg")).await;
        assert!(
            pg.contains(r#"data-node="pg""#) && !pg.contains("rsf-unlink-site-pg"),
            "a link is undone from the project that has it"
        );
        // A profile that only sees the project: the same picture, nothing to set by hand.
        let reader = signed_in(&st, viewer);
        let read = tab(&st, &reader, "", Some("site")).await;
        assert!(read.contains("rs-node") && read.contains("Le chemin jusqu"));
        for none in [
            "data-dnd",
            "data-piece",
            "data-node",
            "data-rm",
            "rs-kit",
            "dnd-bin",
            "dnd-bar",
            "dlg-newlan",
        ] {
            assert!(!read.contains(none), "{none}");
        }

        // « Nouveau »: who makes networks and manages the container; the name typed is kept.
        let form = |v: &[(&str, &str)]| {
            axum::Form(
                v.iter()
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        let to = |r: axum::response::Redirect| {
            r.into_response().headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        };
        assert!(join(
            State(st.clone()),
            reader,
            form(&[("project", "site"), ("new", "Files")])
        )
        .await
        .is_err());
        // (No Docker in tests: the network itself is not made, the answer comes back to the window.)
        let r = join(
            State(st.clone()),
            jar.clone(),
            form(&[
                ("project", "site"),
                ("new", "Files"),
                ("back", "/network?project=site"),
            ]),
        )
        .await
        .map_err(|_| "denied")
        .unwrap();
        let back = to(r);
        assert!(back.starts_with("/network?project=site&"), "{back}");
        if back.contains("err=") {
            assert!(
                back.contains("new=Files") && back.contains("from=site"),
                "{back}"
            );
            let again = tab(&st, &jar, "", Some("site")).await;
            assert!(
                !again.contains(r#"id="dlg-newlan" data-open-now"#),
                "opened again only with the error in the address"
            );
        } else {
            assert!(db::get_project(&st.db.lock().unwrap(), "site")
                .unwrap()
                .unwrap()
                .networks
                .iter()
                .any(|n| n.network == docker::lan_network("files")));
        }
    }
}
