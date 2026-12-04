//! Réseau: what connects the projects to the Internet and to each other, on one page for
//! all of them. Web addresses (automatic subdomains, or ports of the IP without a domain,
//! custom domains, paths of a project of several containers) with who may open them, the
//! ports open on the server, the private networks with who is on them, and the links
//! between projects. Nothing changes here: each row leads to the Réseau tab that sets it.
//! A profile sees the projects it may see; containers made outside DevHub are for admins.

use super::*;
use crate::{docker, proxy};
use axum::extract::{Query, State};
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
        Some(s) => Owner { project: s.clone(), container: Some(p.short_name().to_string()), href: format!("/stacks/{s}/network") },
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
        out.push(Web { owner: o.clone(), url: url.clone(), to: target(&e, e.first_http().map(|m| m.container).unwrap_or(0)), public: e.public, kind: Kind::Auto });
        for r in routes.get(&s.name).into_iter().flatten() {
            let Some(c) = members.iter().find(|m| m.name == r.project) else { continue };
            out.push(Web { owner: o.clone(), url: format!("{url}{}", r.path), to: target(c, r.port), public: c.public, kind: Kind::Path });
        }
    }
    for p in projects {
        if p.auto_domain {
            let first = p.first_http().map(|m| m.container);
            for m in p.http_ports() {
                let url = proxy::url_for(st, p, if Some(m.container) == first { None } else { Some(m.container) });
                out.push(Web { owner: owner(p), url, to: target(p, m.container), public: p.public, kind: Kind::Auto });
            }
        }
        for (h, port) in domains.get(&p.name).into_iter().flatten() {
            out.push(Web { owner: owner(p), url: format!("https://{h}"), to: target(p, *port), public: p.public, kind: Kind::Domain });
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
            out.push(Open { owner: owner(p), port: m.host, app: m.container, proto: if m.udp { "UDP" } else { "TCP" }, address: proxy::public_address(st, m), public: true });
        }
        if st.cfg.ip_mode && p.auto_domain {
            for m in p.http_ports() {
                out.push(Open { owner: owner(p), port: m.host, app: m.container, proto: "HTTPS", address: proxy::url_for(st, p, Some(m.container)), public: p.public });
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
            outside.entry(&x.network).or_default().push(member(p, x.aliases.clone(), false));
        }
    }
    nets.extend(outside.into_iter().map(|(n, members)| Net { name: n.to_string(), kind: NetKind::Outside, owner: None, members, subnet: None }));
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
    let who = |o: &Owner| html! {
        a.cell-p href=(o.href) {
            (ctx.avatar(&o.project, "sm", None))
            span { b { (o.project) } @if let Some(c) = &o.container { span.mono { (c) } } }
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
                                    div.only-m.mono.dim style="font-size:11.5px;margin-top:2px" { "→ " (w.to) }
                                }
                                td.mono.hide-m { (w.to) }
                                td { (access(w.public)) }
                                td.num.hide-m { a.icon-btn.sm.bare href=(w.owner.href) title="Réglages réseau" aria-label={"Réglages réseau de " (w.owner.project)} { (icon_c("pencil", "sm")) } }
                            }
                        }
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
                    thead { tr { th.num { "Port" } th.hide-m { "Type" } th { "Projet" } th.hide-m { "Port de l'app" } th.hide-m { "À donner" } th { "Accès" } } }
                    tbody {
                        @for o in &open {
                            tr {
                                td.num.mono { b { (o.port) } div.only-m.dim style="font-size:11px" { (o.proto) } }
                                td.hide-m { (o.proto) }
                                td { (who(&o.owner)) }
                                td.mono.hide-m { (o.app) }
                                td.mono.hide-m { (o.address) }
                                td { @if o.proto == "HTTPS" { (access(o.public)) } @else { span.pill.public { (icon_c("globe", "sm")) "Ouvert à tous" } } }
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
                                    span.ic { (icon_c(match n.kind { NetKind::Stack => "layers", NetKind::Project => "link", NetKind::Outside => "network" }, "sm")) }
                                    @match &n.owner {
                                        Some(o) => { a.link href=(o.href) { b { (o.project) } } },
                                        None => { b.mono { (n.name) } },
                                    }
                                    span.tag { @match n.kind { NetKind::Stack => "projet", NetKind::Project => "liaisons", NetKind::Outside => "hors DevHub" } }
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
                                                @if m.joins { (if crate::i18n::en() { "reaches " } else { "joint " }) (n.owner.as_ref().map(|o| o.project.as_str()).unwrap_or("")) }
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
                @if links.is_empty() {
                    div.card-b.muted { "Aucun. Dans l'onglet Réseau d'un projet : « Lier un projet »." }
                } @else {
                    div.card-b {
                        div.lk-list {
                            @for l in &links {
                                div.lk-row {
                                    span.ic { (icon_c("link", "sm")) }
                                    a.mono href=(owner(l.from).href) { (l.from.name) }
                                    span.muted { "→" }
                                    a.mono href={"/projects/" (l.to) "/network"} { (l.to) }
                                    span.mono.dim.end { @if let Some(a) = &l.address { (a) } @if let Some(v) = l.var { " · " (v) } }
                                }
                            }
                        }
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
}
