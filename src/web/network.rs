//! Réseau: what connects the projects to the Internet and to each other, on one page for
//! all of them. Web addresses (automatic subdomains, or ports of the IP without a domain,
//! custom domains, paths of a project of several containers) with who may open them, the
//! ports open on the server, the private networks with who is on them, and the links
//! between projects. Nothing changes here: each row leads to the Réseau tab that sets it.
//! A profile sees the projects it may see; containers made outside DevHub are for admins.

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
        Some(s) => Owner { project: s.clone(), container: Some(p.short_label().to_string()), href: format!("/stacks/{s}/network") },
        None => Owner { project: p.name.clone(), container: None, href: format!("/projects/{}/network", p.name) },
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
pub(crate) fn web_rows(st: &AppState, projects: &[Project], stacks: &[db::Stack], domains: &HashMap<String, Vec<(String, u16)>>, routes: &HashMap<String, Vec<db::Route>>) -> Vec<Web> {
    let target = |p: &Project, port: u16| match p.stack {
        Some(_) => format!("{}:{port}", p.short_name()),
        None => port.to_string(),
    };
    let mut out = Vec::new();
    for s in stacks {
        let members: Vec<Project> = projects.iter().filter(|p| p.stack.as_deref() == Some(s.name.as_str())).cloned().collect();
        let entry = db::stack_entry(s, &members);
        let Some(url) = proxy::stack_url(st, &s.name, entry.as_ref()) else { continue };
        let e = entry.expect("an address has an entry container");
        let o = Owner { project: s.name.clone(), container: None, href: format!("/stacks/{}/network", s.name) };
        out.push(Web { owner: o.clone(), project: e.name.clone(), url: url.clone(), to: target(&e, e.first_http().map(|m| m.container).unwrap_or(0)), public: e.public, kind: Kind::Auto });
        for r in routes.get(&s.name).into_iter().flatten() {
            let Some(c) = members.iter().find(|m| m.name == r.project) else { continue };
            out.push(Web { owner: o.clone(), project: c.name.clone(), url: format!("{url}{}", r.path), to: target(c, r.port), public: c.public, kind: Kind::Path });
        }
    }
    for p in projects {
        if p.auto_domain {
            let first = p.first_http().map(|m| m.container);
            for m in p.http_ports() {
                let url = proxy::url_for(st, p, if Some(m.container) == first { None } else { Some(m.container) });
                out.push(Web { owner: owner(p), project: p.name.clone(), url, to: target(p, m.container), public: p.public, kind: Kind::Auto });
            }
        }
        for (h, port) in domains.get(&p.name).into_iter().flatten() {
            out.push(Web { owner: owner(p), project: p.name.clone(), url: format!("https://{h}"), to: target(p, *port), public: p.public, kind: Kind::Domain });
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
    /// Anyone may connect (TCP and UDP always), or only signed-in DevHub profiles.
    pub public: bool,
}

/// Ports the projects open on the server, by number: their public TCP and UDP ports and,
/// without a domain, the port of the IP each web port is served on.
pub(crate) fn open_ports(st: &AppState, projects: &[Project]) -> Vec<Open> {
    let mut out = Vec::new();
    for p in projects {
        for m in p.public_ports() {
            out.push(Open { owner: owner(p), project: p.name.clone(), spec: m.spec(), port: m.host, app: m.container, proto: if m.udp { "UDP" } else { "TCP" }, address: proxy::public_address(st, m), public: true });
        }
        if st.cfg.ip_mode && p.auto_domain {
            for m in p.http_ports() {
                out.push(Open { owner: owner(p), project: p.name.clone(), spec: m.spec(), port: m.host, app: m.container, proto: "HTTPS", address: proxy::url_for(st, p, Some(m.container)), public: p.public });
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
    let member = |p: &Project, names: Vec<String>, joins: bool| Member { project: Some(p.name.clone()), container: docker::container_name(&p.name), names, joins, ip: None };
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
        let o = Owner { project: s.name.clone(), container: None, href: format!("/stacks/{}/network", s.name) };
        nets.push(Net { name: docker::stack_network(&s.name), kind: NetKind::Stack, owner: Some(o), members, subnet: None });
    }
    let mut alone = 0;
    for p in projects {
        let incoming: Vec<&Project> = projects.iter().filter(|o| o.links.contains(&p.name)).collect();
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
        members.extend(incoming.into_iter().map(|o| member(o, vec![o.name.clone()], true)));
        nets.push(Net { name: docker::network_name(&p.name), kind: NetKind::Project, owner: Some(owner(p)), members, subnet: None });
    }
    let mut outside: BTreeMap<&str, Vec<Member>> = BTreeMap::new();
    for p in projects {
        for x in &p.networks {
            let names = if docker::lan_name(&x.network).is_some() { docker::lan_aliases(p) } else { x.aliases.clone() };
            outside.entry(&x.network).or_default().push(member(p, names, false));
        }
    }
    nets.extend(outside.into_iter().map(|(n, members)| {
        let kind = if docker::lan_name(n).is_some() { NetKind::Shared } else { NetKind::Outside };
        Net { name: n.to_string(), kind, owner: None, members, subnet: None }
    }));
    (nets, alone)
}

/// What Docker says of a network: its subnet and the running containers on it (name → IPv4).
async fn inspect(d: &bollard::Docker, net: &str) -> Option<(Option<String>, Vec<(String, Option<String>)>)> {
    let n = d.inspect_network::<String>(net, None).await.ok()?;
    let subnet = n.ipam.and_then(|i| i.config).and_then(|c| c.into_iter().find_map(|c| c.subnet));
    let mut on: Vec<(String, Option<String>)> = n
        .containers
        .unwrap_or_default()
        .into_values()
        .filter_map(|c| Some((c.name?, c.ipv4_address.and_then(|a| a.split('/').next().map(str::to_string)).filter(|a| !a.is_empty()))))
        .collect();
    on.sort();
    Some((subnet, on))
}

/// Adds Docker's view to a planned network: addresses of the running members and, for an
/// admin, the other containers on it (DevHub's own container left out).
fn merge(net: &mut Net, live: Option<(Option<String>, Vec<(String, Option<String>)>)>, admin: bool, me: Option<&str>) {
    let Some((subnet, on)) = live else { return };
    net.subnet = subnet;
    for (name, ip) in on {
        if let Some(m) = net.members.iter_mut().find(|m| m.container == name) {
            m.ip = ip;
        } else if admin && Some(name.as_str()) != me {
            net.members.push(Member { project: None, container: name.clone(), names: vec![name], joins: false, ip });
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
            let port = target.and_then(|o| o.connection().map(|c| c.2).or_else(|| o.ports.first().map(|m| m.container)));
            out.push(Link { from: p, to: t, address: port.map(|port| format!("{t}:{port}")), var: target.and_then(|o| o.connection().map(|c| c.0)) });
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
        match p.stack.as_deref().filter(|s| stacks.iter().any(|x| x.name == *s)) {
            Some(s) => match out.iter_mut().find(|z| z.owner.container.is_none() && z.owner.project == s && z.network == docker::stack_network(s)) {
                Some(z) => z.nodes.push(p),
                None => out.push(Zone { owner: Owner { project: s.to_string(), container: None, href: format!("/stacks/{s}/network") }, network: docker::stack_network(s), nodes: vec![p] }),
            },
            None => out.push(Zone { owner: owner(p), network: docker::network_name(&p.name), nodes: vec![p] }),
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
        to.entry(&p.name).or_default().extend(p.links.iter().cloned());
    }
    for z in zones.iter().filter(|z| z.nodes.len() > 1) {
        let members: Vec<Project> = z.nodes.iter().map(|p| (*p).clone()).collect();
        for w in super::stack::wiring(&members) {
            if let Some(p) = z.nodes.iter().find(|p| p.name == w.from) {
                to.entry(&p.name).or_default().push(w.to);
            }
        }
    }
    let short = |n: &str| projects.iter().find(|p| p.name == n).map(|p| if p.stack.is_some() { p.short_name().to_string() } else { p.name.clone() }).unwrap_or_else(|| n.to_string());
    let entry = |p: &Project| -> Option<String> {
        let s = ctx.stack_of(p)?;
        let members: Vec<Project> = projects.iter().filter(|m| m.stack == p.stack).cloned().collect();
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
                        span.zl { a href=(z.owner.href) { (ctx.label(&z.owner.project)) } @if z.nodes.len() > 1 || focus.is_some() { span.dim { " · " (z.network) } } }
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
    format!("{public} publique{} · {private} privée{}", s(public), s(private))
}

pub async fn page(State(st): State<AppState>, jar: CookieJar, Query(q): Query<HashMap<String, String>>) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let admin = ctx.profile.admin;
    let builder = crate::lan::builds(&ctx.profile);
    // Deleting a shared network counts the projects this profile doesn't see too.
    let everyone = if builder && !admin { db::list_projects(&st.db.lock().unwrap()).unwrap_or_default() } else { Vec::new() };
    let (domains, routes) = {
        let c = st.db.lock().unwrap();
        let domains: HashMap<String, Vec<(String, u16)>> = ctx.projects.iter().map(|p| (p.name.clone(), db::domains_of(&c, &p.name))).collect();
        let routes: HashMap<String, Vec<db::Route>> = ctx.stacks.iter().map(|s| (s.name.clone(), db::routes_of(&c, &s.name))).collect();
        (domains, routes)
    };
    let web = web_rows(&st, &ctx.projects, &ctx.stacks, &domains, &routes);
    let open = open_ports(&st, &ctx.projects);
    let (mut nets, alone) = plan_networks(&ctx.projects, &ctx.stacks);
    let live = futures_util::future::join_all(nets.iter().map(|n| inspect(&st.docker, &n.name))).await;
    for (n, l) in nets.iter_mut().zip(live) {
        merge(n, l, admin, st.cfg.self_container.as_deref());
    }
    let links = links(&ctx.projects);
    // Containers made outside DevHub: their published ports are open on the server too.
    let others = if admin { docker::others(&st.docker, &ctx.names(), st.cfg.self_container.as_deref()).await } else { Vec::new() };
    let outside_ports: Vec<(&docker::Other, u16, u16, String)> = others.iter().flat_map(|o| o.ports.iter().map(move |(h, c, pr)| (o, *h, *c, pr.to_uppercase()))).collect();
    // The other Docker networks of the server, for an admin.
    let known: HashSet<&str> = nets.iter().map(|n| n.name.as_str()).collect();
    let other_nets: Vec<(String, String, Vec<String>)> = if admin {
        let list = st.docker.list_networks::<String>(None).await.unwrap_or_default();
        let mut v: Vec<(String, String, Vec<String>)> = Vec::new();
        for n in list {
            let Some(name) = n.name else { continue };
            if known.contains(name.as_str()) || docker::is_devhub_network(&name) || matches!(name.as_str(), "host" | "none") {
                continue;
            }
            let on: Vec<String> = others.iter().filter(|o| o.networks.contains(&name)).map(|o| o.name.clone()).collect();
            v.push((name, n.driver.unwrap_or_default(), on));
        }
        v.sort();
        v
    } else {
        Vec::new()
    };

    let public_web = web.iter().filter(|w| w.public).count();
    let scheme = st.cfg.origin.split_once("://").map(|x| x.0).unwrap_or("https");
    let access = |public: bool| html! {
        @if public { span.pill.public { (icon_c("globe", "sm")) "Public" } }
        @else { span.pill.private { (icon_c("lock", "sm")) "Privé" } }
    };
    let back = html! { input type="hidden" name="back" value=(HERE_PATH); };
    // Public / Privé as a button for a profile that manages the container (the project's tab does the same).
    let toggle = |project: &str, public: bool| html! {
        @if ctx.profile.manages(project) {
            @let en = crate::i18n::en();
            form.inline method="post" action={"/projects/" (project) "/" (if public { "private" } else { "public" })}
                data-confirm=[(!public).then(|| if en { format!("Make {project} public?") } else { format!("Rendre {project} public ?") })]
                data-confirm-body="Toutes ses adresses s'ouvriront sans connexion à DevHub." data-tone="warn" data-confirm-ok="Rendre public" {
                (back)
                button type="submit" class={"pill net-acc " (if public { "public" } else { "private" })} title=(if public { "Rendre privé" } else { "Rendre public" }) {
                    @if public { (icon_c("globe", "sm")) "Public" } @else { (icon_c("lock", "sm")) "Privé" }
                }
            }
        } @else { (access(public)) }
    };
    // Web ports a domain may point at: (value "container:port", label) of the containers this profile manages.
    let domain_targets: Vec<(String, String)> = ctx
        .projects
        .iter()
        .filter(|p| ctx.profile.manages(&p.name))
        .flat_map(|p| {
            let o = owner(p);
            let shown = ctx.label(&o.project).to_string();
            p.http_ports().map(move |m| (format!("{}:{}", p.name, m.container), format!("{}{} :{}", shown, o.container.as_ref().map(|c| format!(" / {c}")).unwrap_or_default(), m.container)))
        })
        .collect();
    let link_from: Vec<&Project> = ctx.projects.iter().filter(|p| ctx.profile.manages(&p.name)).collect();
    let (shared, presets) = {
        let c = st.db.lock().unwrap();
        (db::shared_networks(&c), db::net_presets(&c))
    };
    let label = |p: &Project| { let o = owner(p); match o.container { Some(c) => format!("{} / {c}", ctx.label(&o.project)), None => ctx.label(&o.project).to_string() } };
    let who = |o: &Owner| html! {
        a.cell-p href=(o.href) {
            (ctx.avatar(&o.project, "sm", None))
            span { b { (ctx.label(&o.project)) } @if let Some(c) = &o.container { span.mono { (c) } } }
        }
    };
    let state_dot = |name: &str| {
        let s = crate::ops::shown_state(&ctx.st, name, &ctx.status(name).state);
        html! { span class={"dot " (s)} title=(state_label(&s)) {} }
    };

    let body = html! {
        div.net.netpage {
        div.page-head { div {
            h1 { "Réseau" }
            p.lead { "Tout ce qui relie tes projets à Internet et entre eux : adresses web, ports ouverts sur le serveur, réseaux privés et projets liés. Chaque réglage se change dans l'onglet Réseau du projet." }
        } }
        (flash(&q))
        div.grid4.net-kpis style="margin-bottom:20px" {
            div.card.kpi {
                div.kpi-h { span.ic { (icon("globe")) } "Adresses web" }
                div.kpi-v { (web.len()) }
                div.foot { (web_split(public_web, web.len() - public_web)) }
            }
            div.card.kpi {
                div.kpi-h { span.ic { (icon("plug")) } "Ports ouverts" }
                div.kpi-v { (open.len() + outside_ports.len()) }
                div.foot { @if st.cfg.ip_mode { "sites web et ports TCP / UDP" } @else { "ports TCP / UDP ouverts à tous" } }
            }
            div.card.kpi {
                div.kpi-h { span.ic { (icon("network")) } "Réseaux privés" }
                div.kpi-v { (nets.len()) }
                div.foot { @if alone > 1 { (alone) " projets isolés, chacun sur son réseau" } @else { (alone) " projet isolé sur son propre réseau" } }
            }
            div.card.kpi {
                div.kpi-h { span.ic { (icon("link")) } "Projets liés" }
                div.kpi-v { (links.len()) }
                div.foot { "liaisons par nom sur un réseau privé" }
            }
        }

        // ---- Who talks to whom ----
        @if !ctx.projects.is_empty() {
            div.card.stalk.net-map style="margin-bottom:20px" {
                div.card-h {
                    h3 { "Qui parle à qui" }
                    span.sub { "les visiteurs entrent par DevHub ou par un port direct ; chaque projet reste sur son réseau" }
                    span.end.hide-m.dim style="font-size:12px" { "survole un conteneur : en vert ce qu'il joint, en jaune ce qui le joint" }
                }
                div.card-b { (diagram(&ctx, &ctx.projects, None)) }
            }
        }

        // ---- Shared networks and network configurations, named ----
        div.split.wide.net-split.net-made style="margin-bottom:20px" {
            div.card #shared {
                div.card-h { h3 { "Réseaux partagés" } span.sub { "les projets ajoutés se joignent par leur nom" } }
                @if shared.is_empty() {
                    div.card-b.muted { "Aucun. Crée un réseau, puis ajoute-y les projets qui doivent se parler : ils restent isolés des autres." }
                } @else {
                    div.net-list {
                        @for n in &shared {
                            @let on = crate::lan::members(&ctx.projects, &n.name);
                            div.net-item {
                                div.net-h {
                                    span.ic { (icon_c("network", "sm")) }
                                    b { (n.label()) }
                                    @if !n.description.is_empty() { span.muted.ndesc { (n.description) } }
                                    span.mono.dim.end.hide-m { (docker::lan_network(&n.name)) }
                                    @if admin || (builder && crate::lan::may_delete(&ctx.profile, &crate::lan::members(&everyone, &n.name))) {
                                        form.inline method="post" action={"/network/shared/" (n.name) "/delete"} data-confirm=(crate::lan::say(format!("Supprimer le réseau {} ?", n.label()), format!("Delete the network {}?", n.label()))) data-confirm-body="Ses projets le quittent et ne se joignent plus par ce réseau. Leurs autres réseaux ne changent pas." data-tone="danger" data-confirm-ok="Supprimer le réseau" {
                                            button.icon-btn.sm.bare type="submit" title="Supprimer" aria-label={"Supprimer le réseau " (n.label())} { (icon_c("trash", "sm")) }
                                        }
                                    }
                                }
                                div.lk-list {
                                    @if on.is_empty() { p.muted style="margin:0;font-size:13px" { "Aucun projet pour l'instant." } }
                                    @for m in &on {
                                        @let p = ctx.projects.iter().find(|p| &p.name == m);
                                        div.lk-row {
                                            (state_dot(m))
                                            span { b { (p.map(|p| label(p)).unwrap_or_else(|| m.clone())) } }
                                            span.mono.dim.end.hide-m { @if let Some(p) = p { (docker::lan_aliases(p).join(" · ")) } }
                                            @if ctx.profile.manages(m) {
                                                form.inline method="post" action={"/network/shared/" (n.name) "/leave"} data-confirm=(crate::lan::say(format!("Retirer {} du réseau {} ?", ctx.label(m), n.label()), format!("Remove {} from the network {}?", ctx.label(m), n.label()))) data-confirm-body="Il ne joindra plus les autres projets de ce réseau, ni eux lui." data-tone="neutral" data-confirm-ok="Retirer" {
                                                    input type="hidden" name="project" value=(m);
                                                    button.icon-btn.sm.bare type="submit" title="Retirer" aria-label={"Retirer " (ctx.label(m))} { (icon_c("x", "sm")) }
                                                }
                                            }
                                        }
                                    }
                                }
                                @let add: Vec<&&Project> = link_from.iter().filter(|p| !on.contains(&p.name)).collect();
                                @if !add.is_empty() {
                                    form.row.tight.net-join method="post" action={"/network/shared/" (n.name) "/join"} {
                                        select.sel name="project" aria-label={"Projet à ajouter au réseau " (n.name)} required {
                                            option value="" { "Ajouter un projet…" }
                                            @for p in &add { option value=(p.name) { (label(p)) } }
                                        }
                                        button.btn.sm { "Ajouter" }
                                    }
                                }
                            }
                        }
                    }
                }
                @if builder {
                    form.card-f.net-add method="post" action="/network/shared" {
                        div.row {
                            input name="name" required maxlength="60" placeholder="Base commune" aria-label="Nom du réseau" data-ident="30" value=[q.get("name").filter(|_| q.contains_key("shared"))];
                            input name="description" maxlength="120" placeholder="À quoi il sert (facultatif)" aria-label="Description";
                            button.btn.sm { (icon_c("plus", "sm")) "Créer le réseau" }
                        }
                        p.help { "Majuscules, espaces et accents permis · identifiant : " code data-ident-out { "base-commune" } ". Sur ce réseau, chaque projet répond à son identifiant." }
                    }
                }
            }

            div.card #presets {
                div.card-h { h3 { "Configurations réseau" } span.sub { "des réglages nommés, appliqués à un projet en une fois" } }
                @if presets.is_empty() {
                    div.card-b.muted { "Aucune. Crée une configuration (par exemple « Site public » ou « Interne seulement ») pour régler un projet en un clic." }
                } @else {
                    div.net-list {
                        @for pr in &presets {
                            div.net-item {
                                div.net-h {
                                    span.ic { (icon_c("sliders", "sm")) }
                                    b { (pr.name) }
                                    @if !pr.description.is_empty() { span.muted.ndesc { (pr.description) } }
                                    @if builder {
                                        form.inline.end method="post" action="/network/preset/delete" data-confirm=(crate::lan::say(format!("Supprimer la configuration « {} » ?", pr.name), format!("Delete the configuration \"{}\"?", pr.name))) data-confirm-body="Les projets à qui elle a été appliquée gardent leurs réglages." data-tone="neutral" data-confirm-ok="Supprimer" {
                                            input type="hidden" name="name" value=(pr.name);
                                            button.icon-btn.sm.bare type="submit" title="Supprimer" aria-label={"Supprimer " (pr.name)} { (icon_c("trash", "sm")) }
                                        }
                                    }
                                }
                                div.row.tight.pchips {
                                    @match pr.public { Some(true) => span.pill.public { (icon_c("globe", "sm")) "Public" }, Some(false) => span.pill.private { (icon_c("lock", "sm")) "Privé" }, None => {} }
                                    @match pr.auto_domain { Some(true) => span.tag { "adresse automatique" }, Some(false) => span.tag { "sans adresse automatique" }, None => {} }
                                    @for s in &pr.ports { span.tag.mono { (icon_c("plug", "sm")) " " (s) } }
                                    @for n in &pr.networks { span.tag { (icon_c("network", "sm")) " " (n) } }
                                    @for l in &pr.links { span.tag { "→ " (l) } }
                                    @if pr.public.is_none() && pr.auto_domain.is_none() && pr.ports.is_empty() && pr.networks.is_empty() && pr.links.is_empty() { span.muted { "ne change rien" } }
                                }
                                @if !link_from.is_empty() {
                                    form.row.tight.net-join method="post" action="/network/preset/apply" data-confirm=(crate::lan::say(format!("Appliquer « {} » ?", pr.name), format!("Apply \"{}\"?", pr.name))) data-confirm-body="Les réglages du projet choisi changent tout de suite. Une liaison avec une base peut recréer son conteneur (ses fichiers sont gardés)." data-tone="warn" data-confirm-ok="Appliquer" {
                                        input type="hidden" name="name" value=(pr.name);
                                        select.sel name="project" aria-label={"Projet auquel appliquer " (pr.name)} required {
                                            option value="" { "Appliquer à…" }
                                            @for p in &link_from { option value=(p.name) { (label(p)) } }
                                        }
                                        button.btn.sm { "Appliquer" }
                                    }
                                }
                            }
                        }
                    }
                }
                @if builder {
                    details.card-f.net-add.pnew open[q.contains_key("preset")] {
                        summary { (icon_c("plus", "sm")) "Nouvelle configuration" }
                        form.pform method="post" action="/network/preset" {
                            div.pgrid {
                                label.field { span.lbl { "Nom" } input name="name" required maxlength="40" placeholder="Site public" value=[q.get("name").filter(|_| q.contains_key("preset"))]; }
                                label.field { span.lbl { "Description" } input name="description" maxlength="120" placeholder="facultatif"; }
                                label.field { span.lbl { "Accès au site" }
                                    select.sel name="public" { option value="" { "Ne pas changer" } option value="1" { "Public" } option value="0" { "Privé" } }
                                }
                                label.field { span.lbl { "Adresse automatique" }
                                    select.sel name="auto" { option value="" { "Ne pas changer" } option value="1" { "Activée" } option value="0" { "Désactivée" } }
                                }
                                label.field.pports { span.lbl { "Ports à ouvrir" }
                                    input.mono-input name="ports" maxlength="200" placeholder="3000, 25565/tcp, 19132/udp" value=[q.get("ports").filter(|_| q.contains_key("preset"))];
                                    span.help { "Ajoutés s'ils manquent, les autres ports du projet restent. Un nombre seul = un site web, /tcp ou /udp = un port public." }
                                }
                            }
                            @if !shared.is_empty() {
                                div.field { span.lbl { "Rejoindre les réseaux partagés" }
                                    div.checks-grid { @for n in &shared { label.row.tight { input type="checkbox" name="networks" value=(n.name); span { (n.label()) } } } }
                                }
                            }
                            @if !ctx.projects.is_empty() {
                                div.field { span.lbl { "Lier aux projets" }
                                    div.checks-grid {
                                        @for o in ctx.projects.iter().filter(|o| o.is_database()).chain(ctx.projects.iter().filter(|o| !o.is_database())) {
                                            label.row.tight { input type="checkbox" name="links" value=(o.name); (name_and_id(o.label(), &o.name)) @if o.is_database() { span.dim.hide-m { " · " (o.template) } } }
                                        }
                                    }
                                    label.row.tight style="font-size:12.5px;margin-top:8px" { input type="checkbox" name="env" value="1" checked; span { "Ajouter l'URL de connexion des bases aux variables" } }
                                }
                            }
                            div.row { button.btn.primary.sm { "Enregistrer la configuration" } span.help { "Un nom déjà pris remplace la configuration de ce nom." } }
                        }
                    }
                }
            }
        }

        // ---- How DevHub is reached ----
        div.card.net-reach style="margin-bottom:20px" {
            div.card-h {
                h3 { "Accès au serveur" }
                span.sub { @if st.cfg.ip_mode { "sans nom de domaine : un port de l'IP par site" } @else { "un sous-domaine par projet, en HTTPS" } }
                @if admin { div.end { a.btn.sm.ghost href="/address" { "Adresse et domaine →" } } }
            }
            div.card-b.net-facts {
                div { span.k { "DevHub" } a.mono.link href=(st.cfg.origin) { (st.cfg.origin) } }
                @if st.cfg.ip_mode {
                    div { span.k { "Sites des projets" } span.mono { (scheme) "://" (st.cfg.domain) ":" (st.cfg.port_range.0) "…" } }
                    div { span.k { "Connexion" } span { "mot de passe (les passkeys demandent un domaine)" } }
                } @else {
                    div { span.k { "Sites des projets" } span.mono { (scheme) "://<projet>." (proxy::base_host(&st)) } }
                    div { span.k { "Connexion" } span { "passkey" } }
                }
                div { span.k { "Certificats" } span { "HTTPS automatique (Caddy, Let's Encrypt)" } }
            }
        }

        // ---- Web addresses ----
        div.card style="margin-bottom:20px" {
            div.card-h {
                h3 { "Adresses web" }
                span.sub { "Privé = réservé aux profils DevHub connectés." }
            }
            @if web.is_empty() {
                div.card-b.muted { "Aucune adresse web : aucun projet n'a de port de site web." }
            } @else {
                table.tbl.net-tbl {
                    thead { tr { th { "Projet" } th { "Adresse" } th.hide-m { "Vers" } th { "Accès" } th.num.hide-m { "" } } }
                    tbody {
                        @for w in &web {
                            tr {
                                td { (who(&w.owner)) }
                                td.net-url {
                                    a.mono.link href=(w.url) target="_blank" rel="noopener" { (w.url.split_once("://").map(|x| x.1).unwrap_or(&w.url)) }
                                    @match w.kind { Kind::Domain => { " " span.tag { "domaine perso" } }, Kind::Path => { " " span.tag { "chemin" } }, Kind::Auto => {} }
                                    @if w.kind == Kind::Domain && ctx.profile.manages(&w.project) {
                                        @let h = w.url.split_once("://").map(|x| x.1).unwrap_or(&w.url);
                                        form.inline method="post" action={"/projects/" (w.project) "/domain-remove"} data-confirm={"Retirer " (h) " ?"} data-confirm-body={"Cette adresse ne mènera plus à " (w.project) ". Tu pourras la rajouter plus tard."} data-tone="neutral" data-confirm-ok="Retirer" {
                                            (back) input type="hidden" name="host" value=(h);
                                            button.icon-btn.sm.bare type="submit" title="Retirer" aria-label={"Retirer " (h)} { (icon_c("x", "sm")) }
                                        }
                                    }
                                    div.only-m.mono.dim style="font-size:11.5px;margin-top:2px" { "→ " (w.to) }
                                }
                                td.mono.hide-m { (w.to) }
                                td { (toggle(&w.project, w.public)) }
                                td.num.net-act.hide-m { a.icon-btn.sm.bare href=(w.owner.href) title="Réglages réseau" aria-label={"Réglages réseau de " (ctx.label(&w.owner.project))} { (icon_c("pencil", "sm")) } }
                            }
                        }
                    }
                }
            }
            @if !domain_targets.is_empty() {
                @let bad = q.contains_key("err") && q.contains_key("host");
                form.card-f.net-add method="post" action="/network/domain" {
                    div.row {
                        span class={"dinput" (if bad { " bad" } else { "" })} {
                            @if let Some(apps) = &st.cfg.apps_domain {
                                input name="host" placeholder="app" required pattern="[a-zA-Z0-9-]+" aria-label="Nom du sous-domaine" value=[q.get("host")];
                                span { "." (apps) }
                            } @else {
                                input name="host" placeholder="app.example.com" required aria-label="Nom d'hôte" value=[q.get("host")];
                            }
                        }
                        select.sel name="target" aria-label="Vers" required {
                            @for (v, l) in &domain_targets { option value=(v) selected[q.get("target") == Some(v)] { (l) } }
                        }
                        button.btn.sm { (icon_c("plus", "sm")) "Ajouter le domaine" }
                    }
                    p.help {
                        @if st.cfg.ip_mode { "Un enregistrement A vers " span.mono { (st.cfg.domain) } " ; le certificat HTTPS est créé à la première visite." }
                        @else { "Le certificat HTTPS est créé à la première visite." }
                    }
                }
            }
        }

        // ---- Ports open on the server ----
        div.card style="margin-bottom:20px" {
            div.card-h {
                h3 { "Ports ouverts sur le serveur" }
                span.sub { @if st.cfg.ip_mode { "en plus de 80 et 443 (DevHub)" } @else { "en plus de 80 et 443 (DevHub et les sites)" } }
            }
            @if open.is_empty() && outside_ports.is_empty() {
                div.card-b.muted { "Aucun port ouvert par les projets : tout passe par 80 et 443." }
            } @else {
                table.tbl.net-tbl {
                    thead { tr { th.num { "Port" } th.hide-m { "Type" } th { "Projet" } th.hide-m { "Port de l'app" } th.hide-m { "À donner" } th { "Accès" } th.num { "" } } }
                    tbody {
                        @for o in &open {
                            tr {
                                td.num.mono { b { (o.port) } div.only-m.dim style="font-size:11px" { (o.proto) } }
                                td.hide-m { (o.proto) }
                                td { (who(&o.owner)) }
                                td.mono.hide-m { (o.app) }
                                td.mono.hide-m { (o.address) }
                                td { @if o.proto == "HTTPS" { (toggle(&o.project, o.public)) } @else { span.pill.public { (icon_c("globe", "sm")) "Ouvert à tous" } } }
                                td.num.net-act {
                                    @if ctx.profile.manages(&o.project) {
                                        form.inline method="post" action={"/projects/" (o.project) "/port-remove"} data-confirm={"Fermer le port " (o.port) " ?"} data-confirm-body={"Il est retiré des ports de " (o.project) " : son adresse ne répondra plus. Le conteneur est recréé, les fichiers sont gardés."} data-tone="warn" data-confirm-ok="Fermer le port" {
                                            (back) input type="hidden" name="spec" value=(o.spec);
                                            button.icon-btn.sm.bare type="submit" title="Fermer le port" aria-label={"Fermer le port " (o.port)} { (icon_c("x", "sm")) }
                                        }
                                    }
                                }
                            }
                        }
                        @for (o, h, c, pr) in &outside_ports {
                            tr {
                                td.num.mono { b { (h) } div.only-m.dim style="font-size:11px" { (pr) } }
                                td.hide-m { (pr) }
                                td { a.cell-p href={"/containers/" (o.name)} { span { b { (o.name) } span.mono { "hors DevHub" } } } }
                                td.mono.hide-m { (c) }
                                td.mono.hide-m { (proxy::public_host(&st)) ":" (h) }
                                td { span.pill.public { (icon_c("globe", "sm")) "Ouvert à tous" } }
                                td.num.net-act { a.icon-btn.sm.bare href={"/containers/" (o.name)} title="Ouvrir" aria-label={"Ouvrir " (o.name)} { (icon_c("arrow-right", "sm")) } }
                            }
                        }
                    }
                }
                div.card-f.help { "Un port TCP ou UDP est ouvert à tout Internet, sans connexion à DevHub : c'est l'application qui gère l'accès." }
            }
        }

        div.split.wide.net-split {
            // ---- Private networks ----
            div.card {
                div.card-h { h3 { "Réseaux privés" } span.sub { "qui joint qui, par son nom" } }
                @if nets.is_empty() {
                    div.card-b.muted { "Aucun réseau partagé : chaque projet est seul sur son réseau. Lie un projet (une base de données…) dans son onglet Réseau pour qu'un autre le joigne par son nom." }
                } @else {
                    div.net-list {
                        @for n in &nets {
                            div.net-item {
                                div.net-h {
                                    span.ic { (icon_c(match n.kind { NetKind::Stack => "layers", NetKind::Project => "link", NetKind::Outside | NetKind::Shared => "network" }, "sm")) }
                                    @match (&n.owner, docker::lan_name(&n.name)) {
                                        (Some(o), _) => { a.link href=(o.href) { b { (ctx.label(&o.project)) } } },
                                        (None, Some(l)) => { a.link href="#shared" { b { (shared.iter().find(|s| s.name == l).map(|s| s.label()).unwrap_or(l)) } } },
                                        (None, None) => { b.mono { (n.name) } },
                                    }
                                    span.tag { @match n.kind { NetKind::Stack => "projet", NetKind::Project => "liaisons", NetKind::Outside => "hors DevHub", NetKind::Shared => "partagé" } }
                                    span.mono.dim.end.hide-m { @if n.owner.is_some() || n.kind == NetKind::Shared { (n.name) } @if let Some(s) = &n.subnet { " · " (s) } }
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
                                                @if m.joins { (if crate::i18n::en() { "reaches " } else { "joint " }) (n.owner.as_ref().map(|o| ctx.label(&o.project)).unwrap_or("")) }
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

            // ---- Links ----
            div.card {
                div.card-h { h3 { "Projets liés" } span.sub { "adresse donnée à chaque projet" } }
                div.card-b {
                    @if links.is_empty() {
                        p.muted style="margin:0" { "Aucun. Lie une base de données ou un autre projet pour qu'un projet le joigne par son nom." }
                    } @else {
                        div.lk-list {
                            @for l in &links {
                                div.lk-row {
                                    span.ic { (icon_c("link", "sm")) }
                                    a href=(owner(l.from).href) { (l.from.label()) }
                                    span.muted { "→" }
                                    a.mono href={"/projects/" (l.to) "/network"} { (l.to) }
                                    span.mono.dim.end { @if let Some(a) = &l.address { (a) } @if let Some(v) = l.var { " · " (v) } }
                                    @if ctx.profile.manages(&l.from.name) {
                                        form.inline method="post" action={"/projects/" (l.from.name) "/unlink"} data-confirm={"Délier " (l.to) " ?"} data-confirm-body={(l.from.name) " ne joindra plus " (l.to) ". Ses variables restent telles quelles."} data-tone="neutral" data-confirm-ok="Délier" {
                                            (back) input type="hidden" name="target" value=(l.to);
                                            button.icon-btn.sm.bare type="submit" title="Délier" aria-label={"Délier " (l.to)} { (icon_c("x", "sm")) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                @if !link_from.is_empty() && ctx.projects.len() > 1 {
                    form.card-f.net-add method="post" action="/network/link" {
                        div.row {
                            select.sel name="from" aria-label="Projet qui joint" required {
                                @for p in &link_from { option value=(p.name) { (p.label()) } }
                            }
                            span.muted { "joint" }
                            select.sel name="target" aria-label="Projet à lier" required {
                                option value="" { "Lier un projet…" }
                                @for o in ctx.projects.iter().filter(|o| o.is_database()).chain(ctx.projects.iter().filter(|o| !o.is_database())) {
                                    option value=(o.name) { (o.name) @if o.is_database() { " · " (o.template) } }
                                }
                            }
                            button.btn.sm { "Lier" }
                        }
                        label.row.tight style="font-size:12.5px;margin-top:8px" { input type="checkbox" name="env" value="1" checked; span { "Ajouter son URL de connexion aux variables (bases de données)" } }
                    }
                }
            }
        }

        @if !other_nets.is_empty() {
            details.card.net-others style="margin-top:20px" {
                summary.card-h { h3 { "Autres réseaux Docker" } span.sub { (other_nets.len()) " sur le serveur, hors DevHub" } span.end { (icon_c("chevron-down", "sm")) } }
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
        }
    };
    Ok(render(&ctx, Shell { title: "Réseau", nav: Nav::Network, crumbs: vec![("DevHub".into(), Some("/".into())), ("Réseau".into(), None)], actions: html! {} }, body))
}

/// "Ajouter le domaine": a custom domain for one web port of a container the profile manages.
pub async fn add_domain(State(st): State<AppState>, jar: CookieJar, axum::Form(f): axum::Form<HashMap<String, String>>) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or("").trim();
    let host = field("host").to_string();
    let back = |e: &str| {
        let q = url::form_urlencoded::Serializer::new(String::new()).append_pair("err", e).append_pair("host", &host).append_pair("target", field("target")).finish();
        axum::response::Redirect::to(&format!("/network?{q}"))
    };
    let Some((project, port)) = field("target").rsplit_once(':').and_then(|(p, n)| Some((p.to_string(), n.parse::<u16>().ok()?))) else {
        return Ok(back("Choisis le port web vers lequel le domaine mène."));
    };
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    match crate::ops::apply(&st, &project, crate::ops::Change::AddDomain { host: host.clone(), port: Some(port) }, &who.actor()).await {
        Ok(()) => Ok(axum::response::Redirect::to(&crate::with_param(HERE_PATH, "ok", "Sous-domaine ajouté."))),
        Err(e) => Ok(back(&e)),
    }
}

/// "Lier": `from` reaches `target` by its name on its private network (the Réseau tab's
/// « Lier un projet »): "manage" on `from`, and `target` must be one the profile sees.
pub async fn link(State(st): State<AppState>, jar: CookieJar, axum::Form(f): axum::Form<HashMap<String, String>>) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or("").trim().to_string();
    let (from, target) = (field("from"), field("target"));
    let who = crate::auth::require_project(&st, &jar, &from, crate::auth::Need::Manage)?;
    let fail = |e: &str| axum::response::Redirect::to(&crate::with_param(HERE_PATH, "err", e));
    if !who.sees(&target) {
        return Ok(fail("projet introuvable"));
    }
    if target == from {
        return Ok(fail("Un projet ne se lie pas à lui-même."));
    }
    match crate::ops::apply(&st, &from, crate::ops::Change::Link { target, env: field("env") == "1" }, &who.actor()).await {
        Ok(()) => Ok(axum::response::Redirect::to(HERE_PATH)),
        Err(e) => Ok(fail(&e)),
    }
}

const HERE_PATH: &str = "/network";

type Fields = axum::Form<Vec<(String, String)>>;

fn one<'a>(f: &'a [(String, String)], k: &str) -> &'a str {
    f.iter().find(|(a, _)| a == k).map(|(_, v)| v.trim()).unwrap_or("")
}

fn many(f: &[(String, String)], k: &str) -> Vec<String> {
    f.iter().filter(|(a, v)| a == k && !v.trim().is_empty()).map(|(_, v)| v.trim().to_string()).collect()
}

/// Back to the page, at `anchor`, with a message.
fn back(anchor: &str, r: Result<String, String>, keep: &[(&str, &str)]) -> axum::response::Redirect {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    match &r {
        Ok(m) => q.append_pair("ok", m),
        Err(e) => q.append_pair("err", e),
    };
    if r.is_err() {
        for (k, v) in keep {
            q.append_pair(k, v);
        }
    }
    axum::response::Redirect::to(&format!("{HERE_PATH}?{}#{anchor}", q.finish()))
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
pub async fn shared_create(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let who = require_builder(&st, &jar)?;
    let name = one(&f, "name").to_string();
    let r = crate::lan::create(&st, &name, one(&f, "description"), &who.actor()).await.map(|n| crate::lan::say(format!("Réseau {} créé.", n.label()), format!("Network {} created.", n.label())));
    Ok(back("shared", r, &[("shared", "1"), ("name", &name)]))
}

/// "Supprimer": an administrator, or a profile that manages every project on the network.
pub async fn shared_delete(State(st): State<AppState>, jar: CookieJar, Path(name): Path<String>) -> Done {
    let who = require_builder(&st, &jar)?;
    let on = crate::lan::members(&db::list_projects(&st.db.lock().unwrap()).unwrap_or_default(), &name);
    if !crate::lan::may_delete(&who, &on) {
        return Ok(back("shared", Err(crate::lan::say(format!("Le réseau {name} porte des projets que tu ne gères pas : un admin peut le supprimer."), format!("The network {name} holds projects you don't manage: an administrator can delete it."))), &[]));
    }
    let r = crate::lan::delete(&st, &name, &who.actor()).await.map(|_| crate::lan::say(format!("Réseau {name} supprimé."), format!("Network {name} deleted.")));
    Ok(back("shared", r, &[]))
}

/// "Ajouter" a project to a shared network: "manage" on the project.
pub async fn shared_join(State(st): State<AppState>, jar: CookieJar, Path(name): Path<String>, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let r = crate::lan::join(&st, &name, &project, &who.actor()).await.map(|_| crate::lan::say(format!("{project} a rejoint le réseau {name}."), format!("{project} joined the network {name}.")));
    Ok(back("shared", r, &[]))
}

pub async fn shared_leave(State(st): State<AppState>, jar: CookieJar, Path(name): Path<String>, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let r = crate::lan::leave(&st, &name, &project, &who.actor()).await.map(|_| crate::lan::say(format!("{project} a quitté le réseau {name}."), format!("{project} left the network {name}.")));
    Ok(back("shared", r, &[]))
}

/// "Enregistrer la configuration": administrators and profiles that manage projects. The
/// same name replaces it. Its links name only projects the profile sees.
pub async fn preset_save(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let who = require_builder(&st, &jar)?;
    let tri = |k: &str| match one(&f, k) { "1" => Some(true), "0" => Some(false), _ => None };
    let typed_ports = one(&f, "ports").to_string();
    let keep = |name: &str| -> Vec<(&'static str, String)> { vec![("preset", "1".into()), ("name", name.to_string()), ("ports", typed_ports.clone())] };
    let ports = match crate::lan::port_specs(&typed_ports) {
        Ok(v) => v,
        Err(e) => {
            let k = keep(one(&f, "name"));
            return Ok(back("presets", Err(e), &k.iter().map(|(a, b)| (*a, b.as_str())).collect::<Vec<_>>()));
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
    let unseen = preset.links.iter().find(|t| !who.sees(t)).map(|t| crate::lan::say(format!("projet introuvable : {t}"), format!("project not found: {t}")));
    let r = crate::lan::valid_preset_name(&preset.name).and_then(|_| unseen.map_or(Ok(()), Err)).and_then(|_| {
        let c = st.db.lock().unwrap();
        db::save_net_preset(&c, &preset).map_err(|e| format!("{e:#}"))?;
        db::audit(&c, &who.actor(), "network.preset-save", &preset.name);
        Ok(crate::lan::say(format!("Configuration « {} » enregistrée.", preset.name), format!("Configuration \"{}\" saved.", preset.name)))
    });
    let k = keep(&preset.name);
    Ok(back("presets", r, &k.iter().map(|(a, b)| (*a, b.as_str())).collect::<Vec<_>>()))
}

pub async fn preset_delete(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let who = require_builder(&st, &jar)?;
    let name = one(&f, "name").to_string();
    let c = st.db.lock().unwrap();
    let r = db::remove_net_preset(&c, &name).map_err(|e| format!("{e:#}")).map(|_| {
        db::audit(&c, &who.actor(), "network.preset-delete", &name);
        crate::lan::say(format!("Configuration « {name} » supprimée."), format!("Configuration \"{name}\" deleted."))
    });
    Ok(back("presets", r, &[]))
}

/// "Appliquer" a configuration to a project: "manage" on the project.
pub async fn preset_apply(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let Some(preset) = db::net_preset(&st.db.lock().unwrap(), one(&f, "name")) else {
        return Ok(back("presets", Err("configuration introuvable".into()), &[]));
    };
    // Linking reaches the target's ports: only projects this profile sees.
    if let Some(t) = preset.links.iter().find(|t| !who.sees(t)) {
        return Ok(back("presets", Err(crate::lan::say(format!("projet introuvable : {t}"), format!("project not found: {t}"))), &[]));
    }
    let r = crate::lan::apply(&st, &preset, &project, &who.actor()).await.map(|n| match n {
        0 => crate::lan::say(format!("{project} avait déjà ces réglages."), format!("{project} already had these settings.")),
        _ => crate::lan::say(format!("« {} » appliquée à {project}.", preset.name), format!("\"{}\" applied to {project}.", preset.name)),
    });
    Ok(back("presets", r, &[]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::tests::{row, state};
    use crate::db::PortMap;

    fn web(port: u16, host: u16) -> PortMap {
        PortMap { container: port, host, tcp: false, udp: false }
    }

    fn stack(name: &str) -> db::Stack {
        db::Stack { name: name.into(), ..Default::default() }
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
        let domains = HashMap::from([("off".to_string(), vec![("app.example.com".to_string(), 5000)])]);
        let routes = HashMap::from([("shop".to_string(), vec![db::Route { stack: "shop".into(), path: "/api".into(), project: "shop-api".into(), port: 8000, strip: true }])]);
        let rows = web_rows(&st, &projects, &[stack("shop")], &domains, &routes);
        let find = |u: &str| rows.iter().find(|w| w.url == u).unwrap_or_else(|| panic!("{u} in {:?}", rows.iter().map(|w| &w.url).collect::<Vec<_>>()));
        // Without a domain, the IP's port of each web port.
        let a = find("https://203.0.113.1:20000");
        assert!(a.public && a.to == "3000" && a.kind == Kind::Auto && a.owner.container.is_none());
        assert_eq!(find("https://203.0.113.1:20001").to, "8080");
        // The project's address is its entry container's (a front first): listed once, under the project.
        let e = find("https://203.0.113.1:20002");
        assert!(e.owner.project == "shop" && e.owner.container.is_none() && e.to == "front:80");
        let p = find("https://203.0.113.1:20002/api");
        assert!(p.kind == Kind::Path && p.to == "api:8000" && p.owner.href == "/stacks/shop/network");
        let c = find("https://203.0.113.1:20003");
        assert_eq!(c.owner.container.as_deref(), Some("api"));
        let d = find("https://app.example.com");
        assert!(d.kind == Kind::Domain && d.to == "5000" && !d.public);
        // Automatic address off: only its domain.
        assert!(!rows.iter().any(|w| w.owner.project == "off" && w.kind == Kind::Auto));
        let urls: Vec<&String> = rows.iter().map(|w| &w.url).collect();
        assert_eq!(urls.len(), urls.iter().collect::<HashSet<_>>().len(), "each address once");
    }

    #[test]
    fn ports_open_on_the_server() {
        let st = state(":memory:");
        let mut mc = row("mc");
        mc.ports = vec![PortMap { container: 25565, host: 25565, tcp: true, udp: false }, PortMap { container: 19132, host: 19132, tcp: false, udp: true }];
        let mut site = row("site");
        site.ports = vec![web(3000, 20000)];
        site.auto_domain = true;
        let open = open_ports(&st, &[mc, site]);
        let ports: Vec<(u16, &str)> = open.iter().map(|o| (o.port, o.proto)).collect();
        assert_eq!(ports, vec![(19132, "UDP"), (20000, "HTTPS"), (25565, "TCP")]);
        assert!(open[0].public && !open[1].public, "a site is private unless made public");
        assert_eq!(open[2].address, "203.0.113.1", "Minecraft's default port is implied");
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
        taken.networks = vec![db::ExtraNet { network: "legacy_default".into(), aliases: vec!["web".into()] }];
        let projects = vec![app, pg, lone, front, db_, taken];
        let (nets, alone) = plan_networks(&projects, &[stack("shop")]);
        // app, lone and legacy are alone on their own network; pg is joined by app.
        assert_eq!(alone, 3);
        let shop = nets.iter().find(|n| n.kind == NetKind::Stack).unwrap();
        assert_eq!(shop.name, docker::stack_network("shop"));
        assert_eq!(shop.members.iter().map(|m| m.names[0].as_str()).collect::<Vec<_>>(), vec!["front", "db"]);
        let pgn = nets.iter().find(|n| n.kind == NetKind::Project).unwrap();
        assert_eq!(pgn.name, docker::network_name("pg"));
        assert!(!pgn.members[0].joins && pgn.members[1].joins && pgn.members[1].project.as_deref() == Some("app"));
        let out = nets.iter().find(|n| n.kind == NetKind::Outside).unwrap();
        assert_eq!((out.name.as_str(), out.members[0].names.clone()), ("legacy_default", vec!["web".to_string()]));

        let l = links(&projects);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].address.as_deref(), l[0].var), (Some("pg:5432"), Some("DATABASE_URL")));
    }

    #[test]
    fn docker_view_added_for_admins_only() {
        let (nets, _) = plan_networks(&[{ let mut a = row("a"); a.links = vec!["b".into()]; a }, row("b")], &[]);
        let live = || Some((Some("172.20.0.0/16".to_string()), vec![(docker::container_name("b"), Some("172.20.0.2".to_string())), ("stranger".to_string(), None), ("devhub".to_string(), None)]));
        let mut n = nets[0].clone();
        merge(&mut n, live(), true, Some("devhub"));
        assert_eq!(n.subnet.as_deref(), Some("172.20.0.0/16"));
        assert_eq!(n.members[0].ip.as_deref(), Some("172.20.0.2"));
        assert_eq!(n.members[1].ip, None, "a stopped member has no address");
        assert_eq!(n.members.iter().filter(|m| m.project.is_none()).map(|m| m.container.as_str()).collect::<Vec<_>>(), vec!["stranger"]);
        let mut n = nets[0].clone();
        merge(&mut n, live(), false, Some("devhub"));
        assert!(n.members.iter().all(|m| m.project.is_some()), "only an admin sees containers made outside DevHub");
    }

    fn signed_in(st: &AppState, profile: i64) -> CookieJar {
        db::create_session(&st.db.lock().unwrap(), &format!("tok{profile}"), 3600, None, Some(profile)).unwrap();
        CookieJar::new().add(axum_extra::extract::cookie::Cookie::new(crate::auth::COOKIE, format!("tok{profile}")))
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
            db::save_project(&c, &{ let mut pg = row("pg"); pg.template = "postgres".into(); pg }).unwrap();
            db::add_domain(&c, "app.example.com", "site", 3000).unwrap();
        }
        let owner = page(State(st.clone()), signed_in(&st, 1), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        for form in [r#"action="/projects/site/public""#, r#"action="/projects/site/domain-remove""#, r#"action="/projects/site/port-remove""#, r#"action="/projects/site/unlink""#, r#"action="/network/domain""#, r#"action="/network/link""#] {
            assert!(owner.contains(form), "{form}");
        }
        assert!(owner.contains(r#"<option value="site:3000">site :3000</option>"#));
        // A profile that only sees the project: no form, the access shown as it is.
        let viewer = db::save_profile(&st.db.lock().unwrap(), &db::Profile { id: 0, name: "Lecteur".into(), projects: vec!["site".into()], ..Default::default() }).unwrap();
        let read = page(State(st.clone()), signed_in(&st, viewer), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(read.contains("app.example.com"), "it sees the project's addresses");
        assert!(!read.contains(r#"action="/projects/site/"#), "no action on a project it doesn't manage");
        assert!(!read.contains("/network/domain") && !read.contains("/network/link"));
    }

    #[tokio::test]
    async fn link_form_checks() {
        let st = state(":memory:");
        db::save_project(&st.db.lock().unwrap(), &row("app")).unwrap();
        let jar = signed_in(&st, 1);
        let form = |from: &str, target: &str| axum::Form(HashMap::from([("from".to_string(), from.to_string()), ("target".to_string(), target.to_string())]));
        let to = |r: axum::response::Redirect| r.into_response().headers()[axum::http::header::LOCATION].to_str().unwrap().to_string();
        let r = link(State(st.clone()), jar.clone(), form("app", "app")).await.map_err(|_| "denied").unwrap();
        assert!(to(r).starts_with("/network?err="));
        let r = link(State(st.clone()), jar.clone(), form("app", "nothing")).await.map_err(|_| "denied").unwrap();
        assert!(to(r).starts_with("/network?err=projet+introuvable"), "a project that doesn't exist");
        let bad = axum::Form(HashMap::from([("host".to_string(), "x.example.com".to_string()), ("target".to_string(), "app".to_string())]));
        let r = add_domain(State(st.clone()), jar.clone(), bad).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("host=x.example.com"), "the typed name is kept");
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
        assert_eq!(z.iter().map(|z| z.owner.project.as_str()).collect::<Vec<_>>(), vec!["site", "shop", "pg"]);
        assert_eq!((z[1].network.as_str(), z[1].nodes.len()), (docker::stack_network("shop").as_str(), 2));
        {
            let c = st.db.lock().unwrap();
            db::create_session(&c, "t", 3600, None, Some(1)).unwrap();
            db::save_stack(&c, &stack("shop")).unwrap();
        }
        let jar = CookieJar::new().add(axum_extra::extract::cookie::Cookie::new(crate::auth::COOKIE, "t"));
        let ctx = super::super::ctx(&st, &jar).map_err(|_| "denied").unwrap();
        let html = diagram(&ctx, &projects, Some("site")).into_string();
        // Links between projects and the wiring inside a project, for the highlight.
        assert!(html.contains(r#"data-name="site" data-to="pg""#), "{html}");
        assert!(html.contains(r#"data-name="shop-front" data-to="shop-api""#), "{html}");
        assert!(html.contains("site public") && html.contains("site privé"));
        assert!(html.contains(r#"class="node sel me""#), "the page's own container stands out");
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
            db::add_shared_network(&c, &db::SharedNet { name: "front".into(), description: "les sites".into(), created_at: 1, title: String::new() }).unwrap();
        }
        let form = |v: &[(&str, &str)]| axum::Form(v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
        let to = |r: axum::response::Redirect| r.into_response().headers()[axum::http::header::LOCATION].to_str().unwrap().to_string();
        // A name is required.
        let r = preset_save(State(st.clone()), jar.clone(), form(&[("name", ""), ("public", "1")])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("err="));
        let r = preset_save(State(st.clone()), jar.clone(), form(&[("name", "Site public"), ("public", "1"), ("auto", ""), ("networks", "front")])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("ok="));
        let saved = db::net_preset(&st.db.lock().unwrap(), "Site public").unwrap();
        assert_eq!((saved.public, saved.auto_domain, saved.networks.clone()), (Some(true), None, vec!["front".to_string()]));
        // Shown with what it sets, and offered for the projects.
        let html = page(State(st.clone()), jar.clone(), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(html.contains("Site public") && html.contains(r#"action="/network/preset/apply""#) && html.contains(r#"action="/network/shared/front/join""#));
        assert!(html.contains("les sites"), "the network's description");
        // Applied: the project is public and on the shared network (its container doesn't exist yet).
        let r = preset_apply(State(st.clone()), jar.clone(), form(&[("name", "Site public"), ("project", "site")])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("ok="), "applied");
        let p = db::get_project(&st.db.lock().unwrap(), "site").unwrap().unwrap();
        assert!(p.public);
        assert_eq!(p.networks.iter().map(|x| x.network.as_str()).collect::<Vec<_>>(), vec![docker::lan_network("front").as_str()]);
        let html = page(State(st.clone()), jar.clone(), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(html.contains(r#"action="/network/shared/front/leave""#), "listed as a member");
    }

    #[tokio::test]
    async fn made_by_who_manages_projects() {
        let st = state(":memory:");
        let (maker, viewer) = {
            let c = st.db.lock().unwrap();
            for n in ["site", "api", "pg"] {
                db::save_project(&c, &row(n)).unwrap();
            }
            let maker = db::save_profile(&c, &db::Profile { id: 0, name: "Dev".into(), projects: vec!["site".into(), "api".into()], can_manage: true, ..Default::default() }).unwrap();
            let viewer = db::save_profile(&c, &db::Profile { id: 0, name: "Lecteur".into(), projects: vec!["site".into()], ..Default::default() }).unwrap();
            (maker, viewer)
        };
        let form = |v: &[(&str, &str)]| axum::Form(v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
        let to = |r: axum::response::Redirect| r.into_response().headers()[axum::http::header::LOCATION].to_str().unwrap().to_string();
        let jar = signed_in(&st, maker);
        // A profile that manages projects: the forms are there, and it makes a configuration with ports.
        let html = page(State(st.clone()), jar.clone(), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(html.contains(r#"action="/network/shared""#) && html.contains(r#"action="/network/preset""#) && html.contains(r#"name="ports""#));
        let r = preset_save(State(st.clone()), jar.clone(), form(&[("name", "Jeu"), ("ports", "25565/tcp 8080")])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("ok="));
        assert_eq!(db::net_preset(&st.db.lock().unwrap(), "Jeu").unwrap().ports, vec!["25565/tcp".to_string(), "8080".to_string()]);
        let r = preset_save(State(st.clone()), jar.clone(), form(&[("name", "Faux"), ("ports", "80/xyz")])).await.map_err(|_| "denied").unwrap();
        let back = to(r);
        assert!(back.contains("err=") && back.contains("ports=80%2Fxyz"), "the typed ports are kept: {back}");
        // A link to a project it doesn't see is refused.
        let r = preset_save(State(st.clone()), jar.clone(), form(&[("name", "Base"), ("links", "pg")])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("err=projet+introuvable"));
        assert!(db::net_preset(&st.db.lock().unwrap(), "Base").is_none());
        // Shown with its ports.
        let html = page(State(st.clone()), jar.clone(), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(html.contains("25565/tcp"));
        // It creates a network; deletes it while only its projects are on it, not once another is.
        for (net, members) in [("mine", vec!["site", "api"]), ("ours", vec!["site", "pg"])] {
            // Allowed (the Docker network itself isn't made in tests: the row is added below).
            assert!(shared_create(State(st.clone()), jar.clone(), form(&[("name", net)])).await.is_ok(), "{net}");
            let _ = db::add_shared_network(&st.db.lock().unwrap(), &db::SharedNet { name: net.into(), description: String::new(), created_at: 1, title: String::new() });
            for m in members {
                let mut p = db::get_project(&st.db.lock().unwrap(), m).unwrap().unwrap();
                p.networks.push(db::ExtraNet { network: docker::lan_network(net), aliases: vec![m.into()] });
                db::save_project(&st.db.lock().unwrap(), &p).unwrap();
            }
        }
        let html = page(State(st.clone()), jar.clone(), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(html.contains(r#"action="/network/shared/mine/delete""#) && !html.contains(r#"action="/network/shared/ours/delete""#));
        let r = shared_delete(State(st.clone()), jar.clone(), Path("ours".into())).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("err="));
        assert_eq!(db::shared_networks(&st.db.lock().unwrap()).len(), 2, "kept");
        // A profile that only sees projects makes nothing.
        let read = signed_in(&st, viewer);
        let html = page(State(st.clone()), read.clone(), Query(HashMap::new())).await.map_err(|_| "denied").unwrap().into_string();
        assert!(!html.contains(r#"action="/network/shared""#) && !html.contains(r#"action="/network/preset""#) && !html.contains("/delete"));
        assert!(shared_create(State(st.clone()), read.clone(), form(&[("name", "x")])).await.is_err());
        assert!(preset_save(State(st.clone()), read.clone(), form(&[("name", "x")])).await.is_err());
        assert!(preset_delete(State(st.clone()), read, form(&[("name", "Jeu")])).await.is_err());
    }
}
