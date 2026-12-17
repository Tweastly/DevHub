//! A project of several containers (`db::Stack`): its page (Aperçu, Réseau, Journaux,
//! Paramètres, and a choice of container for Fichiers, Volumes and Terminal), the
//! « Regrouper » form, and the pieces the projects list shows for it. The forms' actions
//! are in `stacks.rs`.

use super::projects::Row;
use super::*;
use crate::docker;
use crate::{proxy, stacks};
use axum::extract::{Path, Query, State};

// ---------- What a container does in its project ----------

/// A container's part in its project, guessed from its template, image and ports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Served on the project's own address.
    Entry,
    Web,
    Api,
    /// Public TCP/UDP ports only (a game server…).
    Service,
    /// No port: background jobs.
    Worker,
    /// The roles below are recognised by their image (Traefik, RabbitMQ, Meilisearch…).
    Proxy,
    Admin,
    Auth,
    Monitoring,
    Search,
    Ai,
    Mail,
    Queue,
    Storage,
    Cache,
    Database,
}

/// Icons a container can be given instead of its role's (« Changer l'icône »): key, label.
pub const CONTAINER_ICONS: &[(&str, &str)] = &[
    ("browser", "Front"),
    ("globe", "Web"),
    ("server", "API"),
    ("box", "Service"),
    ("refresh", "Tâches de fond"),
    ("clock", "Tâches planifiées"),
    ("proxy", "Proxy"),
    ("sliders", "Administration"),
    ("key", "Authentification"),
    ("activity", "Supervision"),
    ("search", "Recherche"),
    ("sparkles", "IA"),
    ("mail", "E-mails"),
    ("queue", "File de messages"),
    ("bucket", "Stockage de fichiers"),
    ("memory", "Cache"),
    ("database", "Base de données"),
    ("terminal", "Console"),
    ("network", "Réseau"),
    ("lock", "Sécurité"),
    ("cpu", "Calcul"),
    ("cloud", "Cloud"),
    ("folder", "Fichiers"),
    ("git", "Git"),
    ("nodejs", "Node.js"),
    ("python", "Python"),
    ("rust", "Rust"),
    ("go", "Go"),
    ("cube", "Jeu"),
    ("players", "Utilisateurs"),
];

/// The icon shown for a container: the one chosen for it, else its role's.
pub fn container_icon(ctx: &Ctx, p: &Project, role: Role) -> &'static str {
    ctx.icons
        .get(&p.name)
        .and_then(|k| CONTAINER_ICONS.iter().find(|(c, _)| c == k))
        .map(|(c, _)| *c)
        .unwrap_or(role.icon())
}

/// The container's icon; with « manage », a button that opens the icons to choose from.
pub fn icon_picker(ctx: &Ctx, p: &Project, role: Role, class: &str, back: &str) -> Markup {
    let current = container_icon(ctx, p, role);
    let chosen = ctx.icons.contains_key(&p.name);
    let cls = format!("cic {class}");
    html! {
        @if ctx.profile.manages(&p.name) {
            details.pmore.cicon {
                summary class=(cls) title="Changer l'icône" aria-label={"Changer l'icône de " (p.short_label())} { (icon(current)) }
                form.pmenu.icon-menu method="post" action={"/projects/" (p.name) "/icon"} {
                    input type="hidden" name="back" value=(back);
                    div.icon-grid role="group" aria-label="Icônes" {
                        @for (k, label) in CONTAINER_ICONS {
                            button type="submit" name="icon" value=(k) class=(if *k == current { "on" } else { "" }) title=(label) aria-label=(label) aria-pressed=(if *k == current { "true" } else { "false" }) { (icon(k)) }
                        }
                    }
                    button.pmi type="submit" name="icon" value="" disabled[!chosen] {
                        (icon_c("refresh", "sm")) "Selon le rôle (" (role.label()) ")"
                    }
                }
            }
        } @else {
            span class=(cls) title=(role.label()) { (icon(current)) }
        }
    }
}

/// The image's own name: "docker.io/library/postgres:16" → "postgres".
fn image_base(image: &str) -> String {
    let no_digest = image.split('@').next().unwrap_or(image);
    let last = no_digest.rsplit('/').next().unwrap_or(no_digest);
    last.split(':').next().unwrap_or(last).to_ascii_lowercase()
}

/// The image without its registry and namespace: "ghcr.io/acme/api:1.2" → "api:1.2".
pub fn image_short(image: &str) -> &str {
    let no_digest = image.split('@').next().unwrap_or(image);
    no_digest.rsplit('/').next().unwrap_or(no_digest)
}

impl Role {
    pub fn of(p: &Project, entry: Option<&str>) -> Role {
        let base = image_base(&p.image);
        let is = |names: &[&str]| names.iter().any(|n| base.starts_with(n));
        if p.template == "redis" || is(&["redis", "valkey", "keydb", "memcached", "dragonfly"]) {
            return Role::Cache;
        }
        if p.is_database()
            || is(&[
                "postgres",
                "postgis",
                "mysql",
                "mariadb",
                "mongo",
                "timescaledb",
                "clickhouse",
                "couchdb",
                "influxdb",
            ])
        {
            return Role::Database;
        }
        let by_image: &[(&[&str], Role)] = &[
            (
                &["minio", "seaweedfs", "garage", "localstack"],
                Role::Storage,
            ),
            (
                &[
                    "rabbitmq",
                    "kafka",
                    "cp-kafka",
                    "redpanda",
                    "nats",
                    "mosquitto",
                    "emqx",
                    "activemq",
                ],
                Role::Queue,
            ),
            (
                &[
                    "elasticsearch",
                    "opensearch",
                    "meilisearch",
                    "typesense",
                    "solr",
                    "manticore",
                ],
                Role::Search,
            ),
            (
                &[
                    "mailpit",
                    "mailhog",
                    "mailcatcher",
                    "postfix",
                    "maildev",
                    "stalwart",
                ],
                Role::Mail,
            ),
            (
                &[
                    "ollama",
                    "open-webui",
                    "localai",
                    "vllm",
                    "text-generation-inference",
                ],
                Role::Ai,
            ),
            (
                &[
                    "grafana",
                    "prometheus",
                    "loki",
                    "uptime-kuma",
                    "netdata",
                    "jaeger",
                    "alertmanager",
                    "cadvisor",
                    "node-exporter",
                ],
                Role::Monitoring,
            ),
            (
                &[
                    "keycloak",
                    "authentik",
                    "authelia",
                    "oauth2-proxy",
                    "zitadel",
                    "logto",
                ],
                Role::Auth,
            ),
            (
                &[
                    "adminer",
                    "pgadmin",
                    "pgadmin4",
                    "phpmyadmin",
                    "mongo-express",
                    "redis-commander",
                    "redisinsight",
                    "portainer",
                    "dozzle",
                ],
                Role::Admin,
            ),
            (
                &[
                    "traefik",
                    "caddy",
                    "haproxy",
                    "envoy",
                    "nginx-proxy",
                    "nginx-proxy-manager",
                    "varnish",
                ],
                Role::Proxy,
            ),
        ];
        for (names, role) in by_image {
            if names
                .iter()
                .any(|n| base == *n || base.starts_with(&format!("{n}-")))
            {
                return *role;
            }
        }
        if entry == Some(p.name.as_str()) {
            return Role::Entry;
        }
        if p.ports.is_empty() {
            return Role::Worker;
        }
        if p.first_http().is_none() {
            return Role::Service;
        }
        let s = p.short_name();
        if ["api", "back", "server", "srv"]
            .iter()
            .any(|w| s.contains(w))
        {
            Role::Api
        } else {
            Role::Web
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Role::Entry => "Front",
            Role::Web => "Web",
            Role::Api => "API",
            Role::Service => "Service",
            Role::Worker => "Tâches de fond",
            Role::Proxy => "Proxy",
            Role::Admin => "Administration",
            Role::Auth => "Authentification",
            Role::Monitoring => "Supervision",
            Role::Search => "Recherche",
            Role::Ai => "IA",
            Role::Mail => "E-mails",
            Role::Queue => "File de messages",
            Role::Storage => "Stockage de fichiers",
            Role::Cache => "Cache",
            Role::Database => "Base de données",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Role::Entry => "browser",
            Role::Web => "globe",
            Role::Api => "server",
            Role::Service => "box",
            Role::Worker => "refresh",
            Role::Proxy => "proxy",
            Role::Admin => "sliders",
            Role::Auth => "key",
            Role::Monitoring => "activity",
            Role::Search => "search",
            Role::Ai => "sparkles",
            Role::Mail => "mail",
            Role::Queue => "queue",
            Role::Storage => "bucket",
            Role::Cache => "memory",
            Role::Database => "database",
        }
    }
    /// Display order: what visitors reach first, the data last.
    fn rank(self) -> u8 {
        self as u8
    }
}

/// The port other containers use to reach it on the project's network.
pub fn net_port(p: &Project) -> Option<u16> {
    p.connection()
        .map(|c| c.2)
        .or_else(|| p.first_http().map(|m| m.container))
        .or_else(|| p.ports.first().map(|m| m.container))
}

/// One container reaching another inside the project.
#[derive(Debug, PartialEq, Clone)]
pub struct Wire {
    pub from: String,
    pub to: String,
    /// The variable that holds the address (DATABASE_URL…); None for a plain link.
    pub var: Option<String>,
}

/// Does `value` name `host` as the host of an address ("postgres://u:p@db:5432/x",
/// "http://api:8080", "db:5432")?
fn mentions(value: &str, host: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    if let Some(port) = v.strip_prefix(host).and_then(|r| r.strip_prefix(':')) {
        if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    for start in [format!("//{host}"), format!("@{host}")] {
        let mut from = 0;
        while let Some(i) = v[from..].find(&start) {
            let rest = &v[from + i + start.len()..];
            if rest.is_empty() || rest.starts_with([':', '/', '?']) {
                return true;
            }
            from += i + start.len();
        }
    }
    false
}

/// Who reaches whom inside the project: a container whose variables hold another one's
/// connection URL (DATABASE_URL…) or an address on the project's network (http://api:8080),
/// or that is linked to it.
pub fn wiring(members: &[Project]) -> Vec<Wire> {
    let mut out = Vec::new();
    for t in members {
        let url = t.connection().map(|c| c.1);
        let mut hosts = vec![t.name.as_str(), t.short_name()];
        hosts.dedup();
        for m in members.iter().filter(|m| m.name != t.name) {
            let mut found = false;
            for (k, v) in &m.env {
                if url.as_deref() == Some(v.as_str()) || hosts.iter().any(|h| mentions(v, h)) {
                    out.push(Wire {
                        from: m.name.clone(),
                        to: t.name.clone(),
                        var: Some(k.clone()),
                    });
                    found = true;
                }
            }
            if !found && m.links.contains(&t.name) {
                out.push(Wire {
                    from: m.name.clone(),
                    to: t.name.clone(),
                    var: None,
                });
            }
        }
    }
    out
}

// ---------- Logs of every container, in one stream ----------

#[derive(Debug, PartialEq, Clone)]
pub struct LogLine {
    /// Docker's timestamp (RFC 3339, UTC), empty when the line had none.
    pub ts: String,
    /// The container's short name.
    pub who: String,
    pub text: String,
    pub err: bool,
}

impl LogLine {
    /// "13:42:07" (UTC, like the timestamps of the container pages).
    pub fn time(&self) -> &str {
        self.ts.get(11..19).unwrap_or("")
    }
}

fn is_ts(s: &str) -> bool {
    s.len() >= 20
        && s.as_bytes()[0].is_ascii_digit()
        && s.as_bytes().get(10) == Some(&b'T')
        && crate::timefmt::parse_rfc3339(s).is_some()
}

/// Sort key of a timestamp: seconds, then nanoseconds (Docker may cut trailing zeros).
fn ts_key(ts: &str) -> (i64, u32) {
    let secs = crate::timefmt::parse_rfc3339(ts).unwrap_or(0);
    let frac: String = ts
        .get(19..)
        .and_then(|r| r.strip_prefix('.'))
        .map(|r| {
            r.chars()
                .take_while(|c| c.is_ascii_digit())
                .take(9)
                .collect()
        })
        .unwrap_or_default();
    let nanos = format!("{frac:0<9}").parse().unwrap_or(0);
    (secs, nanos)
}

/// Same words as app.js marks as errors.
fn is_err(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| {
            matches!(
                w,
                "ERR"
                    | "ERROR"
                    | "Error"
                    | "error"
                    | "FATAL"
                    | "panic"
                    | "Exception"
                    | "ECONNREFUSED"
            )
        })
}

/// Logs of several containers (short name, `docker logs --timestamps` text) as one stream
/// sorted by time, the last `keep` lines. A line without timestamp (rare) stays after the
/// line before it.
pub fn merge_logs(parts: &[(String, String)], keep: usize) -> Vec<LogLine> {
    let mut all: Vec<((i64, u32), usize, LogLine)> = Vec::new();
    for (who, raw) in parts {
        let mut last = (0, 0);
        for l in raw
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.trim().is_empty())
        {
            let (ts, text) = match l.split_once(' ') {
                Some((t, rest)) if is_ts(t) => (t, rest),
                None if is_ts(l) => (l, ""),
                _ => ("", l),
            };
            if !ts.is_empty() {
                last = ts_key(ts);
            }
            let seq = all.len();
            all.push((
                last,
                seq,
                LogLine {
                    ts: ts.to_string(),
                    who: who.clone(),
                    text: text.to_string(),
                    err: is_err(text),
                },
            ));
        }
    }
    all.sort_by_key(|(k, seq, _)| (*k, *seq));
    let skip = all.len().saturating_sub(keep);
    all.into_iter().skip(skip).map(|(_, _, l)| l).collect()
}

/// The last `tail` lines of each container (short name, text), fetched in parallel.
async fn fetch_logs(st: &AppState, rows: &[Row], tail: usize) -> Vec<(String, String)> {
    let d = &st.docker;
    let texts = futures_util::future::join_all(rows.iter().map(|r| async move {
        if r.s.state == "absent" {
            String::new()
        } else {
            docker::logs(d, &r.p.name, tail).await
        }
    }))
    .await;
    rows.iter()
        .map(|r| r.p.short_name().to_string())
        .zip(texts)
        .collect()
}

fn log_pre(lines: &[LogLine], id: &str, class: &str) -> Markup {
    let width = lines
        .iter()
        .map(|l| l.who.chars().count())
        .max()
        .unwrap_or(0);
    html! {
        pre class={"logs " (class)} id=(id) data-ready="1" {
            @for l in lines {
                span class={"l" @if l.err { " err" }} {
                    @if !l.ts.is_empty() { span.ts title=(l.ts) { (l.time()) } " " }
                    span.u { (format!("{:<width$}", l.who)) } " "
                    (l.text)
                }
            }
        }
    }
}

// ---------- The projects list: one item per project ----------

/// A project as the list shows it: one container, or several grouped.
pub enum Item {
    Solo(Row),
    Stack(db::Stack, Vec<Row>),
}

impl Item {
    pub fn name(&self) -> &str {
        match self {
            Item::Solo(r) => &r.p.name,
            Item::Stack(s, _) => &s.name,
        }
    }
    /// The name shown.
    pub fn label(&self) -> &str {
        match self {
            Item::Solo(r) => r.p.label(),
            Item::Stack(s, _) => s.label(),
        }
    }
    pub fn rows(&self) -> &[Row] {
        match self {
            Item::Solo(r) => std::slice::from_ref(r),
            Item::Stack(_, rows) => rows,
        }
    }
    /// (containers running, containers).
    pub fn online(&self) -> (usize, usize) {
        let rows = self.rows();
        (
            rows.iter().filter(|r| r.s.state == "running").count(),
            rows.len(),
        )
    }
    pub fn cpu(&self) -> f64 {
        self.rows().iter().map(|r| r.s.cpu_pct).sum()
    }
    pub fn mem(&self) -> u64 {
        self.rows().iter().map(|r| r.s.mem_used).sum()
    }
    /// Search: the project's name or description, or one of its containers' name or image.
    pub fn matches(&self, term: &str) -> bool {
        let hit = |r: &Row| {
            r.p.name.contains(term)
                || r.p.title.to_lowercase().contains(term)
                || r.p.image.to_lowercase().contains(term)
        };
        match self {
            Item::Solo(r) => hit(r),
            Item::Stack(s, rows) => {
                s.name.contains(term)
                    || s.title.to_lowercase().contains(term)
                    || s.description.to_lowercase().contains(term)
                    || rows.iter().any(hit)
            }
        }
    }
    /// Its entry container (a project of one container: itself).
    pub fn entry(&self) -> Option<&Row> {
        match self {
            Item::Solo(r) => Some(r),
            Item::Stack(s, rows) => {
                let members: Vec<Project> = rows.iter().map(|r| r.p.clone()).collect();
                let e = db::stack_entry(s, &members)?;
                rows.iter().find(|r| r.p.name == e.name)
            }
        }
    }
    pub fn public(&self) -> bool {
        match self {
            Item::Solo(r) => r.p.public,
            Item::Stack(..) => self.entry().is_some_and(|e| e.p.public),
        }
    }
}

/// Groups the containers of the list by project: a container of a project this profile sees
/// goes in its project's item, the others stay alone. Each project's containers come by role
/// (entry first, data last). Projects with no container left still show (to delete them).
pub fn group(rows: Vec<Row>, stacks: &[db::Stack]) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut grouped: HashMap<String, Vec<Row>> = HashMap::new();
    for r in rows {
        match r
            .p
            .stack
            .as_deref()
            .filter(|s| stacks.iter().any(|x| x.name == *s))
        {
            Some(s) => grouped.entry(s.to_string()).or_default().push(r),
            None => items.push(Item::Solo(r)),
        }
    }
    for s in stacks {
        let mut members = grouped.remove(&s.name).unwrap_or_default();
        sort_members(s, &mut members);
        items.push(Item::Stack(s.clone(), members));
    }
    items
}

/// Order of a project's containers: the entry first, whatever it is (an admin page can be the
/// project's address), then by role and name.
fn member_key(p: &Project, entry: Option<&str>) -> (bool, u8, String) {
    (
        entry != Some(p.name.as_str()),
        Role::of(p, entry).rank(),
        p.short_name().to_string(),
    )
}

fn sort_members(s: &db::Stack, rows: &mut [Row]) {
    let members: Vec<Project> = rows.iter().map(|r| r.p.clone()).collect();
    let entry = db::stack_entry(s, &members).map(|e| e.name);
    rows.sort_by_key(|r| member_key(&r.p, entry.as_deref()));
}

/// The containers of a project that this profile sees, in the order of its pages, and its entry.
pub fn members_of(ctx: &Ctx, s: &db::Stack) -> (Vec<Project>, Option<String>) {
    let mut members: Vec<Project> = ctx
        .projects
        .iter()
        .filter(|p| p.stack.as_deref() == Some(s.name.as_str()))
        .cloned()
        .collect();
    let entry = db::stack_entry(s, &members).map(|e| e.name);
    members.sort_by_key(|p| member_key(p, entry.as_deref()));
    (members, entry)
}

/// Where a container sits in its project, for the switcher: « 2 sur 5 » / « 2 of 5 ».
fn position(i: usize, total: usize) -> String {
    if crate::i18n::en() {
        format!("{i} of {total}")
    } else {
        format!("{i} sur {total}")
    }
}

/// Title of a container's page, in a project of several: « projet / conteneur ▾ ». The project's
/// name leads back to it; the container's opens the list of the project's containers (icon,
/// role, live state). `sub` is the section shown (« /logs »…): every link keeps it.
pub fn container_switcher(ctx: &Ctx, s: &db::Stack, current: &Project, sub: &str) -> Markup {
    switcher(ctx, s, Some(current), sub)
}

/// The same selector on the project's own page: « projet / Tout le projet ▾ ».
pub fn project_switcher(ctx: &Ctx, s: &db::Stack, sub: &str) -> Markup {
    switcher(ctx, s, None, sub)
}

/// « projet / … ▾ »: `current` is the container shown, none on the project's page.
fn switcher(ctx: &Ctx, s: &db::Stack, current: Option<&Project>, sub: &str) -> Markup {
    let (members, entry) = members_of(ctx, s);
    let n = &s.name;
    let role_of = |p: &Project| Role::of(p, entry.as_deref());
    let at = current.and_then(|c| members.iter().position(|p| p.name == c.name));
    html! {
        div.csw {
            a.csw-proj href={"/stacks/" (n) (sub)} title=[current.map(|_| "Retour au projet")] {
                (ctx.avatar(n, "sm", None))
                span { (s.label()) }
            }
            span.csw-slash aria-hidden="true" { "/" }
            details.pmore.csw-pick {
                summary.cpick aria-label="Changer de conteneur" title="Changer de conteneur" {
                    @if let Some(c) = current {
                        span.cic { (icon(container_icon(ctx, c, role_of(c)))) }
                        span.cpick-n { (c.short_label()) }
                    } @else {
                        span.cic { (icon("grid")) }
                        span.cpick-n { "Tout le projet" }
                    }
                    (icon_c("chevron-down", "sm"))
                }
                div.pmenu.cmenu role="menu" aria-label="Conteneurs du projet" {
                    a class={"pmi up" @if current.is_none() { " on" }} role="menuitem" href={"/stacks/" (n) (sub)} aria-current=[current.is_none().then_some("page")] { (icon_c("grid", "sm")) "Tout le projet" }
                    div.cmenu-sep {}
                    @for p in &members {
                        @let on = current.is_some_and(|c| p.name == c.name);
                        @let state = crate::ops::shown_state(&ctx.st, &p.name, &ctx.status(&p.name).state);
                        a class={"pmi" @if on { " on" }} role="menuitem" href={"/projects/" (p.name) (sub)} aria-current=[on.then_some("page")] title=(p.name) {
                            span.cic { (icon(container_icon(ctx, p, role_of(p)))) }
                            span.cmenu-n { (p.short_label()) }
                            small { (role_of(p).label()) }
                            span class={"dot " (state)} data-live={(p.name) ":dot"} {}
                        }
                    }
                    @if ctx.profile.admin {
                        div.cmenu-sep {}
                        a.pmi.up role="menuitem" href={"/stacks/" (n) "/add"} { (icon_c("plus", "sm")) "Ajouter un conteneur" }
                    }
                }
            }
            @if let Some(i) = at { span.csw-pos { (position(i + 1, members.len())) } }
        }
    }
}

/// "n/m en ligne" pill class: all, some, none running.
pub fn online_class(on: usize, total: usize) -> &'static str {
    if total > 0 && on == total {
        "running"
    } else if on > 0 {
        "restarting"
    } else {
        "exited"
    }
}

/// "3 conteneurs" / "3 containers": a number and its word, built in each language (French
/// keeps 0 and 1 singular).
pub fn n_of(n: usize, fr: (&str, &str), en: (&str, &str)) -> String {
    if crate::i18n::en() {
        format!("{n} {}", if n == 1 { en.0 } else { en.1 })
    } else {
        format!("{n} {}", if n > 1 { fr.1 } else { fr.0 })
    }
}

pub fn n_containers(n: usize) -> String {
    n_of(n, ("conteneur", "conteneurs"), ("container", "containers"))
}

fn live_key(stack: &str, k: &str) -> String {
    format!("stack:{stack}:{k}")
}

/// Selection box of a project of several containers for the bulk bar.
fn pick(ctx: &Ctx, name: &str) -> Markup {
    html! {
        @if ctx.profile.manages(name) {
            label.psel title={"Sélectionner " (name)} {
                input type="checkbox" name="names" value=(name) form="bulk" data-pick aria-label={"Sélectionner " (name)};
                span {}
            }
        }
    }
}

/// The project's address, when its entry container has one.
fn url_of(ctx: &Ctx, s: &db::Stack, rows: &[Row]) -> Option<String> {
    let members: Vec<Project> = rows.iter().map(|r| r.p.clone()).collect();
    let entry = db::stack_entry(s, &members);
    proxy::stack_url(&ctx.st, &s.name, entry.as_ref())
}

fn host_of(url: &str) -> &str {
    url.split("://").nth(1).unwrap_or(url)
}

fn crow(ctx: &Ctx, r: &Row, entry: Option<&str>) -> Markup {
    let n = &r.p.name;
    let role = Role::of(&r.p, entry);
    let state = crate::ops::shown_state(&ctx.st, n, &r.s.state);
    html! {
        div.crow data-ctx=(super::ctxmenu::key_container(n)) {
            span.cic title=(role.label()) { (icon(container_icon(ctx, &r.p, role))) }
            span.nm { (r.p.short_label()) " " span { (image_short(&r.p.image)) } }
            span.st {
                span class={"dot " (state)} data-live={(n) ":dot"} {}
                @if r.s.state == "running" { "en ligne" }
                @else if let Some(c) = r.d.exit_code.filter(|c| *c != 0 && r.s.state == "exited") { "code " (c) }
                @else { (state_label(&state).to_lowercase()) }
            }
            span.v { @if r.s.state == "running" { span data-live={(n) ":mem"} { (mb(r.s.mem_used)) } " Mo" } @else { "—" } }
        }
    }
}

/// Card of a project of several containers on the projects page (maquette 1).
pub fn list_card(ctx: &Ctx, s: &db::Stack, rows: &[Row], back: &str) -> Markup {
    let n = &s.name;
    let base = format!("/stacks/{n}");
    let (on, total) = (
        rows.iter().filter(|r| r.s.state == "running").count(),
        rows.len(),
    );
    let url = url_of(ctx, s, rows);
    let members: Vec<Project> = rows.iter().map(|r| r.p.clone()).collect();
    let entry = db::stack_entry(s, &members);
    let entry_name = entry.as_ref().map(|e| e.name.clone());
    let entry_running = entry.as_ref().is_some_and(|e| {
        rows.iter()
            .any(|r| r.p.name == e.name && r.s.state == "running")
    });
    let manages = ctx.profile.manages(n);
    let (mem_max, cpus) = stacks::allotted(&ctx.st, &members);
    let used: u64 = rows.iter().map(|r| mb(r.s.mem_used)).sum();
    let cpu: f64 = rows.iter().map(|r| r.s.cpu_pct).sum();
    // Against the limits its containers were given (as /live/stats does).
    let cpu_max = cpus * 100.0;
    let (domains, routes) = {
        let c = ctx.st.db.lock().unwrap();
        (
            rows.iter()
                .map(|r| db::domains_of(&c, &r.p.name).len())
                .sum::<usize>(),
            db::routes_of(&c, n).len(),
        )
    };
    let exposed = rows
        .iter()
        .filter(|r| r.p.first_http().is_some() && r.p.auto_domain)
        .count();
    let addresses = exposed + routes;
    let started = rows
        .iter()
        .filter(|r| r.s.state == "running")
        .filter_map(|r| r.d.started_at)
        .min();
    const SHOWN: usize = 3;
    html! {
        article.card.pcard.lift.ptint.scard style={"--pc:" (ctx.color(n))} data-ctx=(super::ctxmenu::key_stack(n)) {
            (super::ctxmenu::stack(ctx, s, rows, url.as_deref(), back))
            @for r in rows {
                @let own = r.p.first_http().and_then(|_| proxy::auto_url(&ctx.st, &r.p, None));
                @let own = if entry_name.as_deref() == Some(r.p.name.as_str()) { url.clone().or(own) } else { own };
                (super::ctxmenu::container(ctx, r, Role::of(&r.p, entry_name.as_deref()), own.as_deref(), back))
            }
            (pick(ctx, n))
            a.ptop href=(base) aria-label={"Aperçu de " (s.label())} {
                div.hd {
                    (ctx.avatar(n, "", None))
                    div.t {
                        span.nm { (s.label()) }
                        @if let Some(u) = url.as_ref().filter(|_| entry_running) { span.paddr.web { (host_of(u)) } }
                        @else { span.paddr { @if s.label() != n.as_str() { (n) " · " } (n_containers(total)) } }
                    }
                    @if on == total && total > 0 {
                        span.agg title={(on) "/" (total) " en ligne"} { span.segbar { @for _ in 0..total.min(8) { i {} } } (on) "/" (total) }
                    } @else {
                        span class={"pill " (online_class(on, total))} { (on) "/" (total) " en ligne" }
                    }
                }
                @if !s.description.is_empty() { p.pdesc { (s.description) } }
                @if on > 0 {
                    div.gauges {
                        div.g {
                            div.row { span { "CPU" } b data-live=(live_key(n, "cpu")) { (format!("{cpu:.1} %")) } }
                            (bar(pct(cpu, cpu_max), Some(live_key(n, "cpubar")), ""))
                        }
                        div.g {
                            div.row { span { "RAM" } b { span data-live=(live_key(n, "mem")) { (used) } span.dim { " / " (mem_max) " Mo" } } }
                            (bar(pct(used as f64, mem_max as f64), Some(live_key(n, "membar")), ""))
                        }
                    }
                }
                @if !rows.is_empty() {
                    // Past three containers, the list scrolls (three rows and a half show).
                    div class=(if rows.len() > SHOWN { "cstack scroll" } else { "cstack" }) {
                        @for r in rows { (crow(ctx, r, entry_name.as_deref())) }
                    }
                } @else {
                    p.stopnote { "Aucun conteneur" }
                }
                div.chips {
                    @if entry.as_ref().is_some_and(|e| e.first_http().is_some()) {
                        @if entry.as_ref().is_some_and(|e| e.public) { span.chip.pub { (icon_c("globe", "sm")) "Public" } } @else { span.chip { (icon_c("lock", "sm")) "Privé" } }
                    }
                    @if addresses > 0 { span.chip.mono { (n_of(addresses, ("adresse", "adresses"), ("address", "addresses"))) } }
                    @if domains > 0 { span.chip.mono { "+" (n_of(domains, ("domaine", "domaines"), ("domain", "domains"))) } }
                    @if let Some(t) = started {
                        @let up = crate::timefmt::duration(db::now() - t);
                        span.up title={"En ligne depuis " (up)} { (icon_c("clock", "sm")) (up) }
                    }
                }
            }
            div.ft {
                @if let Some(u) = url.as_ref().filter(|_| entry_running) { a.btn.sm href=(u) target="_blank" rel="noopener" { "Ouvrir le site" } }
                @if on == 0 && total > 0 && manages {
                    form.inline method="post" action={(base) "/start"} { input type="hidden" name="back" value=(back); button.btn.sm.primary { (icon_c("play", "sm")) "Tout démarrer" } }
                }
                a.btn.sm.ghost href={(base) "/logs"} { "Journaux" }
                @if ctx.profile.admin { a.btn.sm.ghost.hide-m href={(base) "/add"} title="Ajouter un conteneur" { (icon_c("plus", "sm")) "Conteneur" } }
                @if manages && on > 0 {
                    form.inline.end method="post" action={(base) "/restart"} {
                        input type="hidden" name="back" value=(back);
                        button.icon-btn.sm type="submit" title="Tout redémarrer" aria-label={"Tout redémarrer " (n)} { (icon("refresh")) }
                    }
                }
            }
        }
    }
}

/// Rows of a project of several containers in the projects table: the project, then its
/// containers set in.
pub fn table_rows(ctx: &Ctx, s: &db::Stack, rows: &[Row], back: &str, select: bool) -> Markup {
    let n = &s.name;
    let base = format!("/stacks/{n}");
    let (on, total) = (
        rows.iter().filter(|r| r.s.state == "running").count(),
        rows.len(),
    );
    let url = url_of(ctx, s, rows);
    let members: Vec<Project> = rows.iter().map(|r| r.p.clone()).collect();
    let entry = db::stack_entry(s, &members).map(|e| e.name);
    let used: u64 = rows.iter().map(|r| mb(r.s.mem_used)).sum();
    let cpu: f64 = rows.iter().map(|r| r.s.cpu_pct).sum();
    let (mem_max, _) = stacks::allotted(&ctx.st, &members);
    let manages = ctx.profile.manages(n);
    html! {
        tr.srow {
            @if select { td.psel-c { (pick(ctx, n)) } }
            td { a.cell-p href=(base) { (ctx.avatar(n, "", None)) span { b { (s.label()) } span.mono { (n_containers(total)) } } } }
            td { span class={"pill " (online_class(on, total))} { (on) "/" (total) " en ligne" } }
            td.num.mono { span data-live=(live_key(n, "cpu")) { @if on > 0 { (format!("{cpu:.1} %")) } @else { "—" } } }
            td.hide-m {
                div.mem {
                    span.mono { span data-live=(live_key(n, "mem")) { (used) } " / " (mem_max) " Mo" }
                    (bar(pct(used as f64, mem_max as f64), Some(live_key(n, "membar")), ""))
                }
            }
            td.hide-m { @if let Some(u) = url.as_ref().filter(|_| on > 0) { a.link.mono href=(u) target="_blank" style="font-size:12px" { (host_of(u)) " ↗" } } @else { span.dim { "—" } } }
            td {
                div.row.tight.end {
                    @if manages && on > 0 {
                        form.inline method="post" action={(base) "/restart"} { input type="hidden" name="back" value=(back); button.btn.sm { "Tout redémarrer" } }
                    } @else if manages && total > 0 {
                        form.inline method="post" action={(base) "/start"} { input type="hidden" name="back" value=(back); button.btn.sm.primary { "Tout démarrer" } }
                    }
                    a.btn.sm href=(base) { "Ouvrir" }
                }
            }
        }
        @for r in rows {
            @let role = Role::of(&r.p, entry.as_deref());
            tr.sub {
                @if select { td.psel-c {} }
                td { a.cell-p href={"/projects/" (r.p.name)} { span.cic title=(role.label()) { (icon(container_icon(&ctx, &r.p, role))) } span { b { (r.p.short_label()) } span.mono { (image_short(&r.p.image)) } } } }
                td { (state_pill(ctx, &r.p.name, &r.s.state)) }
                td.num.mono { span data-live={(r.p.name) ":cpu"} { @if r.s.state == "running" { (format!("{:.1} %", r.s.cpu_pct)) } @else { "—" } } }
                td.hide-m { (super::projects::mem_cell(ctx, r)) }
                td.hide-m { (super::projects::access_cell(ctx, r)) }
                td { (super::projects::row_actions(ctx, r, back)) }
            }
        }
    }
}

/// Banner of a stack imported before projects held several containers: one button groups it
/// (never on its own).
pub fn former_pile(pile: &str, names: &[String]) -> Markup {
    html! {
        div.alert.info.pile {
            (icon("info"))
            div {
                @if crate::i18n::en() { b { "The “" (pile) "” stack is still " (names.len()) " linked projects" } }
                @else { b { "La pile « " (pile) " » est encore en " (names.len()) " projets liés" } }
                " (" (names.join(", ")) "). Regroupe-les en un seul projet : les conteneurs, volumes et adresses restent les mêmes."
            }
            form.inline method="post" action="/stacks" {
                input type="hidden" name="back" value="/projects";
                input type="hidden" name="name" value=(pile);
                @for n in names { input type="hidden" name="names" value=(n); }
                button.btn.sm { "Regrouper" }
            }
        }
    }
}

// ---------- The project's page ----------

pub struct View {
    pub stack: db::Stack,
    /// Its containers, by role.
    pub rows: Vec<Row>,
    pub entry: Option<Project>,
    pub url: Option<String>,
}

impl View {
    fn members(&self) -> Vec<Project> {
        self.rows.iter().map(|r| r.p.clone()).collect()
    }
    fn entry_name(&self) -> Option<&str> {
        self.entry.as_ref().map(|e| e.name.as_str())
    }
    fn online(&self) -> (usize, usize) {
        (
            self.rows.iter().filter(|r| r.s.state == "running").count(),
            self.rows.len(),
        )
    }
    fn short_of(&self, container: &str) -> String {
        self.rows
            .iter()
            .find(|r| r.p.name == container)
            .map(|r| r.p.short_name().to_string())
            .unwrap_or_else(|| container.to_string())
    }
}

fn row_of(ctx: &Ctx, p: Project, d: docker::Detail) -> Row {
    let mut s = if d.state == "running" {
        ctx.status(&p.name)
    } else {
        Status::default()
    };
    s.state = d.state.clone();
    if s.mem_limit == 0 {
        s.mem_limit = p.memory_mb.unwrap_or(ctx.default_mb()) as u64 * 1_048_576;
    }
    Row { p, s, d }
}

async fn load(ctx: &Ctx, name: &str) -> Result<View, Response> {
    let stack = ctx
        .stacks
        .iter()
        .find(|s| s.name == name)
        .cloned()
        .ok_or_else(|| Oops::project(name).in_app(ctx))?;
    let members: Vec<Project> = ctx
        .projects
        .iter()
        .filter(|p| p.stack.as_deref() == Some(name))
        .cloned()
        .collect();
    let details = futures_util::future::join_all(
        members
            .iter()
            .map(|p| docker::detail(&ctx.st.docker, &p.name)),
    )
    .await;
    let mut rows: Vec<Row> = members
        .into_iter()
        .zip(details)
        .map(|(p, d)| row_of(ctx, p, d))
        .collect();
    sort_members(&stack, &mut rows);
    let entry = db::stack_entry(
        &stack,
        &rows.iter().map(|r| r.p.clone()).collect::<Vec<_>>(),
    );
    let url = proxy::stack_url(&ctx.st, name, entry.as_ref());
    Ok(View {
        stack,
        rows,
        entry,
        url,
    })
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Overview,
    Network,
    Files,
    Volumes,
    Terminal,
    Logs,
    Settings,
}

impl Tab {
    fn path(self) -> &'static str {
        match self {
            Tab::Overview => "",
            Tab::Network => "/network",
            Tab::Files => "/files",
            Tab::Volumes => "/volumes",
            Tab::Terminal => "/terminal",
            Tab::Logs => "/logs",
            Tab::Settings => "/settings",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Aperçu",
            Tab::Network => "Réseau",
            Tab::Files => "Fichiers",
            Tab::Volumes => "Volumes",
            Tab::Terminal => "Terminal",
            Tab::Logs => "Journaux",
            Tab::Settings => "Paramètres",
        }
    }
}

fn back_field(v: &str) -> Markup {
    html! { input type="hidden" name="back" value=(v); }
}

/// Header + tabs of the project's page, around a tab's body.
fn frame(ctx: &Ctx, v: &View, tab: Tab, body: Markup) -> Markup {
    let n = &v.stack.name;
    let base = format!("/stacks/{n}");
    let here = format!("{base}{}", tab.path());
    let (on, total) = v.online();
    let manage = ctx.profile.manages(n);
    let started = v
        .rows
        .iter()
        .filter(|r| r.s.state == "running")
        .filter_map(|r| r.d.started_at)
        .min();
    let entry_running = v.entry.as_ref().is_some_and(|e| {
        v.rows
            .iter()
            .any(|r| r.p.name == e.name && r.s.state == "running")
    });
    let tabs = [
        Tab::Overview,
        Tab::Network,
        Tab::Files,
        Tab::Volumes,
        Tab::Terminal,
        Tab::Logs,
        Tab::Settings,
    ];
    let head = html! {
        div.phero-wrap {
            (project_switcher(ctx, &v.stack, tab.path()))
            section.phero.proj {
                div.phero-top {
                    (ctx.avatar(n, "phero-av", None))
                    div.phero-t {
                        span.kind.proj { (icon_c("box", "sm")) "Projet" }
                        div.phero-name {
                            h1 { (v.stack.label()) }
                            span class={"pill " (online_class(on, total))} { (on) "/" (total) " en ligne" }
                            @if let Some(e) = v.entry.as_ref().filter(|e| e.first_http().is_some()) {
                                @if e.public { span.pill.public { (icon_c("globe", "sm")) "Public" } } @else { span.pill.private { (icon_c("lock", "sm")) "Privé" } }
                            }
                            @if !manage { span.tag { "lecture seule" } }
                        }
                        @if !v.stack.description.is_empty() { p.phero-desc { (v.stack.description) } }
                        div.phero-meta {
                            @if v.stack.label() != n.as_str() { span.mono title="Identifiant" { (n) } span { "·" } }
                            @if let Some(u) = &v.url { a.link href=(u) target="_blank" rel="noopener" { (host_of(u)) " ↗" } span { "·" } }
                            span { (n_containers(total)) }
                            span { "·" }
                            span { "réseau " span.mono { (docker::stack_network(n)) } }
                            @if let Some(t) = started { span { "· démarré " (ago(t)) } }
                        }
                    }
                    div.phero-acts {
                        @if let Some(u) = v.url.as_ref().filter(|_| entry_running) { a.btn.primary href=(u) target="_blank" rel="noopener" { (icon_c("external", "sm")) "Ouvrir" } }
                        @if manage {
                            @if on > 0 {
                                form.inline method="post" action={(base) "/restart"} { (back_field(&here)) button.btn { (icon_c("restart", "sm")) "Tout redémarrer" } }
                            }
                            @if on < total {
                                form.inline method="post" action={(base) "/start"} { (back_field(&here)) button class={"btn" @if on == 0 { " primary" }} { (icon_c("play", "sm")) "Tout démarrer" } }
                            }
                            @if on > 0 {
                                form.inline method="post" action={(base) "/stop"} data-confirm={"Arrêter tous les conteneurs de " (n) " ?"} data-confirm-body="Ils s'arrêtent tous, leurs fichiers restent. Les adresses du projet affichent « Projet arrêté » jusqu'au redémarrage." data-tone="neutral" data-confirm-ok="Tout arrêter" {
                                    (back_field(&here)) button.btn.danger-outline { (icon_c("stop", "sm")) "Tout arrêter" }
                                }
                            }
                            details.pmore {
                                summary.icon-btn.lg title="Plus d'actions" aria-label="Plus d'actions" { (icon("dots")) }
                                div.pmenu role="menu" {
                                    form.inline method="post" action={(base) (if v.stack.pinned { "/unpin" } else { "/pin" })} {
                                        (back_field(&here))
                                        button.pmi role="menuitem" { (icon_c("pin", "sm")) @if v.stack.pinned { "Retirer de la barre" } @else { "Épingler dans la barre" } }
                                    }
                                    @if ctx.profile.admin {
                                        a.pmi role="menuitem" href={(base) "/add"} { (icon_c("plus", "sm")) "Ajouter un conteneur" }
                                        a.pmi role="menuitem" href={"/audit?project=" (n)} { (icon_c("list", "sm")) "Journal des actions" }
                                        a.pmi role="menuitem" href={(base) "/settings#danger"} { (icon_c("alert", "sm")) "Séparer ou supprimer" }
                                    }
                                }
                            }
                        }
                    }
                }
                nav.ptabs aria-label="Sections du projet" {
                    @for t in tabs.into_iter().filter(|t| *t != Tab::Settings || manage) {
                        a class=[(t == tab).then_some("on")] href={(base) (t.path())} aria-current=[(t == tab).then_some("page")] { (t.label()) }
                    }
                }
            }
        }
    };
    let mut crumbs = vec![
        ("DevHub".to_string(), Some("/".to_string())),
        ("Projets".into(), Some("/projects".into())),
        (v.stack.label().to_string(), Some(base.clone())),
    ];
    if tab != Tab::Overview {
        crumbs.push((tab.label().into(), None));
    }
    render(
        ctx,
        Shell {
            title: v.stack.label(),
            nav: Nav::Project(n),
            crumbs,
            actions: html! {},
        },
        html! {
            div.ptint.spage style={"--pc:" (ctx.color(n))} data-project={"stacks/" (n)} { (head) div #pbody class=[(!manage).then_some("ro")] { (body) } }
        },
    )
}

/// What a container's card says about its address: the project's, its subdomain, its
/// paths, or private.
fn address(ctx: &Ctx, v: &View, routes: &[db::Route], r: &Row) -> Markup {
    let is_entry = v.entry_name() == Some(r.p.name.as_str());
    let paths: Vec<&db::Route> = routes.iter().filter(|x| x.project == r.p.name).collect();
    let own = if is_entry {
        v.url.clone()
    } else {
        r.p.first_http()
            .and_then(|_| proxy::auto_url(&ctx.st, &r.p, None))
    };
    html! {
        @if let Some(u) = &own {
            a href=(u) target="_blank" rel="noopener" { (host_of(u)) }
        } @else if let (Some(route), Some(u)) = (paths.first(), &v.url) {
            a href={(u) (route.path)} target="_blank" rel="noopener" { (host_of(u)) (route.path) }
        } @else if let Some(m) = r.p.public_ports().next() {
            (proxy::public_address(&ctx.st, m))
        } @else if r.p.ports.is_empty() {
            span.dim { "privée, aucun port" }
        } @else {
            span.dim { "privée" }
        }
        @if own.is_some() && !paths.is_empty() { span.dim { " +" (n_of(paths.len(), ("chemin", "chemins"), ("path", "paths"))) } }
    }
}

/// Container card of the project's page (maquette 2).
fn ccard(ctx: &Ctx, v: &View, wires: &[Wire], routes: &[db::Route], r: &Row) -> Markup {
    let n = &r.p.name;
    let cbase = format!("/projects/{n}");
    let here = format!("/stacks/{}", v.stack.name);
    let role = Role::of(&r.p, v.entry_name());
    let running = r.s.state == "running";
    let manages = ctx.profile.manages(n);
    let joins: Vec<String> = dedup(
        wires
            .iter()
            .filter(|w| w.from == *n)
            .map(|w| v.short_of(&w.to)),
    );
    let used_by: Vec<String> = dedup(
        wires
            .iter()
            .filter(|w| w.to == *n)
            .map(|w| v.short_of(&w.from)),
    );
    let vars: Vec<String> = dedup(
        wires
            .iter()
            .filter(|w| w.to == *n)
            .filter_map(|w| w.var.clone()),
    );
    let mem_max = mb(r.s.mem_limit);
    let mem_used = mb(r.s.mem_used);
    let cpu_max = r.p.cpus.unwrap_or(ctx.default_cpus()) * 100.0;
    let state = crate::ops::shown_state(&ctx.st, n, &r.s.state);
    let own = if v.entry_name() == Some(n.as_str()) {
        v.url.clone()
    } else {
        r.p.first_http()
            .and_then(|_| proxy::auto_url(&ctx.st, &r.p, None))
    };
    html! {
        article.ccard id={"c-" (r.p.short_name())} data-ctx=(super::ctxmenu::key_container(n)) {
            (super::ctxmenu::container(ctx, r, role, own.as_deref(), &here))
            div.hd {
                (icon_picker(ctx, &r.p, role, "lg", &format!("{here}#c-{}", r.p.short_name())))
                div.t { a href=(cbase) { b { (r.p.short_label()) } } span { (image_short(&r.p.image)) " · " (docker::container_name(n)) } }
                span class={"pill bare " (state)} data-live={(n) ":state"} { (state_label(&state)) }
            }
            div.bd {
                div.row.tight {
                    span.role { (role.label()) }
                    @if v.entry_name() == Some(n.as_str()) { span.tag.accent { "entrée du projet" } }
                    @if let Some(b) = &r.p.build { span.tag.mono title=(b.repo) { "git" @if let Some(g) = b.git_ref.as_deref() { " · " (g) } } }
                }
                dl.kv {
                    dt { "Adresse" } dd { (address(ctx, v, routes, r)) }
                    @if let Some(port) = net_port(&r.p) { dt { "Réseau" } dd { (r.p.short_name()) ":" (port) } }
                    @if r.p.ports.is_empty() && !r.p.command.is_empty() { dt { "Commande" } dd title=(r.p.command.join(" ")) { (r.p.command.join(" ")) } }
                    @if !joins.is_empty() { dt { "Joint" } dd { (joins.join(", ")) } }
                    @if !used_by.is_empty() { dt { "Utilisé par" } dd { (used_by.join(", ")) @if !vars.is_empty() { " · " (vars.join(", ")) } } }
                }
                @if running {
                    div.gauges {
                        div.g {
                            div.row { span { "CPU" } b data-live={(n) ":cpu"} { (format!("{:.1} %", r.s.cpu_pct)) } }
                            (bar(pct(r.s.cpu_pct, cpu_max), Some(format!("{n}:cpubar")), ""))
                        }
                        div.g {
                            div.row { span { "RAM" } b { span data-live={(n) ":mem"} { (mem_used) } " / " span data-live={(n) ":memmax"} { (mem_max) } " Mo" } }
                            (bar(pct(mem_used as f64, mem_max as f64), Some(format!("{n}:membar")), ""))
                        }
                    }
                } @else if r.s.state == "absent" {
                    (build_note(ctx, n))
                } @else {
                    p.stopnote {
                        "Arrêté"
                        @if let Some(t) = r.d.finished_at { " " (ago(t)) }
                        @if let Some(c) = r.d.exit_code.filter(|c| *c != 0) { " · code " span.err { (c) } }
                        @if r.d.oom_killed { " · " span.dim { "mémoire saturée" } }
                    }
                }
            }
            div.ft {
                a.btn.sm.ghost href={(cbase) "/logs"} { "Journaux" }
                @if running && (r.p.is_service() || ctx.profile.shell(n)) { a.btn.sm.ghost href={(cbase) "/terminal"} { "Terminal" } }
                @if r.p.is_database() { a.btn.sm.ghost href=(cbase) { "Connexion" } }
                @else if manages { a.btn.sm.ghost href={(cbase) "/settings#env"} { "Variables" } }
                @if manages {
                    @if running {
                        form.inline.end method="post" action={(cbase) "/restart"} { (back_field(&here)) button.icon-btn.sm type="submit" title="Redémarrer" aria-label={"Redémarrer " (r.p.short_label())} { (icon("refresh")) } }
                    } @else if r.s.state == "absent" {
                        span.end { (build_button(ctx, n, &here, "sm")) }
                    } @else {
                        form.inline.end method="post" action={(cbase) "/start"} { (back_field(&here)) button.btn.sm.primary { (icon_c("play", "sm")) "Démarrer" } }
                    }
                }
                a.icon-btn.sm.bare class=[(!manages).then_some("end")] href=(cbase) title="Ouvrir la page du conteneur" aria-label={"Page du conteneur " (r.p.short_label())} { (icon("arrow-right")) }
            }
        }
    }
}

fn dedup(it: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for x in it {
        if !v.contains(&x) {
            v.push(x);
        }
    }
    v
}

/// The project's containers as a table ("Liste" view of the overview).
fn ctable(ctx: &Ctx, v: &View, routes: &[db::Route]) -> Markup {
    html! {
        table.tbl.cards.ctbl {
            thead { tr { th { "Conteneur" } th { "Rôle" } th { "État" } th.num { "CPU" } th { "Mémoire" } th { "Adresse" } } }
            tbody {
                @for r in &v.rows {
                    @let role = Role::of(&r.p, v.entry_name());
                    tr {
                        td { a.cell-p href={"/projects/" (r.p.name)} { span.cic { (icon(container_icon(&ctx, &r.p, role))) } span { b { (r.p.short_label()) } span.mono { (image_short(&r.p.image)) } } } }
                        td { span.role { (role.label()) } }
                        td { (state_pill(ctx, &r.p.name, &r.s.state)) }
                        td.num.mono { span data-live={(r.p.name) ":cpu"} { @if r.s.state == "running" { (format!("{:.1} %", r.s.cpu_pct)) } @else { "—" } } }
                        td { (super::projects::mem_cell(ctx, r)) }
                        td.mono.addr { (address(ctx, v, routes, r)) }
                    }
                }
            }
        }
    }
}

/// Plafond form (RAM and CPU of the whole project; empty = none).
fn caps_form(v: &View, back: &str) -> Markup {
    let n = &v.stack.name;
    html! {
        form.row.caps method="post" action={"/stacks/" (n) "/resources"} {
            (back_field(back))
            label.field { span.lbl { "Plafond RAM (Mo)" } input.mono-input name="memory_mb" inputmode="numeric" placeholder="aucun" value=[v.stack.memory_mb]; }
            label.field { span.lbl { "Plafond CPU (vCPU)" } input.mono-input name="cpus" inputmode="decimal" placeholder="aucun" value=[v.stack.cpus]; }
            button.btn { "Enregistrer le plafond" }
        }
    }
}

fn resources_card(ctx: &Ctx, v: &View, manage: bool, back: &str) -> Markup {
    let n = &v.stack.name;
    let members = v.members();
    let (mem, cpus) = stacks::allotted(&ctx.st, &members);
    let hue = ctx.hue(n);
    let mem_scale = v.stack.memory_mb.unwrap_or(mem).max(1) as f64;
    // Without a ceiling, the CPUs are measured against the server's.
    let cpu_scale = v.stack.cpus.unwrap_or(ctx.host.ncpu as f64);
    let limit = |p: &Project| p.memory_mb.unwrap_or_else(|| ctx.default_mb());
    let used: u64 = v.rows.iter().map(|r| mb(r.s.mem_used)).sum();
    let fmt_cpu = |c: f64| {
        format!("{c:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    html! {
        section.card.sres {
            div.card-h { h3 { "Ressources" } span.sub { "limite par conteneur, plafond du projet" } }
            div.card-b {
                div.meter {
                    div.meter-h { "Mémoire du projet" b { (mem) @if let Some(c) = v.stack.memory_mb { " / " (c) } " Mo" @if v.stack.memory_mb.is_none() { " · sans plafond" } } }
                    div.bar.thick.segs {
                        @for (i, r) in v.rows.iter().enumerate() {
                            @let w = limit(&r.p) as f64 / mem_scale * 100.0;
                            i style={"width:" (format!("{w:.1}")) "%;background:hsl(" (hue) " " (62 - (i as i64 * 8) % 32) "% " (56 - (i as i64 * 10) % 30 + 5) "%)"} title={(r.p.short_label()) " · " (limit(&r.p)) " Mo"} {}
                        }
                    }
                }
                div.meter {
                    div.meter-h { "Processeur du projet" b { (fmt_cpu(cpus)) @if let Some(c) = v.stack.cpus { " / " (fmt_cpu(c)) } " vCPU" @if v.stack.cpus.is_none() { " · sans plafond" } } }
                    @if cpu_scale > 0.0 { (bar(pct(cpus, cpu_scale), None, "")) }
                }
                div.meter {
                    div.meter-h { "Mémoire utilisée" b { span data-live=(live_key(n, "mem")) { (used) } " / " (mem) " Mo" } }
                    (bar(pct(used as f64, mem as f64), Some(live_key(n, "membar")), ""))
                }
                p.help {
                    @for (i, r) in v.rows.iter().enumerate() { @if i > 0 { " · " } (r.p.short_label()) " " (limit(&r.p)) " Mo" }
                    ". Chaque limite se change dans les Paramètres du conteneur, sans dépasser le plafond du projet."
                }
                @if manage { (caps_form(v, back)) }
            }
        }
    }
}

/// GET /stacks/{name}: Aperçu.
pub async fn overview(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let v = load(&ctx, &name).await?;
    let n = &v.stack.name;
    let base = format!("/stacks/{n}");
    let manage = ctx.profile.manages(n);
    let list = q.get("view").is_some_and(|x| x == "list");
    let routes = db::routes_of(&st.db.lock().unwrap(), n);
    let members = v.members();
    let wires = wiring(&members);
    let logs = merge_logs(&fetch_logs(&st, &v.rows, 30).await, 30);
    let shorts: Vec<&str> = v.rows.iter().map(|r| r.p.short_name()).take(3).collect();
    let followed = super::containers::followed_section(&ctx, n).await;
    let taken: Vec<&str> = v
        .rows
        .iter()
        .filter_map(|r| r.p.taken_from.as_deref())
        .collect();
    let body = html! {
        (flash(&q))
        @if let Some(c) = taken.first() {
            div style="margin-bottom:20px" { (alert("warn", html! {
                "Des conteneurs de ce projet ont été repris de la pile compose " span.mono { (c) } " : un " code { "docker compose up" } " dans cette pile les recréerait en double. Retire ces services du fichier compose."
            })) }
        }
        div.shead {
            h2 { "Conteneurs" }
            @if !shorts.is_empty() {
                span.muted.hide-m { "chacun joint les autres par son nom : " @for (i, s) in shorts.iter().enumerate() { @if i > 0 { ", " } code { (s) } } @if v.rows.len() > 3 { "…" } }
            }
            div.row.tight.end {
                div.seg.hide-m {
                    a class=[(!list).then_some("on")] href=(base) { "Cartes" }
                    a class=[list.then_some("on")] href={(base) "?view=list"} { "Liste" }
                }
                @if ctx.profile.admin { a.btn.primary href={(base) "/add"} { (icon_c("plus", "sm")) "Ajouter un conteneur" } }
            }
        }
        @if v.rows.is_empty() {
            div.card { (empty("projects", "Aucun conteneur", html! { "Ce projet n'a plus de conteneur. Ajoutes-en un, ou supprime le projet dans ses Paramètres." },
                html! { @if ctx.profile.admin { a.btn.primary href={(base) "/add"} { (icon("plus")) "Ajouter un conteneur" } } })) }
        } @else if list {
            div.card { (ctable(&ctx, &v, &routes)) }
        } @else {
            div.cgrid {
                @for r in &v.rows { (ccard(&ctx, &v, &wires, &routes, r)) }
                @if ctx.profile.admin {
                    a.ccard.add href={(base) "/add"} { (icon_c("plus", "lg")) b { "Ajouter un conteneur" } span { "front, API, cache, base, image Docker ou dépôt Git" } }
                }
            }
        }
        (followed)
        div.split.sbottom {
            section.card.slogs {
                div.card-h { h3 { "Journaux" } span.sub { "tous les conteneurs" } div.end { a.btn.sm href={(base) "/logs"} { "Tout voir" } } }
                @if logs.is_empty() { div.card-b { p.muted { "Aucune ligne pour l'instant." } } }
                @else { (log_pre(&logs, "slogs", "short")) }
            }
            (resources_card(&ctx, &v, manage, &base))
        }
    };
    Ok(frame(&ctx, &v, Tab::Overview, body))
}

/// GET /stacks/{name}/logs: every container's logs, one stream (`?c=` keeps one).
pub async fn logs(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    const TAIL: usize = 300;
    let ctx = ctx(&st, &jar)?;
    let v = load(&ctx, &name).await?;
    let base = format!("/stacks/{}/logs", v.stack.name);
    let only = q
        .get("c")
        .filter(|c| v.rows.iter().any(|r| r.p.short_name() == c.as_str()));
    let rows: Vec<Row> = v
        .rows
        .iter()
        .filter(|r| only.is_none_or(|c| r.p.short_name() == c))
        .map(|r| Row {
            p: r.p.clone(),
            s: r.s.clone(),
            d: r.d.clone(),
        })
        .collect();
    let lines = merge_logs(&fetch_logs(&st, &rows, TAIL).await, TAIL * 2);
    let errors = lines.iter().filter(|l| l.err).count();
    let body = html! {
        div.filters.slogf {
            a class={"fchip" @if only.is_none() { " on" }} href=(base) { "Tous les conteneurs" }
            @for r in &v.rows {
                @let s = r.p.short_name();
                a class={"fchip" @if only.is_some_and(|c| c == s) { " on" }} href={(base) "?c=" (s)} { span class={"dot " (r.s.state)} {} (s) }
            }
            span.spacer {}
            button.fchip.on type="button" data-logfilter="all" data-target="#slogpre" { "Tout" }
            button.fchip type="button" data-logfilter="err" data-target="#slogpre" { "Erreurs " span.n { (errors) } }
        }
        div.term {
            div.term-h {
                span { @if let Some(c) = only { (c) } @else { "tous les conteneurs" } " · " (n_of(lines.len(), ("ligne", "lignes"), ("line", "lines"))) }
                span.end { @if let Some(c) = only { @if let Some(r) = v.rows.iter().find(|r| r.p.short_name() == c.as_str()) { a.btn.sm href={"/projects/" (r.p.name) "/logs"} { "En direct" } } } }
            }
            @if lines.is_empty() { div.logs { "Aucune ligne pour l'instant." } }
            @else { (log_pre(&lines, "slogpre", "")) }
            div.term-f { span { (TAIL) " dernières lignes de chaque conteneur, triées par heure (UTC) · " (n_of(errors, ("erreur", "erreurs"), ("error", "errors"))) } }
        }
    };
    Ok(frame(&ctx, &v, Tab::Logs, body))
}

/// GET /stacks/{name}/network: who talks to whom, the addresses, the private network.
pub async fn network(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let v = load(&ctx, &name).await?;
    let n = &v.stack.name;
    let here = format!("/stacks/{n}/network");
    let manage = ctx.profile.manages(n);
    let members = v.members();
    let wires = wiring(&members);
    let (routes, domains) = {
        let c = st.db.lock().unwrap();
        let d: Vec<(String, u16, String)> = members
            .iter()
            .flat_map(|m| {
                db::domains_of(&c, &m.name)
                    .into_iter()
                    .map(|(h, p)| (h, p, m.name.clone()))
            })
            .collect();
        (db::routes_of(&c, n), d)
    };
    let scheme = if st.cfg.origin.starts_with("https") {
        "https"
    } else {
        "http"
    };
    let ip = st.cfg.ip_mode;
    let by_name = |c: &str| v.rows.iter().find(|r| r.p.name == c);
    let access = |c: &str| {
        html! {
            @if by_name(c).is_some_and(|r| r.p.public) { span.pill.public { "Public" } } @else { span.pill.private { "Privé" } }
        }
    };
    let web: Vec<&Row> = v
        .rows
        .iter()
        .filter(|r| r.p.first_http().is_some())
        .collect();
    let exposed: Vec<&Row> = web
        .iter()
        .copied()
        .filter(|r| r.p.auto_domain && v.entry_name() != Some(r.p.name.as_str()))
        .collect();
    // Containers of other projects this one's containers reach (links outside the project).
    let outside: Vec<(String, String)> = v
        .rows
        .iter()
        .flat_map(|r| {
            r.p.links
                .iter()
                .filter(|l| !members.iter().any(|m| &m.name == *l))
                .map(|l| (r.p.short_name().to_string(), l.clone()))
        })
        .collect();
    let given: Vec<(&Row, Vec<String>, Vec<String>)> = v
        .rows
        .iter()
        .filter_map(|r| {
            let ws: Vec<&Wire> = wires.iter().filter(|w| w.to == r.p.name).collect();
            (!ws.is_empty()).then(|| {
                (
                    r,
                    dedup(ws.iter().filter_map(|w| w.var.clone())),
                    dedup(ws.iter().map(|w| v.short_of(&w.from))),
                )
            })
        })
        .collect();
    let body = html! {
        (flash(&q))
        div.net {
        section.card.stalk {
            div.card-h { h3 { "Qui parle à qui" } span.sub { "les visiteurs entrent par DevHub, le reste ne sort pas du réseau du projet" } }
            div.card-b {
                div.flow data-flow {
                    div.node.edge-in { b { "Internet" } span { "visiteurs" } }
                    span.arrow.pub { "→" }
                    div.node { b { "DevHub" } span { "Caddy · HTTPS" } }
                    span.arrow.pub { "→" }
                    div.zone {
                        span.zl { (docker::stack_network(n)) }
                        div.nodes {
                            @for r in &v.rows {
                                @let role = Role::of(&r.p, v.entry_name());
                                @let public = r.p.first_http().is_some() && (v.entry_name() == Some(r.p.name.as_str()) || r.p.auto_domain || routes.iter().any(|x| x.project == r.p.name));
                                @let reach: Vec<&str> = wires.iter().filter(|w| w.from == r.p.name).map(|w| w.to.as_str()).collect();
                                div class={"node" @if public { " sel" }} tabindex="0" data-name=(r.p.name) data-to=(reach.join(" ")) {
                                    b { span class={"dot " (r.s.state)} data-live={(r.p.name) ":dot"} {} (r.p.short_label()) }
                                    span { @if let Some(p) = net_port(&r.p) { ":" (p) " · " } (role.label()) @if public { " · public" } }
                                    @let to = dedup(wires.iter().filter(|w| w.from == r.p.name).map(|w| v.short_of(&w.to)));
                                    @if !to.is_empty() { span.to { "→ " (to.join(", ")) } }
                                }
                            }
                        }
                    }
                }
            }
        }
        div.grid2.snet {
            section.card {
                div.card-h { h3 { "Adresses publiques" } span.sub { @if ip { "un port par conteneur exposé, ou un chemin" } @else { "un sous-domaine par conteneur exposé, ou un chemin" } } }
                div.tbl-wrap {
                    table.tbl {
                        thead { tr { th { "Adresse" } th { "Vers" } th { "Accès" } th.num { span.sr { "Actions" } } } }
                        tbody {
                            @if let (Some(u), Some(e)) = (&v.url, &v.entry) {
                                tr { td.mono { a.link href=(u) target="_blank" rel="noopener" { (host_of(u)) } " " span.tag { "projet" } } td.mono { (e.short_name()) ":" (e.first_http().map(|m| m.container).unwrap_or(0)) } td { (access(&e.name)) } td {} }
                            }
                            @for r in &exposed {
                                @if let Some(u) = proxy::auto_url(&st, &r.p, None) {
                                    tr { td.mono { a.link href=(u) target="_blank" rel="noopener" { (host_of(&u)) } } td.mono { (r.p.short_name()) ":" (r.p.first_http().map(|m| m.container).unwrap_or(0)) } td { (access(&r.p.name)) } td {} }
                                }
                            }
                            @for rt in &routes {
                                tr {
                                    td.mono { @if let Some(u) = &v.url { a.link href={(u) (rt.path)} target="_blank" rel="noopener" { (host_of(u)) (rt.path) } } @else { (rt.path) } " " span.tag { "chemin" } }
                                    td.mono { (v.short_of(&rt.project)) ":" (rt.port) @if rt.strip { span.dim title="Le chemin est retiré avant d'arriver au conteneur" { " (sans " (rt.path) ")" } } }
                                    td { (access(v.entry_name().unwrap_or(&rt.project))) }
                                    td.num {
                                        @if manage {
                                            form.inline method="post" action={"/stacks/" (n) "/route-remove"} data-confirm={"Retirer " (rt.path) " ?"} data-confirm-body="Ce chemin mènera de nouveau au conteneur d'entrée." data-tone="neutral" data-confirm-ok="Retirer" {
                                                (back_field(&here)) input type="hidden" name="path" value=(rt.path);
                                                button.icon-btn.sm.bare type="submit" title="Retirer" aria-label={"Retirer " (rt.path)} { (icon_c("x", "sm")) }
                                            }
                                        }
                                    }
                                }
                            }
                            @for (h, port, c) in &domains {
                                tr { td.mono { a.link href={(scheme) "://" (h)} target="_blank" rel="noopener" { (h) } " " span.tag { "domaine perso" } } td.mono { (v.short_of(c)) ":" (port) } td { (access(c)) } td.num { a.icon-btn.sm.bare href={"/projects/" (c) "/network"} title="Modifier" aria-label={"Modifier " (h)} { (icon_c("pencil", "sm")) } } }
                            }
                            @if v.url.is_none() && exposed.is_empty() && routes.is_empty() && domains.is_empty() {
                                tr { td colspan="4" { span.muted { "Aucune adresse : aucun conteneur n'a de port web." } } }
                            }
                        }
                    }
                }
                @if manage && !web.is_empty() && v.url.is_some() {
                    form.card-b.route-add method="post" action={"/stacks/" (n) "/route-add"} {
                        (back_field(&here))
                        div.row {
                            label.field { span.lbl { "Chemin" } input.mono-input name="path" required placeholder="/api" autocomplete="off"; }
                            label.field { span.lbl { "Vers" }
                                select.sel name="container" required {
                                    @for r in &web { option value=(r.p.name) { (r.p.short_name()) ":" (r.p.first_http().map(|m| m.container).unwrap_or(0)) } }
                                }
                            }
                            label.field { span.lbl { "Le conteneur reçoit" }
                                select.sel name="strip" {
                                    option value="1" { "/users (chemin retiré)" }
                                    option value="0" { "/api/users (chemin gardé)" }
                                }
                            }
                            button.btn { "Ajouter le chemin" }
                        }
                    }
                }
                div.card-f {
                    @if ip {
                        "Sans nom de domaine : chaque conteneur exposé répond sur son port de l'IP (" span.mono { "https://IP:20000" } "…). Un chemin passe par le port de l'adresse du projet. "
                    } @else {
                        "Chaque conteneur exposé a son sous-domaine (" span.mono { (n) "-<nom>" } "). Un chemin passe par l'adresse du projet. Un domaine perso se règle dans l'onglet Réseau du conteneur. "
                    }
                    "Privé = réservé aux profils DevHub connectés."
                }
            }
            section.card {
                div.card-h { h3 { "Réseau privé" } span.sub { "noms et variables données aux conteneurs" } }
                div.card-b.nlinks {
                    span.k { "Dans le projet" }
                    div.lk-list {
                        @for r in &v.rows {
                            div.lk-row {
                                span.mono { (r.p.short_name()) @if let Some(p) = net_port(&r.p) { ":" (p) } }
                                span.muted {
                                    @if let Some((_, vars, from)) = given.iter().find(|g| g.0.p.name == r.p.name) {
                                        @if !vars.is_empty() { @for (i, x) in vars.iter().enumerate() { @if i > 0 { ", " } code { (x) } } " → " }
                                        @else { "joint par " }
                                        (from.join(", "))
                                    } @else if r.p.ports.is_empty() { "aucun port" }
                                    @else { "joignable par tous les conteneurs du projet" }
                                }
                            }
                        }
                    }
                    p.help { "Changer une variable : Paramètres du conteneur → Variables. Renommer un conteneur met ces URL à jour." }
                    span.k { "Autres projets liés" }
                    @if outside.is_empty() {
                        p.muted { "Aucun. Un conteneur joint un autre projet depuis son propre onglet Réseau." }
                    } @else {
                        div.lk-list {
                            @for (from, to) in &outside {
                                div.lk-row { span.ic { (icon_c("link", "sm")) } a.mono href={"/projects/" (to)} { (to) } span.muted { (from) (if crate::i18n::en() { " reaches " } else { " joint " }) (to) } }
                            }
                        }
                    }
                }
            }
        }
        }
    };
    Ok(frame(&ctx, &v, Tab::Network, body))
}

/// Fichiers, Volumes, Terminal: each container has its own, the tab offers them.
async fn picker(st: AppState, jar: CookieJar, name: String, tab: Tab) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let v = load(&ctx, &name).await?;
    let (what, sub) = match tab {
        Tab::Files => ("Fichiers", "files"),
        Tab::Volumes => ("Volumes", "volumes"),
        _ => ("Terminal", "terminal"),
    };
    let body = html! {
        section.card {
            div.card-h { h3 { (what) } span.sub { "chaque conteneur a les siens : choisis-en un" } }
            @for r in &v.rows {
                @let role = Role::of(&r.p, v.entry_name());
                a.list-row href={"/projects/" (r.p.name) "/" (sub)} {
                    span.cic { (icon(container_icon(&ctx, &r.p, role))) }
                    span.t { b.mono { (r.p.short_name()) } " " span.role { (role.label()) } span.mono.dim style="display:block;font-size:12px" { (image_short(&r.p.image)) } }
                    (state_pill(&ctx, &r.p.name, &r.s.state))
                    (icon_c("arrow-right", "sm"))
                }
            }
            @if v.rows.is_empty() { div.card-b { p.muted { "Aucun conteneur." } } }
        }
    };
    Ok(frame(&ctx, &v, tab, body))
}

pub async fn files(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
) -> Result<Markup, Response> {
    picker(st, jar, name, Tab::Files).await
}
/// GET /stacks/{name}/volumes: where the data of its containers is kept, as a picture to
/// change by dragging (volmap), then each container's own Volumes tab.
pub async fn volumes(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let v = load(&ctx, &name).await?;
    let n = v.stack.name.clone();
    let vols = super::volumes::list(&st).await;
    let map = super::volmap::section(&ctx, &n, &vols, &format!("/stacks/{n}/volumes")).await;
    let body = html! {
        (flash(&q))
        section.card.vm-card {
            div.card-h { h3 { "Où sont gardées les données" } span.sub { "les dossiers de chaque conteneur, et les volumes du serveur qui les gardent" } }
            div.card-b { (map) }
        }
        section.card {
            div.card-h { h3 { "Dossiers gardés de chaque conteneur" } span.sub { "dossiers proposés par l'image, ajout à la main" } }
            @for r in &v.rows {
                @let role = Role::of(&r.p, v.entry_name());
                a.list-row href={"/projects/" (r.p.name) "/volumes"} {
                    span.cic { (icon(container_icon(&ctx, &r.p, role))) }
                    span.t { b.mono { (r.p.short_name()) } " " span.role { (role.label()) } span.mono.dim style="display:block;font-size:12px" { (image_short(&r.p.image)) } }
                    (state_pill(&ctx, &r.p.name, &r.s.state))
                    (icon_c("arrow-right", "sm"))
                }
            }
        }
    };
    Ok(frame(&ctx, &v, Tab::Volumes, body))
}
pub async fn terminal(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
) -> Result<Markup, Response> {
    picker(st, jar, name, Tab::Terminal).await
}

/// GET /stacks/{name}/settings: like a container's, a menu « Sur cette page » beside the
/// cards, with what is set for the whole project (its containers' own settings stay theirs).
pub async fn settings(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    crate::auth::require_project(&st, &jar, &name, crate::auth::Need::Manage)?;
    let ctx = ctx(&st, &jar)?;
    let v = load(&ctx, &name).await?;
    let n = &v.stack.name;
    let base = format!("/stacks/{n}");
    let here = format!("{base}/settings");
    let members = v.members();
    let web: Vec<&Row> = v
        .rows
        .iter()
        .filter(|r| r.p.first_http().is_some())
        .collect();
    let public_n = web.iter().filter(|r| r.p.public).count();
    let all_public = !web.is_empty() && public_n == web.len();
    let auto_n = members.iter().filter(|p| p.autostart).count();
    let all_auto = !members.is_empty() && auto_n == members.len();
    let order = stacks::start_order(&members, v.entry_name());
    let by_name = |c: &str| v.rows.iter().find(|r| r.p.name == c);
    let env = &v.stack.env;
    let env_text: String = env.iter().map(|(k, val)| format!("{k}={val}\n")).collect();
    let def_mb = ctx.default_mb();
    let def_cpu = ctx.default_cpus();
    let (mem, cpus) = stacks::allotted(&ctx.st, &members);
    let used: u64 = v.rows.iter().map(|r| mb(r.s.mem_used)).sum();
    let fmt_cpu = |c: f64| {
        format!("{c:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    let gen = format!("{here}#general");
    let body = html! {
        (flash(&q))
        div style="display:grid;grid-template-columns:180px minmax(0,1fr);gap:26px;align-items:start" class="settings-grid" {
            nav.nav.hide-m style="position:sticky;top:84px" {
                div.nav-label style="padding-top:0" { "Sur cette page" }
                a href="#general" { "Général" }
                a href="#address" { "Adresse et accès" }
                a href="#resources" { "Ressources" }
                a href="#launch" { "Lancement" }
                a href="#env" { "Variables d'environnement" span.count { (env.len()) } }
                a href="#containers" { "Conteneurs" span.count { (v.rows.len()) } }
                @if ctx.profile.admin { a href="#danger" style="color:var(--err)" { "Zone dangereuse" } }
            }
            div.stack.sset {
                section.card #general {
                    div.card-h { h3 { "Général" } span.sub { "nom, apparence et place dans la barre latérale" } }
                    div.card-b.gen {
                        // Same storage and routes as a project of one container: under its identifier.
                        (super::project::logo_row(&ctx, n, &format!("/projects/{n}")))
                        (super::project::hue_row(ctx.hue(n), &format!("{base}/color"), &gen))
                        form.gen-row method="post" action={(base) "/describe"} {
                            (back_field(&gen))
                            div.gen-l { b { "Nom" } p.help { "Affiché partout. Identifiant : " code { (n) } " (adresse, conteneurs, MCP), il ne change pas." } }
                            div.gen-r.row {
                                input name="title" required maxlength="60" value=(v.stack.label()) placeholder="La Boutique" autocomplete="off" style="flex:1;min-width:0";
                                button.btn.sm { "Enregistrer" }
                            }
                        }
                        form.gen-row method="post" action={(base) "/describe"} {
                            (back_field(&gen))
                            div.gen-l { b { "Description" } p.help { "Une phrase, affichée sous le nom (140 caractères)." } }
                            div.gen-r.row {
                                input name="description" maxlength="140" value=(v.stack.description) placeholder="Boutique en ligne : front, API, cache et base" style="flex:1;min-width:0";
                                button.btn.sm { "Enregistrer" }
                            }
                        }
                        form.gen-row method="post" action={(base) (if v.stack.pinned { "/unpin" } else { "/pin" })} {
                            (back_field(&gen))
                            div.gen-l { b { "Épinglé" } p.help { "Affiché en haut de la barre latérale." } }
                            div.gen-r { button.switch role="switch" aria-checked=(v.stack.pinned) aria-label="Épingler" { span {} } }
                        }
                    }
                }
                section.card #address {
                    div.card-h { h3 { "Adresse et accès" } span.sub { "ce que sert l'adresse du projet, et pour qui" } }
                    div.card-b.gen {
                        form.gen-row method="post" action={(base) "/entry"} {
                            (back_field(&format!("{here}#address")))
                            div.gen-l {
                                b { "Conteneur d'entrée" }
                                p.help { "Celui que sert " @if let Some(u) = &v.url { span.mono { (host_of(u)) } } @else { "l'adresse du projet" } "." }
                            }
                            div.gen-r {
                                @if web.is_empty() {
                                    p.muted style="margin:0" { "Aucun conteneur n'a de port web : le projet n'a pas d'adresse." }
                                } @else {
                                    div.row {
                                        select.sel name="entry" style="flex:1;min-width:0" {
                                            option value="" selected[v.stack.entry.is_none()] { "Automatique (" (v.entry.as_ref().map(|e| e.short_name()).unwrap_or("—")) ")" }
                                            @for r in &web { option value=(r.p.name) selected[v.stack.entry.as_deref() == Some(r.p.name.as_str())] { (r.p.short_name()) " · port " (r.p.first_http().map(|m| m.container).unwrap_or(0)) } }
                                        }
                                        button.btn.sm { "Enregistrer" }
                                    }
                                }
                            }
                        }
                        @if !web.is_empty() {
                            form.gen-row method="post" action={(base) "/public"}
                                data-confirm=(if all_public { "Rendre le projet privé ?" } else { "Rendre le projet public ?" })
                                data-confirm-body=(if all_public { "Seuls les profils DevHub connectés pourront ouvrir ses adresses." } else { "Tout le monde pourra ouvrir ses adresses, sans connexion à DevHub." })
                                data-tone="warn" data-confirm-ok=(if all_public { "Rendre privé" } else { "Rendre public" }) {
                                (back_field(&format!("{here}#address")))
                                input type="hidden" name="on" value=(if all_public { "0" } else { "1" });
                                div.gen-l {
                                    b { "Public" }
                                    p.help {
                                        "Ouvert à tous. Sinon, réservé aux profils DevHub connectés. Vaut pour "
                                        @if web.len() == 1 { "son conteneur web" } @else { "ses " (web.len()) " conteneurs web" } "."
                                        @if public_n > 0 && !all_public { " Aujourd'hui : " (public_n) " sur " (web.len()) "." }
                                    }
                                }
                                div.gen-r { button.switch role="switch" aria-checked=(all_public) aria-label="Public" { span {} } }
                            }
                        }
                        div.gen-row {
                            div.gen-l { b { "Chemins et domaines" } p.help { "Mener un chemin de l'adresse vers un autre conteneur, ajouter un nom de domaine." } }
                            div.gen-r { a.btn.sm href={(base) "/network"} { "Ouvrir l'onglet Réseau" (icon_c("arrow-right", "sm")) } }
                        }
                    }
                }
                section.card #resources {
                    div.card-h { h3 { "Ressources" } span.sub { "limite de chaque conteneur, plafond du projet" } }
                    div.card-b {
                        div.grid2 {
                            div {
                                div.row style="justify-content:space-between;margin-bottom:8px" { span.muted { "RAM utilisée" } b.mono style="font-size:12.5px" { span data-live=(live_key(n, "mem")) { (used) } " Mo / " (mem) " Mo" } }
                                (bar(pct(used as f64, mem as f64), Some(live_key(n, "membar")), ""))
                            }
                            div {
                                div.row style="justify-content:space-between;margin-bottom:8px" { span.muted { "Réservé" } b.mono style="font-size:12.5px" { (mem) @if let Some(c) = v.stack.memory_mb { " / " (c) } " Mo · " (fmt_cpu(cpus)) @if let Some(c) = v.stack.cpus { " / " (fmt_cpu(c)) } " vCPU" } }
                                (bar(v.stack.memory_mb.map(|c| pct(mem as f64, c as f64)).unwrap_or(0.0), None, ""))
                                p.help { @if v.stack.memory_mb.is_none() && v.stack.cpus.is_none() { "Sans plafond." } @else { "Plafond du projet." } }
                            }
                        }
                        form #slimits.slimits method="post" action={(base) "/limits"} style="margin-top:18px"
                            data-def-mem=(def_mb) data-def-cpus=(def_cpu) data-cap-mem=[v.stack.memory_mb] data-cap-cpus=[v.stack.cpus]
                            data-host-mem=(ctx.host.mem_total_mb) data-host-cpus=(ctx.host.ncpu) {
                            (back_field(&format!("{here}#resources")))
                            div.slim-h { span { "Conteneur" } span { "RAM max (Mo)" } span { "CPU max (cœurs)" } }
                            @for r in &v.rows {
                                @let role = Role::of(&r.p, v.entry_name());
                                div.slim-r {
                                    span.slim-n {
                                        span.cic { (icon(container_icon(&ctx, &r.p, role))) }
                                        span { b { (r.p.short_label()) } span.dim.mono style="display:block;font-size:12px" { span data-live={(r.p.name) ":mem"} { (mb(r.s.mem_used)) } " Mo utilisés" } }
                                    }
                                    input.mono-input name={"mem:" (r.p.name)} type="number" min="64" max=(ctx.host.mem_total_mb) step="64" value=[r.p.memory_mb] placeholder=(def_mb) aria-label={"RAM max de " (r.p.short_label())};
                                    input.mono-input name={"cpu:" (r.p.name)} inputmode="decimal" value=[r.p.cpus] placeholder=(def_cpu) aria-label={"CPU max de " (r.p.short_label())};
                                }
                            }
                            div.row style="margin-top:14px" {
                                span.muted { "Laisse vide pour le défaut (" (def_mb) " Mo, " (def_cpu) " vCPU)." }
                                span.spacer {}
                                // First: Enter in a field sends it (harmless while the ceiling is enough).
                                button.btn.primary data-raise name="raise" value="1" hidden { (icon("arrow-up")) "Relever le plafond et appliquer" }
                                button.btn.primary data-apply { "Appliquer (sans redémarrage)" }
                            }
                            div #slim-cap hidden style="margin-top:16px" {
                                (alert("warn", html! {
                                    p data-when="room" style="margin:0" {
                                        "C'est plus que le plafond du projet. " b { "Relever le plafond et appliquer" } " le passe à "
                                        b.mono {
                                            span data-need="mem" { span data-v="need-mem" {} " Mo de RAM" }
                                            span data-need="and" { " et " }
                                            span data-need="cpus" { span data-v="need-cpus" {} " vCPU" }
                                        }
                                        ", juste ce qu'il faut. Ou baisse une limite."
                                    }
                                    p data-when="no-room" style="margin:0" {
                                        "Le serveur n'a que "
                                        span data-short="mem" { (ctx.host.mem_total_mb) " Mo de RAM" }
                                        span data-short="and" { " et " }
                                        span data-short="cpus" { (ctx.host.ncpu) " vCPU" }
                                        " : même en relevant le plafond, ce ne serait pas assez. Baisse une limite."
                                    }
                                }))
                            }
                        }
                        div style="margin-top:18px;padding-top:16px;border-top:1px solid var(--border)" {
                            (caps_form(&v, &format!("{here}#resources")))
                            p.help { "Vide = pas de plafond. Les limites des conteneurs, additionnées, ne le dépassent pas." }
                        }
                    }
                }
                section.card #launch {
                    div.card-h { h3 { "Lancement" } span.sub { "quand et dans quel ordre ses conteneurs démarrent" } }
                    div.card-b.gen {
                        form.gen-row method="post" action={(base) "/autostart"} {
                            (back_field(&format!("{here}#launch")))
                            input type="hidden" name="on" value=(if all_auto { "0" } else { "1" });
                            div.gen-l {
                                b { "Démarrage automatique" }
                                p.help {
                                    "Relance tous ses conteneurs quand le serveur ou Docker redémarre."
                                    @if auto_n > 0 && !all_auto { " Aujourd'hui : " (auto_n) " sur " (members.len()) "." }
                                }
                            }
                            div.gen-r { button.switch role="switch" aria-checked=(all_auto) aria-label="Démarrage automatique" { span {} } }
                        }
                        div.gen-row {
                            div.gen-l { b { "Ordre de démarrage" } p.help { "Bases et caches d'abord, le conteneur d'entrée en dernier. « Tout arrêter » suit l'ordre inverse." } }
                            div.gen-r.row.tight style="flex-wrap:wrap" {
                                @for (i, c) in order.iter().enumerate() {
                                    @if i > 0 { (icon_c("arrow-right", "sm")) }
                                    span.chip { @if let Some(r) = by_name(c) { (r.p.short_label()) } @else { (c) } }
                                }
                            }
                        }
                        p.help style="margin:14px 0 0" { "Le mode de lancement (service ou environnement de dev) se règle dans les Paramètres de chaque conteneur." }
                    }
                }
                div.card #env {
                    div.card-h { h3 { "Variables d'environnement" } span.sub { "communes à tous les conteneurs du projet" } }
                    @if !env.is_empty() {
                        div.envlist {
                            @for (k, val) in env {
                                @let own: Vec<&str> = v.rows.iter().filter(|r| r.p.env.contains_key(k)).map(|r| r.p.short_label()).collect();
                                div.envrow {
                                    span.k {
                                        (k)
                                        @if super::project::is_secret(k) { " " span.tag { "secret" } }
                                        @if !own.is_empty() { span.envover { "remplacée dans " (own.join(", ")) } }
                                    }
                                    span.v {
                                        @if super::project::is_secret(k) {
                                            details { summary { span.dim { (super::project::mask(val)) } " " span.link { "Afficher" } } (val) }
                                        } @else { (val) }
                                    }
                                    span.acts {
                                        button.btn.sm.ghost type="button" data-env-edit=(k) data-env-value=[(!super::project::is_secret(k)).then_some(val.as_str())] { "Modifier" }
                                        form.inline method="post" action={(base) "/env-remove"} data-confirm={"Supprimer " (k) " ?"} data-confirm-body="Les conteneurs sont recréés sans cette variable (sauf ceux qui ont la leur). Si l'app en a besoin, elle peut ne plus démarrer." data-tone="warn" data-confirm-ok="Supprimer la variable" {
                                            (back_field(&format!("{here}#env")))
                                            input type="hidden" name="key" value=(k);
                                            button.btn.sm.ghost style="color:var(--err)" { "Supprimer" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    form.envadd #envadd method="post" action={(base) "/env-set"} data-confirm="Recréer les conteneurs ?" data-confirm-body="Tous les conteneurs du projet sont recréés pour recevoir la variable. Fichiers et volumes sont gardés." data-tone="warn" data-confirm-ok="Enregistrer" {
                        (back_field(&format!("{here}#env")))
                        label.field { span.lbl { "Nom" } input.mono-input #envkey name="key" required placeholder="APP_ENV" autocomplete="off" spellcheck="false" pattern="[A-Za-z_][A-Za-z0-9_]*" title="Lettres, chiffres et _"; }
                        label.field { span.lbl { "Valeur" } input.mono-input #envval name="value" placeholder="production" autocomplete="off" spellcheck="false"; }
                        button.btn.primary #envbtn { "Ajouter" }
                    }
                    div.card-f {
                        span.help style="margin:0" { "Chaque conteneur les reçoit en plus des siennes ; une variable du conteneur du même nom garde la priorité. Chaque changement recrée les conteneurs (fichiers et volumes gardés)." }
                        form method="post" action={(base) "/env"} data-confirm="Appliquer les variables du projet ?" data-confirm-body="Tous les conteneurs du projet sont recréés pour les prendre en compte, les fichiers sont gardés." data-tone="warn" data-confirm-ok="Appliquer" {
                            (back_field(&format!("{here}#env")))
                            details #envraw style="margin-top:12px" {
                                summary style="cursor:pointer;font-weight:500;font-size:13px;margin-bottom:10px" { "Modifier en texte brut (coller un .env entier)" }
                                textarea name="env" spellcheck="false" placeholder="APP_ENV=production\nTZ=Europe/Paris" { (env_text) }
                                p.help { "Une variable par ligne : " code { "CLE=valeur" } ". Les clés contenant SECRET, KEY, TOKEN ou PASSWORD sont masquées à l'affichage." }
                                button.btn style="margin-top:12px" { "Remplacer toutes les variables du projet" }
                            }
                        }
                    }
                }
                section.card #containers {
                    div.card-h { h3 { "Conteneurs" } span.sub { "ports, volumes et réglages propres : dans les Paramètres de chacun" } }
                    @for r in &v.rows {
                        @let role = Role::of(&r.p, v.entry_name());
                        a.list-row href={"/projects/" (r.p.name) "/settings"} {
                            span.cic { (icon(container_icon(&ctx, &r.p, role))) }
                            span.t { b { (r.p.short_label()) } " " span.role { (role.label()) } span.mono.dim style="display:block;font-size:12px" { (r.p.name) " · " (image_short(&r.p.image)) } }
                            (icon_c("arrow-right", "sm"))
                        }
                    }
                    @if ctx.profile.admin {
                        div.card-f { a.btn href={(base) "/add"} { (icon("plus")) "Ajouter un conteneur" } }
                    }
                }
                @if ctx.profile.admin {
                    div.card.danger #danger {
                        div.card-h { (icon("alert")) h3 { "Zone dangereuse" } }
                        div.card-b {
                            b { "Séparer le projet" }
                            p.muted style="margin:4px 0 14px" { "Chaque conteneur redevient un projet à part, lié aux autres : ils se joignent toujours par leur nom. Rien n'est supprimé." }
                            form method="post" action={(base) "/ungroup"} data-confirm={"Séparer " (n) " ?"} data-confirm-body="Chaque conteneur redevient un projet à part. L'adresse du projet et ses chemins disparaissent ; les conteneurs gardent leurs propres adresses." data-tone="warn" data-confirm-ok="Séparer" {
                                (back_field(&here))
                                button.btn { "Séparer le projet" }
                            }
                            hr style="margin:22px 0;border:0;border-top:1px solid var(--line)";
                            b { "Supprimer " (n) }
                            p.muted style="margin:4px 0 14px" { "Tous ses conteneurs (" (v.rows.len()) "), leurs ports et leurs adresses sont supprimés. Cette action est définitive." }
                            form method="post" action={(base) "/delete"} data-confirm={"Supprimer définitivement " (n) " ?"} data-confirm-body="Tous ses conteneurs, leurs réseaux, leurs adresses et leurs URL MCP disparaissent. Les volumes suivent la case cochée ci-dessus." data-tone="danger" data-confirm-ok="Supprimer le projet" {
                                (back_field(&here))
                                label.row.tight style="margin-bottom:14px" { input type="checkbox" name="keep_data" value="1" checked; "Garder les volumes de données" }
                                label.field style="max-width:360px" { span.lbl { "Tape " code style="color:var(--err)" { (n) } " pour confirmer" } input.mono-input name="confirm" required pattern=(exact_pattern(n)) placeholder=(n) autocomplete="off"; }
                                button.btn.danger style="margin-top:14px" { (icon("trash")) "Supprimer le projet" }
                            }
                        }
                    }
                }
            }
        }
    };
    Ok(frame(&ctx, &v, Tab::Settings, body))
}

/// A name for a project made of these containers: their common prefix ("shop-web",
/// "shop-db" → "shop"), if any.
pub fn suggested_name(names: &[String]) -> String {
    let Some(first) = names.first() else {
        return String::new();
    };
    let parts: Vec<&str> = first.split('-').collect();
    for k in (1..parts.len()).rev() {
        let cand = parts[..k].join("-");
        if names.iter().all(|n| n.starts_with(&format!("{cand}-"))) {
            return cand;
        }
    }
    String::new()
}

/// GET /stacks/new?names=a&names=b: the « Regrouper » form (administrators).
pub async fn new_form(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Result<Markup, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let pairs: Vec<(String, String)> =
        url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let q: HashMap<String, String> = pairs.iter().cloned().collect();
    let free: Vec<&Project> = ctx
        .projects
        .iter()
        .filter(|p| ctx.stack_of(p).is_none())
        .collect();
    let chosen: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "names")
        .map(|(_, v)| v.clone())
        .filter(|n| free.iter().any(|p| &p.name == n))
        .collect();
    let name = q
        .get("name")
        .cloned()
        .unwrap_or_else(|| suggested_name(&chosen));
    let back = {
        let mut s = url::form_urlencoded::Serializer::new(String::new());
        for n in &chosen {
            s.append_pair("names", n);
        }
        let qs = s.finish();
        if qs.is_empty() {
            "/stacks/new".to_string()
        } else {
            format!("/stacks/new?{qs}")
        }
    };
    let body = html! {
        div.page-head {
            div {
                h1 { "Regrouper des conteneurs" }
                p.lead { "Un projet rassemble plusieurs conteneurs (front, API, cache, base…) sur un réseau privé : ils s'y joignent par leur nom. Rien n'est recréé : les conteneurs, volumes et adresses restent les mêmes." }
            }
        }
        (flash(&q))
        @if free.is_empty() {
            div.card { (empty("projects", "Aucun conteneur à regrouper", html! { "Tous les conteneurs sont déjà dans un projet." }, html! { a.btn href="/projects" { "Retour aux projets" } })) }
        } @else {
            form.card.sregroup method="post" action="/stacks" {
                (back_field(&back))
                div.card-b {
                    label.field {
                        span.lbl { "Nom du projet" }
                        input name="name" required maxlength="60" placeholder="La Boutique" value=(name) autocomplete="off" data-ident="32" style="max-width:560px";
                        p.help {
                            "Majuscules, espaces et accents permis · "
                            @if st.cfg.ip_mode { "identifiant : " code data-ident-out { "boutique" } }
                            @else { "adresse : " code { span data-ident-out { "boutique" } "." (proxy::base_host(&st)) } }
                            " · elle sert son conteneur d'entrée (le front)."
                        }
                    }
                }
                div.card-h { h3 { "Conteneurs" } span.sub { "ceux qui ne sont dans aucun projet" } }
                @for p in &free {
                    label.list-row {
                        input type="checkbox" name="names" value=(p.name) checked[chosen.contains(&p.name)];
                        (ctx.avatar(&p.name, "sm", p.is_game().then_some("cube")))
                        span.t { b { (p.label()) } " " span.mono.dim { (image_short(&p.image)) } }
                        @let role = Role::of(p, None);
                        span.role { (role.label()) }
                    }
                }
                div.card-f.row {
                    span.muted { "Chaque conteneur rejoint le réseau du projet à chaud, sous son nom court." }
                    button.btn.primary.end { "Regrouper" }
                }
            }
        }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Regrouper des conteneurs",
            nav: Nav::Projects,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Projets".into(), Some("/projects".into())),
                ("Regrouper".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proj(name: &str, template: &str, image: &str) -> Project {
        Project {
            name: name.into(),
            template: template.into(),
            image: image.into(),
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
            alias: None,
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
    fn http(mut p: Project, port: u16) -> Project {
        p.ports.push(db::PortMap {
            container: port,
            host: 20000 + port % 1000,
            tcp: false,
            udp: false,
            ..Default::default()
        });
        p
    }
    fn row(p: Project, state: &str) -> Row {
        Row {
            s: Status {
                state: state.into(),
                ..Default::default()
            },
            d: docker::Detail {
                state: state.into(),
                ..Default::default()
            },
            p,
        }
    }

    #[test]
    fn roles() {
        let web = http(proj("shop-web", "custom", "node:22"), 3000);
        let api = http(proj("shop-api", "custom", "ghcr.io/acme/api:1"), 8080);
        let admin = http(proj("shop-admin", "custom", "node:22"), 3001);
        let worker = proj("shop-worker", "custom", "ghcr.io/acme/api:1");
        let db_ = proj("shop-db", "postgres", "postgres:16");
        let mongo = proj("shop-docs", "custom", "docker.io/library/mongo:7");
        let cache = proj("shop-cache", "redis", "redis:7");
        let valkey = proj("shop-kv", "custom", "valkey/valkey:8");
        let mut game = proj("shop-mc", "custom", "itzg/minecraft-server");
        game.ports.push(db::PortMap {
            container: 25565,
            host: 25565,
            tcp: true,
            udp: false,
            ..Default::default()
        });
        let e = Some("shop-web");
        assert_eq!(Role::of(&web, e), Role::Entry);
        assert_eq!(Role::of(&web, None), Role::Web);
        assert_eq!(Role::of(&api, e), Role::Api);
        assert_eq!(Role::of(&admin, e), Role::Web);
        assert_eq!(Role::of(&worker, e), Role::Worker);
        assert_eq!(Role::of(&db_, e), Role::Database);
        assert_eq!(Role::of(&mongo, e), Role::Database);
        assert_eq!(Role::of(&cache, e), Role::Cache);
        assert_eq!(Role::of(&valkey, e), Role::Cache);
        assert_eq!(Role::of(&game, e), Role::Service);
        // A database stays one even when chosen as entry by mistake.
        assert_eq!(Role::of(&db_, Some("shop-db")), Role::Database);
        // Recognised by their image: their own role and icon, even as the project's entry.
        let admin_ui = http(proj("shop-adminer", "custom", "adminer:latest"), 8080);
        assert_eq!(Role::of(&admin_ui, Some("shop-adminer")), Role::Admin);
        assert_eq!(
            Role::of(&http(proj("shop-edge", "custom", "traefik:v3"), 80), e),
            Role::Proxy
        );
        assert_eq!(
            Role::of(&proj("shop-s3", "custom", "minio/minio"), e),
            Role::Storage
        );
        assert_eq!(
            Role::of(&proj("shop-mq", "custom", "rabbitmq:3-management"), e),
            Role::Queue
        );
        assert_eq!(
            Role::of(
                &proj("shop-kc", "custom", "quay.io/keycloak/keycloak:26"),
                e
            ),
            Role::Auth
        );
        assert_eq!(
            Role::of(&proj("shop-graf", "custom", "grafana/grafana"), e),
            Role::Monitoring
        );
        assert_eq!(Role::Admin.icon(), "sliders");
        // Only a name close to it: no guess.
        assert_eq!(
            Role::of(&proj("shop-x", "custom", "caddyshack"), e),
            Role::Worker
        );
        // Every role's icon can be chosen again by hand.
        for r in [
            Role::Entry,
            Role::Web,
            Role::Api,
            Role::Service,
            Role::Worker,
            Role::Proxy,
            Role::Admin,
            Role::Auth,
            Role::Monitoring,
            Role::Search,
            Role::Ai,
            Role::Mail,
            Role::Queue,
            Role::Storage,
            Role::Cache,
            Role::Database,
        ] {
            assert!(CONTAINER_ICONS.iter().any(|(k, _)| *k == r.icon()), "{r:?}");
        }
        assert_eq!(image_short("ghcr.io/acme/api:1.2"), "api:1.2");
        assert_eq!(image_short("redis:7"), "redis:7");
    }

    #[test]
    fn who_talks_to_whom() {
        let mut db_ = proj("shop-db", "postgres", "postgres:16");
        db_.env.insert("POSTGRES_PASSWORD".into(), "pw".into());
        let url = db_.connection().unwrap().1;
        let cache = proj("shop-cache", "redis", "redis:7");
        let mut api = http(proj("shop-api", "custom", "rust:1"), 8080);
        api.env.insert("DATABASE_URL".into(), url.clone());
        api.env
            .insert("REDIS_URL".into(), "redis://cache:6379/0".into());
        api.env.insert("DB_HOST".into(), "shop-db:5432".into());
        let mut web = http(proj("shop-web", "custom", "node:22"), 3000);
        web.env.insert("API_URL".into(), "http://api:8080".into());
        web.env
            .insert("NOT_API".into(), "http://api-gateway:8080".into());
        web.env.insert("MODE".into(), "web".into());
        let mut worker = proj("shop-worker", "custom", "rust:1");
        worker.links.push("shop-cache".into());
        let ws = wiring(&[db_, cache, api, web, worker]);
        let has = |f: &str, t: &str, v: Option<&str>| {
            ws.contains(&Wire {
                from: f.into(),
                to: t.into(),
                var: v.map(String::from),
            })
        };
        assert!(has("shop-api", "shop-db", Some("DATABASE_URL")));
        assert!(has("shop-api", "shop-db", Some("DB_HOST")));
        assert!(has("shop-api", "shop-cache", Some("REDIS_URL")));
        assert!(has("shop-web", "shop-api", Some("API_URL")));
        assert!(has("shop-worker", "shop-cache", None));
        assert_eq!(ws.len(), 5, "{ws:?}");
        assert!(mentions("mysql://root:x@db:3306/app", "db"));
        assert!(!mentions("mysql://root:x@dbx:3306/app", "db"));
    }

    #[test]
    fn logs_are_merged_by_time() {
        let web = "2026-12-04T13:42:07.100000000Z GET / 200\n2026-12-04T13:42:09.000000000Z GET /panier 200\n".to_string();
        // Docker may cut trailing zeros; a line without timestamp follows the one before.
        let api = "2026-12-04T13:42:07.05Z boot\r\n  at main.rs:1\n2026-12-04T13:42:08Z POST /v1/cart 422 error: panier vide\n".to_string();
        let lines = merge_logs(&[("web".into(), web), ("api".into(), api)], 100);
        let got: Vec<(&str, &str)> = lines
            .iter()
            .map(|l| (l.who.as_str(), l.text.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("api", "boot"),
                ("api", "  at main.rs:1"),
                ("web", "GET / 200"),
                ("api", "POST /v1/cart 422 error: panier vide"),
                ("web", "GET /panier 200")
            ]
        );
        assert_eq!(lines[0].time(), "13:42:07");
        assert!(lines[3].err && !lines[2].err);
        assert_eq!(lines[1].ts, "");
        // Only the last ones are kept.
        let last = merge_logs(
            &[(
                "web".into(),
                "2026-12-04T13:42:07Z a\n2026-12-04T13:42:08Z b\n".into(),
            )],
            1,
        );
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].text, "b");
        assert!(!is_err("errors=0 terror"));
    }

    #[test]
    fn list_groups_containers_by_project() {
        let shop = db::Stack {
            name: "shop".into(),
            ..Default::default()
        };
        let empty = db::Stack {
            name: "vide".into(),
            ..Default::default()
        };
        let mut alone = proj("blog", "custom", "ghost:5");
        alone.stack = None;
        // A container of a project this profile doesn't see stays alone.
        let mut hidden = proj("other-api", "custom", "rust:1");
        hidden.stack = Some("other".into());
        let rows = vec![
            row(proj("shop-db", "postgres", "postgres:16"), "running"),
            row(alone, "running"),
            row(http(proj("shop-web", "custom", "node:22"), 3000), "running"),
            row(proj("shop-worker", "custom", "rust:1"), "exited"),
            row(hidden, "running"),
        ];
        let items = group(rows, &[shop, empty]);
        let names: Vec<&str> = items.iter().map(|i| i.name()).collect();
        assert_eq!(names, ["blog", "other-api", "shop", "vide"]);
        let Item::Stack(_, members) = &items[2] else {
            panic!("shop is a project")
        };
        let order: Vec<&str> = members.iter().map(|r| r.p.short_name()).collect();
        assert_eq!(order, ["web", "worker", "db"]);
        assert_eq!(items[2].online(), (2, 3));
        assert!(
            items[2].matches("shop") && items[2].matches("postgres") && !items[2].matches("ghost")
        );
        assert_eq!(items[2].entry().unwrap().p.name, "shop-web");
        assert_eq!(items[3].online(), (0, 0));
    }

    #[test]
    fn regroup_name_is_the_common_prefix() {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(suggested_name(&v(&["shop-web", "shop-db"])), "shop");
        assert_eq!(
            suggested_name(&v(&["my-shop-web", "my-shop-db"])),
            "my-shop"
        );
        assert_eq!(suggested_name(&v(&["blog", "wiki"])), "");
        assert_eq!(suggested_name(&v(&[])), "");
    }
}
