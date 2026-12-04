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
    format!("{public} publique{} · {private} privée{}", s(public), s(private))
}

/// The page's four parts, one tab each (`?tab=`): a short screen per question instead of one
/// long page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Part {
    /// The summary and the diagram.
    Overview,
    /// What visitors reach: web addresses and the ports open on the server.
    Internet,
    /// Links, shared networks, and each project's private network.
    Between,
    /// Named network configurations.
    Presets,
}

impl Part {
    fn of(q: &HashMap<String, String>) -> Part {
        match q.get("tab").map(String::as_str) {
            Some("internet") => Part::Internet,
            Some("between") => Part::Between,
            Some("presets") => Part::Presets,
            _ => Part::Overview,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Part::Overview => "",
            Part::Internet => "internet",
            Part::Between => "between",
            Part::Presets => "presets",
        }
    }
}

/// The page's address for a part, limited to one project (`?project=`) or not.
pub(crate) fn here(part: Part, only: Option<&str>) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    if part != Part::Overview {
        q.append_pair("tab", part.key());
    }
    if let Some(p) = only {
        q.append_pair("project", p);
    }
    let q = q.finish();
    if q.is_empty() { HERE_PATH.to_string() } else { format!("{HERE_PATH}?{q}") }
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
fn preset_lines(pr: &db::NetPreset, shared: &[db::SharedNet], label: &dyn Fn(&str) -> String) -> Vec<(&'static str, String)> {
    let say = crate::lan::say;
    let mut v = Vec::new();
    match pr.public {
        Some(true) => v.push(("globe", say("Accès public".into(), "Public access".into()))),
        Some(false) => v.push(("lock", say("Accès privé".into(), "Private access".into()))),
        None => {}
    }
    match pr.auto_domain {
        Some(true) => v.push(("link", say("Adresse automatique".into(), "Automatic address".into()))),
        Some(false) => v.push(("link", say("Sans adresse automatique".into(), "No automatic address".into()))),
        None => {}
    }
    if !pr.ports.is_empty() {
        let p = pr.ports.join(", ");
        v.push(("plug", say(format!("Ouvre {p}"), format!("Opens {p}"))));
    }
    if !pr.networks.is_empty() {
        let n = pr.networks.iter().map(|n| shared.iter().find(|s| &s.name == n).map(|s| s.label().to_string()).unwrap_or_else(|| n.clone())).collect::<Vec<_>>().join(", ");
        v.push(("network", say(format!("Rejoint {n}"), format!("Joins {n}"))));
    }
    if !pr.links.is_empty() {
        let l = pr.links.iter().map(|l| label(l)).collect::<Vec<_>>().join(", ");
        v.push(("link", say(format!("Lié à {l}"), format!("Linked to {l}"))));
    }
    v
}

pub async fn page(State(st): State<AppState>, jar: CookieJar, Query(q): Query<HashMap<String, String>>) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let admin = ctx.profile.admin;
    let builder = crate::lan::builds(&ctx.profile);
    let part = Part::of(&q);
    let en = crate::i18n::en();
    let say = crate::lan::say;
    // The filter: each project once (of one container or of several), and the one chosen.
    let mut owners: Vec<String> = Vec::new();
    for p in &ctx.projects {
        let o = owner(p).project;
        if !owners.contains(&o) {
            owners.push(o);
        }
    }
    let only: Option<String> = q.get("project").filter(|n| owners.contains(n)).cloned();
    let mine = |p: &Project| only.as_deref().map_or(true, |n| owner(p).project == n);
    let shown: Vec<&Project> = ctx.projects.iter().filter(|p| mine(p)).collect();
    let is_shown = |name: &str| shown.iter().any(|p| p.name == name);
    let url = |p: Part| here(p, only.as_deref());

    // Deleting a shared network counts the projects this profile doesn't see too.
    let everyone = if builder && !admin { db::list_projects(&st.db.lock().unwrap()).unwrap_or_default() } else { Vec::new() };
    let (domains, routes) = {
        let c = st.db.lock().unwrap();
        let domains: HashMap<String, Vec<(String, u16)>> = ctx.projects.iter().map(|p| (p.name.clone(), db::domains_of(&c, &p.name))).collect();
        let routes: HashMap<String, Vec<db::Route>> = ctx.stacks.iter().map(|s| (s.name.clone(), db::routes_of(&c, &s.name))).collect();
        (domains, routes)
    };
    let mut web = web_rows(&st, &ctx.projects, &ctx.stacks, &domains, &routes);
    let mut open = open_ports(&st, &ctx.projects);
    if let Some(n) = &only {
        web.retain(|w| &w.owner.project == n);
        open.retain(|o| &o.owner.project == n);
    }
    let mut nets = plan_networks(&ctx.projects, &ctx.stacks).0;
    if let Some(n) = &only {
        nets.retain(|x| x.owner.as_ref().is_some_and(|o| &o.project == n) || x.members.iter().any(|m| m.project.as_deref().is_some_and(|p| is_shown(p))));
    }
    // Docker's own view (addresses, subnets) is only shown under « Entre projets ».
    if part == Part::Between {
        let live = futures_util::future::join_all(nets.iter().map(|n| inspect(&st.docker, &n.name))).await;
        for (n, l) in nets.iter_mut().zip(live) {
            merge(n, l, admin, st.cfg.self_container.as_deref());
        }
    }
    let links: Vec<Link> = links(&ctx.projects).into_iter().filter(|l| only.is_none() || mine(l.from) || is_shown(l.to)).collect();
    // Alone: on no network but its own, reaching nobody and reached by nobody.
    let alone = shown.iter().filter(|p| p.stack.is_none() && p.links.is_empty() && p.networks.is_empty() && !ctx.projects.iter().any(|o| o.links.contains(&p.name))).count();
    // Containers made outside DevHub: their published ports are open on the server too.
    let others = if admin && only.is_none() { docker::others(&st.docker, &ctx.names(), st.cfg.self_container.as_deref()).await } else { Vec::new() };
    let outside_ports: Vec<(&docker::Other, u16, u16, String)> = others.iter().flat_map(|o| o.ports.iter().map(move |(h, c, pr)| (o, *h, *c, pr.to_uppercase()))).collect();
    // The other Docker networks of the server, for an admin.
    let known: HashSet<&str> = nets.iter().map(|n| n.name.as_str()).collect();
    let other_nets: Vec<(String, String, Vec<String>)> = if admin && only.is_none() && part == Part::Between {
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
    // Forms come back to the part and the filter they were sent from.
    let back = html! { input type="hidden" name="back" value=(url(part)); };
    // Public / Privé as a button for a profile that manages the container (the project's tab does the same).
    let toggle = |project: &str, public: bool| html! {
        @if ctx.profile.manages(project) {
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
    let domain_targets: Vec<(String, String)> = shown
        .iter()
        .filter(|p| ctx.profile.manages(&p.name))
        .flat_map(|p| {
            let o = owner(p);
            let name = ctx.label(&o.project).to_string();
            p.http_ports().map(move |m| (format!("{}:{}", p.name, m.container), format!("{}{} :{}", name, o.container.as_ref().map(|c| format!(" / {c}")).unwrap_or_default(), m.container)))
        })
        .collect();
    let link_from: Vec<&Project> = ctx.projects.iter().filter(|p| ctx.profile.manages(&p.name)).collect();
    let (mut shared, presets) = {
        let c = st.db.lock().unwrap();
        (db::shared_networks(&c), db::net_presets(&c))
    };
    let all_shared = shared.clone();
    if only.is_some() {
        shared.retain(|n| crate::lan::members(&ctx.projects, &n.name).iter().any(|m| is_shown(m)));
    }
    let label = |p: &Project| { let o = owner(p); match o.container { Some(c) => format!("{} / {c}", ctx.label(&o.project)), None => ctx.label(&o.project).to_string() } };
    let label_of = |name: &str| ctx.projects.iter().find(|p| p.name == name).map(|p| label(p)).unwrap_or_else(|| name.to_string());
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
    // Direct ports: open to everyone, whatever DevHub's sign-in.
    let direct = open.iter().filter(|o| o.proto != "HTTPS").count() + outside_ports.len();
    let n_internet = web.len() + direct;
    let n_between = links.len() + shared.len();
    let plural = |n: usize| if n > 1 { "s" } else { "" };

    let head = html! {
        div.page-head.nhead {
            div {
                h1 { "Réseau" }
                p.lead { "Comment tes projets sont joints depuis Internet, et comment ils se parlent entre eux." }
            }
            @if owners.len() > 1 {
                form.acts.nfilter method="get" action=(HERE_PATH) {
                    @if part != Part::Overview { input type="hidden" name="tab" value=(part.key()); }
                    label for="nf" { (icon_c("search", "sm")) "Projet" }
                    select.sel #nf name="project" data-autosubmit {
                        option value="" { "Tous les projets" }
                        @for o in &owners { option value=(o) selected[only.as_deref() == Some(o.as_str())] { (ctx.label(o)) } }
                    }
                    @if only.is_some() { a.icon-btn.sm.bare href=(here(part, None)) title="Voir tous les projets" aria-label="Voir tous les projets" { (icon_c("x", "sm")) } }
                    noscript { button.btn.sm { "Filtrer" } }
                }
            }
        }
        (flash(&q))
        nav.ptabs.ntabs aria-label="Parties de la page Réseau" {
            @for (p, ic, name, n) in [(Part::Overview, "eye", "Vue d'ensemble", None), (Part::Internet, "globe", "Depuis Internet", Some(n_internet)), (Part::Between, "link", "Entre projets", Some(n_between)), (Part::Presets, "sliders", "Configurations", Some(presets.len()))] {
                a class=[(p == part).then_some("on")] href=(url(p)) aria-current=[(p == part).then_some("page")] {
                    (icon_c(ic, "sm")) (name) @if let Some(n) = n { span.n { (n) } }
                }
            }
        }
    };

    let content = match part {
        // ---- The summary, then who talks to whom ----
        Part::Overview => html! {
            div.nsum {
                a href=(url(Part::Internet)) {
                    span.h { (icon_c("globe", "sm")) "Depuis Internet" }
                    span.v { b { (web.len()) } (say(format!("adresse{0} web", plural(web.len())), format!("web address{}", if web.len() > 1 { "es" } else { "" }))) }
                    span.d { (web_split(public_web, web.len() - public_web)) " · " (say(format!("{direct} port{0} ouvert{0} à tous", plural(direct)), format!("{direct} port{} open to everyone", plural(direct)))) }
                    span.go { "Voir les adresses et les ports →" }
                }
                a href=(url(Part::Between)) {
                    span.h { (icon_c("link", "sm")) "Entre projets" }
                    span.v { b { (links.len()) } (say(format!("liaison{}", plural(links.len())), format!("link{}", plural(links.len())))) }
                    span.d { (say(format!("{0} réseau{1} partagé{2} · {alone} projet{3} isolé{3}", shared.len(), if shared.len() > 1 { "x" } else { "" }, plural(shared.len()), plural(alone)), format!("{0} shared network{1} · {alone} isolated project{2}", shared.len(), plural(shared.len()), plural(alone)))) }
                    span.go { "Voir qui joint qui →" }
                }
                a href=(url(Part::Presets)) {
                    span.h { (icon_c("sliders", "sm")) "Configurations" }
                    span.v { b { (presets.len()) } (say(format!("réglage{0} prêt{0}", plural(presets.len())), format!("ready setting{}", plural(presets.len())))) }
                    span.d { "à appliquer à un projet en un clic" }
                    span.go { "Voir les configurations →" }
                }
            }
            @if ctx.projects.is_empty() {
                div.card { div.card-b.muted { "Aucun projet pour l'instant : le schéma apparaîtra avec le premier." } }
            } @else {
                @let pictured: Vec<Project> = ctx.projects.iter().filter(|p| mine(p) || shown.iter().any(|s| s.links.contains(&p.name) || p.links.contains(&s.name))).cloned().collect();
                div.card.stalk.net-map {
                    div.card-h {
                        h3 { "Qui parle à qui" }
                        span.sub { "les visiteurs entrent par DevHub ou par un port direct ; chaque projet reste sur son réseau" }
                        span.end.hide-m.dim style="font-size:12px" { "survole un conteneur : en vert ce qu'il joint, en jaune ce qui le joint" }
                    }
                    div.card-b { (diagram(&ctx, &pictured, None)) }
                }
            }
        },

        // ---- What visitors reach ----
        Part::Internet => html! {
            p.tablead { "Ce que les visiteurs peuvent joindre. " b { "Privé" } " : il faut être connecté à DevHub. " b { "Public" } " et ports TCP / UDP : ouvert à tous." }
            div.card.nreach {
                div.facts {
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
                @if admin { a.btn.sm.ghost href="/address" { "Adresse et domaine →" } }
            }

            div.card {
                div.card-h {
                    h3 { "Adresses web" }
                    span.sub { @if st.cfg.ip_mode { "sans nom de domaine : un port de l'IP par site" } @else { "un sous-domaine par projet, en HTTPS" } }
                    @if !domain_targets.is_empty() { div.end { (opens("dlg-domain", "Ajouter un domaine")) } }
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
            }
            @if !domain_targets.is_empty() {
                @let bad = q.contains_key("err") && q.contains_key("host");
                dialog.fdlg #dlg-domain data-open-now[bad] {
                    form method="post" action="/network/domain" {
                        (window_head("globe", "Ajouter un domaine", "Un nom de domaine à toi, qui mène à un site d'un projet."))
                        div.fdlg-b {
                            (back)
                            label.field { span.lbl { "Nom de domaine" }
                                span class={"dinput" (if bad { " bad" } else { "" })} {
                                    @if let Some(apps) = &st.cfg.apps_domain {
                                        input name="host" placeholder="app" required pattern="[a-zA-Z0-9-]+" aria-label="Nom du sous-domaine" value=[q.get("host")];
                                        span { "." (apps) }
                                    } @else {
                                        input name="host" placeholder="app.example.com" required aria-label="Nom d'hôte" value=[q.get("host")];
                                    }
                                }
                            }
                            label.field { span.lbl { "Vers" }
                                select.sel name="target" required {
                                    @for (v, l) in &domain_targets { option value=(v) selected[q.get("target") == Some(v)] { (l) } }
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

            div.card {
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
        },

        // ---- Links, shared networks, and Docker's details folded away ----
        Part::Between => html! {
            p.tablead { "Chaque projet est isolé sur son propre réseau. Deux façons de les faire se parler : une " b { "liaison" } " (un projet en joint un autre) ou un " b { "réseau partagé" } " (tous ceux qui y sont se joignent)." }
            div.split.wide.net-split {
                div.card #links {
                    div.card-h {
                        h3 { "Liaisons" }
                        span.sub { "un projet en joint un autre par son nom" }
                        @if !link_from.is_empty() && ctx.projects.len() > 1 { div.end { (opens("dlg-link", "Lier deux projets")) } }
                    }
                    @if links.is_empty() {
                        div.card-b.muted { "Aucune. Lie une base de données ou un autre projet pour qu'un projet le joigne par son nom." }
                    } @else {
                        div.nlinks {
                            @for l in &links {
                                div.nlink {
                                    a.a href=(owner(l.from).href) { (ctx.avatar(&owner(l.from).project, "sm", None)) (label(l.from)) }
                                    span.arrow aria-hidden="true" { "→" }
                                    a.a href={"/projects/" (l.to) "/network"} { (label_of(l.to)) }
                                    span.naddr { @if let Some(a) = &l.address { (a) } @if let Some(v) = l.var { " · " (v) } }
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
                                                        @for p in &add { option value=(p.name) selected[only.is_some() && mine(p)] { (label(p)) } }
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
            @if !link_from.is_empty() && ctx.projects.len() > 1 {
                dialog.fdlg #dlg-link {
                    form method="post" action="/network/link" {
                        (window_head("link", "Lier deux projets", "Le premier joint le second par son nom, sur le réseau privé du second."))
                        div.fdlg-b {
                            (back)
                            div.two {
                                label.field { span.lbl { "Projet qui joint" }
                                    select.sel name="from" required {
                                        @for p in &link_from { option value=(p.name) selected[only.is_some() && mine(p)] { (label(p)) } }
                                    }
                                }
                                label.field { span.lbl { "Projet à lier" }
                                    select.sel name="target" required {
                                        option value="" { "Lier un projet…" }
                                        @for o in ctx.projects.iter().filter(|o| o.is_database()).chain(ctx.projects.iter().filter(|o| !o.is_database())) {
                                            option value=(o.name) { (o.name) @if o.is_database() { " · " (o.template) } }
                                        }
                                    }
                                }
                            }
                            label.row.tight.check { input type="checkbox" name="env" value="1" checked; span { "Ajouter son URL de connexion aux variables (bases de données)" } }
                        }
                        (window_foot("Lier"))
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
            p.tablead { "Des réglages réseau nommés (par exemple « Site public » ou « Interne seulement »), à appliquer à un projet en un clic. Changer une configuration ensuite ne change pas les projets." }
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
    Ok(render(&ctx, Shell { title: "Réseau", nav: Nav::Network, crumbs: vec![("DevHub".into(), Some("/".into())), ("Réseau".into(), None)], actions: html! {} }, body))
}

/// "Ajouter le domaine": a custom domain for one web port of a container the profile manages.
pub async fn add_domain(State(st): State<AppState>, jar: CookieJar, axum::Form(f): axum::Form<HashMap<String, String>>) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or("").trim();
    let host = field("host").to_string();
    let here = came_from(f.get("back").map(String::as_str), Part::Internet);
    let back = |e: &str| {
        let to = [("err", e), ("host", host.as_str()), ("target", field("target"))].iter().fold(here.clone(), |u, (k, v)| crate::with_param(&u, k, v));
        axum::response::Redirect::to(&to)
    };
    let Some((project, port)) = field("target").rsplit_once(':').and_then(|(p, n)| Some((p.to_string(), n.parse::<u16>().ok()?))) else {
        return Ok(back("Choisis le port web vers lequel le domaine mène."));
    };
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    match crate::ops::apply(&st, &project, crate::ops::Change::AddDomain { host: host.clone(), port: Some(port) }, &who.actor()).await {
        Ok(()) => Ok(axum::response::Redirect::to(&crate::with_param(&here, "ok", "Sous-domaine ajouté."))),
        Err(e) => Ok(back(&e)),
    }
}

/// "Lier": `from` reaches `target` by its name on its private network (the Réseau tab's
/// « Lier un projet »): "manage" on `from`, and `target` must be one the profile sees.
pub async fn link(State(st): State<AppState>, jar: CookieJar, axum::Form(f): axum::Form<HashMap<String, String>>) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or("").trim().to_string();
    let (from, target) = (field("from"), field("target"));
    let who = crate::auth::require_project(&st, &jar, &from, crate::auth::Need::Manage)?;
    let here = came_from(f.get("back").map(String::as_str), Part::Between);
    let fail = |e: &str| axum::response::Redirect::to(&crate::with_param(&here, "err", e));
    if !who.sees(&target) {
        return Ok(fail("projet introuvable"));
    }
    if target == from {
        return Ok(fail("Un projet ne se lie pas à lui-même."));
    }
    match crate::ops::apply(&st, &from, crate::ops::Change::Link { target, env: field("env") == "1" }, &who.actor()).await {
        Ok(()) => Ok(axum::response::Redirect::to(&here)),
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

/// Where a form of this page was sent from (its `back` field: the part and the filter), or
/// the part it belongs to. Only this page's own addresses are followed.
fn came_from(back: Option<&str>, part: Part) -> String {
    match back {
        Some(b) if (b == HERE_PATH || b.starts_with("/network?")) && !b.contains('\\') && !b.contains('#') => b.to_string(),
        _ => here(part, None),
    }
}

/// Back to the part the form was sent from, with a message.
fn back(f: &[(String, String)], part: Part, r: Result<String, String>, keep: &[(&str, &str)]) -> axum::response::Redirect {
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
pub async fn shared_create(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let who = require_builder(&st, &jar)?;
    let name = one(&f, "name").to_string();
    let r = crate::lan::create(&st, &name, one(&f, "description"), &who.actor()).await.map(|n| crate::lan::say(format!("Réseau {} créé.", n.label()), format!("Network {} created.", n.label())));
    Ok(back(&f, Part::Between, r, &[("shared", "1"), ("name", &name)]))
}

/// "Supprimer": an administrator, or a profile that manages every project on the network.
pub async fn shared_delete(State(st): State<AppState>, jar: CookieJar, Path(name): Path<String>, axum::Form(f): Fields) -> Done {
    let who = require_builder(&st, &jar)?;
    let on = crate::lan::members(&db::list_projects(&st.db.lock().unwrap()).unwrap_or_default(), &name);
    if !crate::lan::may_delete(&who, &on) {
        return Ok(back(&f, Part::Between, Err(crate::lan::say(format!("Le réseau {name} porte des projets que tu ne gères pas : un admin peut le supprimer."), format!("The network {name} holds projects you don't manage: an administrator can delete it."))), &[]));
    }
    let r = crate::lan::delete(&st, &name, &who.actor()).await.map(|_| crate::lan::say(format!("Réseau {name} supprimé."), format!("Network {name} deleted.")));
    Ok(back(&f, Part::Between, r, &[]))
}

/// "Ajouter" a project to a shared network: "manage" on the project.
pub async fn shared_join(State(st): State<AppState>, jar: CookieJar, Path(name): Path<String>, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let r = crate::lan::join(&st, &name, &project, &who.actor()).await.map(|_| crate::lan::say(format!("{project} a rejoint le réseau {name}."), format!("{project} joined the network {name}.")));
    Ok(back(&f, Part::Between, r, &[]))
}

pub async fn shared_leave(State(st): State<AppState>, jar: CookieJar, Path(name): Path<String>, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let r = crate::lan::leave(&st, &name, &project, &who.actor()).await.map(|_| crate::lan::say(format!("{project} a quitté le réseau {name}."), format!("{project} left the network {name}.")));
    Ok(back(&f, Part::Between, r, &[]))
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
            return Ok(back(&f, Part::Presets, Err(e), &k.iter().map(|(a, b)| (*a, b.as_str())).collect::<Vec<_>>()));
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
    Ok(back(&f, Part::Presets, r, &k.iter().map(|(a, b)| (*a, b.as_str())).collect::<Vec<_>>()))
}

pub async fn preset_delete(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let who = require_builder(&st, &jar)?;
    let name = one(&f, "name").to_string();
    let c = st.db.lock().unwrap();
    let r = db::remove_net_preset(&c, &name).map_err(|e| format!("{e:#}")).map(|_| {
        db::audit(&c, &who.actor(), "network.preset-delete", &name);
        crate::lan::say(format!("Configuration « {name} » supprimée."), format!("Configuration \"{name}\" deleted."))
    });
    Ok(back(&f, Part::Presets, r, &[]))
}

/// "Appliquer" a configuration to a project: "manage" on the project.
pub async fn preset_apply(State(st): State<AppState>, jar: CookieJar, axum::Form(f): Fields) -> Done {
    let project = one(&f, "project").to_string();
    let who = crate::auth::require_project(&st, &jar, &project, crate::auth::Need::Manage)?;
    let Some(preset) = db::net_preset(&st.db.lock().unwrap(), one(&f, "name")) else {
        return Ok(back(&f, Part::Presets, Err("configuration introuvable".into()), &[]));
    };
    // Linking reaches the target's ports: only projects this profile sees.
    if let Some(t) = preset.links.iter().find(|t| !who.sees(t)) {
        return Ok(back(&f, Part::Presets, Err(crate::lan::say(format!("projet introuvable : {t}"), format!("project not found: {t}"))), &[]));
    }
    let r = crate::lan::apply(&st, &preset, &project, &who.actor()).await.map(|n| match n {
        0 => crate::lan::say(format!("{project} avait déjà ces réglages."), format!("{project} already had these settings.")),
        _ => crate::lan::say(format!("« {} » appliquée à {project}.", preset.name), format!("\"{}\" applied to {project}.", preset.name)),
    });
    Ok(back(&f, Part::Presets, r, &[]))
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

    /// One tab of the page, as the profile behind `jar` sees it ("" = Vue d'ensemble).
    async fn tab(st: &AppState, jar: &CookieJar, tab: &str, project: Option<&str>) -> String {
        let mut q = HashMap::new();
        if !tab.is_empty() {
            q.insert("tab".to_string(), tab.to_string());
        }
        if let Some(p) = project {
            q.insert("project".to_string(), p.to_string());
        }
        page(State(st.clone()), jar.clone(), Query(q)).await.map_err(|_| "denied").unwrap().into_string()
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
        let jar = signed_in(&st, 1);
        // Each action in the tab it belongs to: addresses and ports, then links.
        let owner = tab(&st, &jar, "internet", None).await;
        for form in [r#"action="/projects/site/public""#, r#"action="/projects/site/domain-remove""#, r#"action="/projects/site/port-remove""#, r#"action="/network/domain""#] {
            assert!(owner.contains(form), "{form}");
        }
        assert!(owner.contains(r#"<option value="site:3000">site :3000</option>"#));
        let between = tab(&st, &jar, "between", None).await;
        for form in [r#"action="/projects/site/unlink""#, r#"action="/network/link""#] {
            assert!(between.contains(form), "{form}");
        }
        // Forms come back to the tab they were sent from.
        assert!(owner.contains(r#"name="back" value="/network?tab=internet""#) && between.contains(r#"name="back" value="/network?tab=between""#));
        // A profile that only sees the project: no form, the access shown as it is.
        let viewer = db::save_profile(&st.db.lock().unwrap(), &db::Profile { id: 0, name: "Lecteur".into(), projects: vec!["site".into()], ..Default::default() }).unwrap();
        let jar = signed_in(&st, viewer);
        let read = tab(&st, &jar, "internet", None).await;
        assert!(read.contains("app.example.com"), "it sees the project's addresses");
        let read = read + &tab(&st, &jar, "between", None).await;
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
        assert!(to(r).starts_with("/network?tab=between&err="));
        let r = link(State(st.clone()), jar.clone(), form("app", "nothing")).await.map_err(|_| "denied").unwrap();
        assert!(to(r).starts_with("/network?tab=between&err=projet+introuvable"), "a project that doesn't exist");
        let bad = axum::Form(HashMap::from([("host".to_string(), "x.example.com".to_string()), ("target".to_string(), "app".to_string())]));
        let r = add_domain(State(st.clone()), jar.clone(), bad).await.map_err(|_| "denied").unwrap();
        let back = to(r);
        assert!(back.starts_with("/network?tab=internet&err=") && back.contains("host=x.example.com"), "the typed name is kept, in the tab of the addresses: {back}");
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
        let html = tab(&st, &jar, "presets", None).await;
        assert!(html.contains("Site public") && html.contains(r#"action="/network/preset/apply""#));
        assert!(html.contains("Accès public") && html.contains("Rejoint front"), "what it sets, in words");
        let html = tab(&st, &jar, "between", None).await;
        assert!(html.contains(r#"action="/network/shared/front/join""#));
        assert!(html.contains("les sites"), "the network's description");
        // Applied: the project is public and on the shared network (its container doesn't exist yet).
        let r = preset_apply(State(st.clone()), jar.clone(), form(&[("name", "Site public"), ("project", "site")])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("ok="), "applied");
        let p = db::get_project(&st.db.lock().unwrap(), "site").unwrap().unwrap();
        assert!(p.public);
        assert_eq!(p.networks.iter().map(|x| x.network.as_str()).collect::<Vec<_>>(), vec![docker::lan_network("front").as_str()]);
        let html = tab(&st, &jar, "between", None).await;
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
        let html = tab(&st, &jar, "between", None).await + &tab(&st, &jar, "presets", None).await;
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
        let html = tab(&st, &jar, "presets", None).await;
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
        let html = tab(&st, &jar, "between", None).await;
        assert!(html.contains(r#"action="/network/shared/mine/delete""#) && !html.contains(r#"action="/network/shared/ours/delete""#));
        let r = shared_delete(State(st.clone()), jar.clone(), Path("ours".into()), form(&[])).await.map_err(|_| "denied").unwrap();
        assert!(to(r).contains("err="));
        assert_eq!(db::shared_networks(&st.db.lock().unwrap()).len(), 2, "kept");
        // A profile that only sees projects makes nothing.
        let read = signed_in(&st, viewer);
        let html = tab(&st, &read, "", None).await + &tab(&st, &read, "between", None).await + &tab(&st, &read, "presets", None).await;
        assert!(html.contains("Jeu"), "it sees the configurations");
        assert!(!html.contains(r#"action="/network/shared""#) && !html.contains(r#"action="/network/preset""#) && !html.contains("/delete") && !html.contains("data-dialog"));
        assert!(shared_create(State(st.clone()), read.clone(), form(&[("name", "x")])).await.is_err());
        assert!(preset_save(State(st.clone()), read.clone(), form(&[("name", "x")])).await.is_err());
        assert!(preset_delete(State(st.clone()), read, form(&[("name", "Jeu")])).await.is_err());
    }

    #[test]
    fn addresses_of_the_page_and_where_forms_come_back() {
        assert_eq!(here(Part::Overview, None), "/network");
        assert_eq!(here(Part::Internet, None), "/network?tab=internet");
        assert_eq!(here(Part::Overview, Some("shop")), "/network?project=shop");
        assert_eq!(here(Part::Presets, Some("le fournil")), "/network?tab=presets&project=le+fournil");
        let q = |t: &str| HashMap::from([("tab".to_string(), t.to_string())]);
        assert_eq!((Part::of(&q("internet")), Part::of(&q("between")), Part::of(&q("presets")), Part::of(&q("nope")), Part::of(&HashMap::new())), (Part::Internet, Part::Between, Part::Presets, Part::Overview, Part::Overview));
        // A form's `back` is followed only to this page.
        assert_eq!(came_from(Some("/network?tab=presets&project=shop"), Part::Between), "/network?tab=presets&project=shop");
        assert_eq!(came_from(Some("/network"), Part::Between), "/network");
        for bad in ["//evil.example", "/networks", "/network/../x", "https://evil.example/network?x", "/network?x=\\evil", "/projects/a"] {
            assert_eq!(came_from(Some(bad), Part::Between), "/network?tab=between", "{bad}");
        }
        assert_eq!(came_from(None, Part::Internet), "/network?tab=internet");
        // With a message, and what was typed kept only on an error.
        let to = |r: axum::response::Redirect| r.into_response().headers()[axum::http::header::LOCATION].to_str().unwrap().to_string();
        let f = vec![("back".to_string(), "/network?tab=presets&project=shop".to_string())];
        assert_eq!(to(back(&f, Part::Between, Ok("fait".into()), &[("name", "x")])), "/network?tab=presets&project=shop&ok=fait");
        assert_eq!(to(back(&[], Part::Presets, Err("non".into()), &[("preset", "1"), ("name", "x")])), "/network?tab=presets&err=non&preset=1&name=x");
    }

    #[tokio::test]
    async fn four_tabs_each_with_its_part() {
        let st = state(":memory:");
        {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![web(3000, 20000)];
            site.auto_domain = true;
            site.links = vec!["pg".into()];
            db::save_project(&c, &site).unwrap();
            db::save_project(&c, &{ let mut pg = row("pg"); pg.template = "postgres".into(); pg }).unwrap();
            db::add_shared_network(&c, &db::SharedNet { name: "front".into(), description: String::new(), created_at: 1, title: String::new() }).unwrap();
            db::save_net_preset(&c, &db::NetPreset { name: "Site public".into(), public: Some(true), ..Default::default() }).unwrap();
        }
        let jar = signed_in(&st, 1);
        // Vue d'ensemble: the summary leads to each part, and the diagram.
        let home = tab(&st, &jar, "", None).await;
        for link in [r#"href="/network?tab=internet""#, r#"href="/network?tab=between""#, r#"href="/network?tab=presets""#] {
            assert!(home.contains(link), "{link}");
        }
        assert!(home.contains("data-flow") && home.contains("Qui parle à qui"));
        assert!(!home.contains("<table") && !home.contains("<dialog") && !home.contains("Site public"), "nothing of the other parts");
        // Depuis Internet: addresses and ports, nothing of the links.
        let net = tab(&st, &jar, "internet", None).await;
        assert!(net.contains("203.0.113.1:20000") && net.contains("Ports ouverts sur le serveur"));
        assert!(!net.contains("data-flow") && !net.contains("/network/link") && !net.contains("/network/preset"));
        // Entre projets: links and shared networks; Docker's names stay folded in <details>.
        let between = tab(&st, &jar, "between", None).await;
        assert!(between.contains("pg:5432") && between.contains(r#"action="/network/shared""#));
        let folded = between.split("<details").skip(1).any(|d| d.contains(&docker::lan_network("front")));
        assert!(folded && !between.split("<details").next().unwrap().contains(&docker::lan_network("front")), "the Docker name only under Détails");
        assert!(!between.contains("data-flow") && !between.contains("/network/domain"));
        // Configurations: each with what it sets, and its window to apply it.
        let presets = tab(&st, &jar, "presets", None).await;
        assert!(presets.contains("Site public") && presets.contains("Accès public") && presets.contains(r#"data-dialog="dlg-apply-0""#) && presets.contains(r#"id="dlg-apply-0""#));
        assert!(!presets.contains("data-flow") && !presets.contains("/network/domain"));
        // Every form sits in a window that a button opens: none is laid out in the page.
        for (html, form) in [(&net, "/network/domain"), (&between, "/network/link"), (&between, "/network/shared"), (&presets, "/network/preset")] {
            let at = html.find(&format!(r#"action="{form}""#)).unwrap_or_else(|| panic!("{form}"));
            let before = &html[..at];
            assert!(before.rfind("<dialog").is_some_and(|d| before.rfind("</dialog>").map_or(true, |e| e < d)), "{form} is inside a window");
        }
        // The counts on the tabs: 1 link + 1 shared network, 1 configuration.
        for n in [r#"Entre projets<span class="n">2</span>"#, r#"Configurations<span class="n">1</span>"#] {
            assert!(home.contains(n), "{n}");
        }
        // 1 address, counted on the project alone: what runs outside DevHub on the machine is then left out.
        let site = tab(&st, &jar, "", Some("site")).await;
        assert!(site.contains(r#"Depuis Internet<span class="n">1</span>"#));
    }

    #[tokio::test]
    async fn filtered_to_one_project() {
        let st = state(":memory:");
        {
            let c = st.db.lock().unwrap();
            let mut site = row("site");
            site.ports = vec![web(3000, 20000)];
            site.auto_domain = true;
            site.links = vec!["pg".into()];
            db::save_project(&c, &site).unwrap();
            let mut blog = row("blog");
            blog.ports = vec![web(8080, 20001), PortMap { container: 25565, host: 25565, tcp: true, udp: false }];
            blog.auto_domain = true;
            blog.links = vec!["cache".into()];
            db::save_project(&c, &blog).unwrap();
            db::save_project(&c, &{ let mut pg = row("pg"); pg.template = "postgres".into(); pg }).unwrap();
            db::save_project(&c, &{ let mut r = row("cache"); r.template = "redis".into(); r }).unwrap();
        }
        let jar = signed_in(&st, 1);
        // Everything, then only the project chosen.
        let all = tab(&st, &jar, "internet", None).await;
        assert!(all.contains("203.0.113.1:20000") && all.contains("203.0.113.1:20001") && all.contains("25565"));
        let one = tab(&st, &jar, "internet", Some("site")).await;
        assert!(one.contains("203.0.113.1:20000") && !one.contains("203.0.113.1:20001") && !one.contains("25565"));
        assert!(one.contains(r#"<option value="site" selected>site</option>"#), "the filter shows the project chosen");
        // The tabs and the forms keep the filter.
        assert!(one.contains(r#"href="/network?tab=between&amp;project=site""#) && one.contains(r#"name="back" value="/network?tab=internet&amp;project=site""#), "{one}");
        assert!(one.contains(r#"href="/network?tab=internet""#), "a link back to all the projects");
        // Its links only, and in the diagram the project with what it reaches.
        let between = tab(&st, &jar, "between", Some("site")).await;
        assert!(between.contains("pg:5432") && !between.contains("cache:6379"));
        let home = tab(&st, &jar, "", Some("site")).await;
        assert!(home.contains(r#"data-name="site""#) && home.contains(r#"data-name="pg""#) && !home.contains(r#"data-name="blog""#) && !home.contains(r#"data-name="cache""#));
        // The project a link leads to shows who reaches it.
        let pg = tab(&st, &jar, "between", Some("pg")).await;
        assert!(pg.contains("pg:5432") && !pg.contains("cache:6379"));
        // A name that isn't a project of this profile: no filter.
        let none = tab(&st, &jar, "internet", Some("nothing")).await;
        assert!(none.contains("203.0.113.1:20000") && none.contains("203.0.113.1:20001"));
        assert!(!none.contains("project=nothing"));
    }
}
