//! « Ajouter un conteneur » : a new container in a project of several containers (front, API,
//! worker, cache, database…), or the first one added next to a project of one container,
//! which then becomes a project of several (`stacks::grow`).
//! The role chosen fills the form's starting values (app.js); everything stays editable.

use super::*;
use crate::stacks::{self, Access, NewContainer, Source};
use crate::{auth, docker, opt_num, with_param};
use axum::extract::{Form, Path, Query, State};
use axum::response::Redirect;

/// What a container is for: its icon and its starting values in the form.
pub struct Role {
    pub key: &'static str,
    pub label: &'static str,
    /// Shorter label, for the phone.
    pub short_label: &'static str,
    pub sub: &'static str,
    pub icon: &'static str,
    /// Its usual name in the project.
    pub short: &'static str,
    /// "template", "image" or "git".
    pub source: &'static str,
    pub template: &'static str,
    pub port: Option<u16>,
    /// "internal", "subdomain" or "path".
    pub access: &'static str,
    /// Gets the URLs of the project's databases and caches.
    pub receive: bool,
    pub memory_mb: Option<i64>,
    pub cpus: Option<f64>,
}

pub const ROLES: &[Role] = &[
    Role {
        key: "front",
        label: "Front",
        short_label: "Front",
        sub: "Site ou appli web, servi en HTTPS",
        icon: "browser",
        short: "web",
        source: "git",
        template: "node",
        port: Some(3000),
        access: "subdomain",
        receive: true,
        memory_mb: None,
        cpus: None,
    },
    Role {
        key: "api",
        label: "API / back",
        short_label: "API / back",
        sub: "Node, Python, Rust, PHP…",
        icon: "server",
        short: "api",
        source: "git",
        template: "node",
        port: Some(8080),
        access: "subdomain",
        receive: true,
        memory_mb: None,
        cpus: None,
    },
    Role {
        key: "worker",
        label: "Tâches de fond",
        short_label: "Tâches",
        sub: "Worker, file, cron, sans port",
        icon: "refresh",
        short: "worker",
        source: "git",
        template: "node",
        port: None,
        access: "internal",
        receive: true,
        memory_mb: Some(256),
        cpus: Some(0.5),
    },
    Role {
        key: "cache",
        label: "Cache",
        short_label: "Cache",
        sub: "Redis, mot de passe généré",
        icon: "memory",
        short: "cache",
        source: "template",
        template: "redis",
        port: None,
        access: "internal",
        receive: false,
        memory_mb: Some(256),
        cpus: Some(0.5),
    },
    Role {
        key: "db",
        label: "Base de données",
        short_label: "Base",
        sub: "PostgreSQL ou MariaDB, avec volume",
        icon: "database",
        short: "db",
        source: "template",
        template: "postgres",
        port: None,
        access: "internal",
        receive: false,
        memory_mb: Some(512),
        cpus: Some(1.0),
    },
    Role {
        key: "other",
        label: "Autre image",
        short_label: "Autre image",
        sub: "N'importe quelle image Docker",
        icon: "layers",
        short: "app",
        source: "image",
        template: "node",
        port: None,
        access: "internal",
        receive: true,
        memory_mb: None,
        cpus: None,
    },
];

pub fn role(key: &str) -> &'static Role {
    ROLES.iter().find(|r| r.key == key).unwrap_or(&ROLES[1])
}

/// The role's usual name, or the same with a number when the project already has one.
pub fn free_short(base: &str, taken: &[&str]) -> String {
    (1..)
        .map(|i| {
            if i == 1 {
                base.to_string()
            } else {
                format!("{base}{i}")
            }
        })
        .find(|s| !taken.contains(&s.as_str()))
        .unwrap()
}

/// The role offered first: a front for a project without one, else an API, else a worker.
pub fn default_role(has_web: bool, taken: &[&str]) -> &'static str {
    if !has_web {
        "front"
    } else if !taken.contains(&"api") {
        "api"
    } else {
        "worker"
    }
}

/// What is left under the project's ceilings: (RAM, CPUs), None without a ceiling.
/// The RAM in steps of 64 MB, the CPUs in tenths.
pub fn room(cap: (Option<i64>, Option<f64>), used: (i64, f64)) -> (Option<i64>, Option<f64>) {
    (
        cap.0.map(|c| (c - used.0).max(0) / 64 * 64),
        cap.1.map(|c| ((c - used.1).max(0.0) * 10.0).floor() / 10.0),
    )
}

/// The form's values: the query of a form sent back with an error, else the role's.
struct Values {
    role: &'static Role,
    source: String,
    template: String,
    image: String,
    repo: String,
    branch: String,
    short: String,
    /// The name typed in the form, when sent back after an error (« Interface admin »).
    title: Option<String>,
    port: String,
    access: String,
    path: String,
    keep: bool,
    recv: Vec<String>,
    give: Vec<String>,
    memory_mb: String,
    cpus: String,
}

fn values(
    q: &[(String, String)],
    members: &[db::Project],
    fit: (Option<i64>, Option<f64>),
    defaults: (i64, f64),
) -> Values {
    let get = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
    let all = |k: &str| {
        q.iter()
            .filter(|(a, _)| a == k)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>()
    };
    // First container with a web port: a front; else an API next to it.
    let has_web = members.iter().any(|m| m.first_http().is_some());
    let taken: Vec<&str> = members.iter().map(|m| m.short_name()).collect();
    let r = role(&get("role").unwrap_or_else(|| default_role(has_web, &taken).into()));
    let sent = get("short").is_some();
    let title = get("short");
    let short = title
        .as_deref()
        .map(|t| crate::ops::slug(t, 31))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| free_short(r.short, &taken));
    let num = |v: Option<f64>| v.map(|x| x.to_string()).unwrap_or_default();
    Values {
        role: r,
        source: get("source").unwrap_or_else(|| r.source.into()),
        template: get("template").unwrap_or_else(|| r.template.into()),
        image: get("image").unwrap_or_default(),
        repo: get("repo").unwrap_or_default(),
        branch: get("branch").unwrap_or_default(),
        path: get("path").unwrap_or_else(|| format!("/{short}")),
        short,
        title,
        port: get("port").unwrap_or_else(|| r.port.map(|p| p.to_string()).unwrap_or_default()),
        access: get("access").unwrap_or_else(|| r.access.into()),
        keep: get("keep").is_some(),
        recv: if sent {
            all("recv")
        } else if r.receive {
            members
                .iter()
                .filter(|m| m.connection().is_some())
                .map(|m| m.name.clone())
                .collect()
        } else {
            vec![]
        },
        give: all("give"),
        memory_mb: get("memory_mb").unwrap_or_else(|| {
            fitted(
                r.memory_mb.unwrap_or(defaults.0),
                fit.0,
                r.memory_mb.is_some(),
            )
            .map(|m| m.to_string())
            .unwrap_or_default()
        }),
        cpus: get("cpus").unwrap_or_else(|| {
            num(fitted(
                r.cpus.unwrap_or(defaults.1),
                fit.1,
                r.cpus.is_some(),
            ))
        }),
    }
}

/// The limit to offer: the role's (`own`) or the default, lowered to what the project's
/// ceiling leaves; None = the default fits, the field stays empty.
pub fn fitted<T: PartialOrd + Copy>(want: T, room: Option<T>, own: bool) -> Option<T> {
    match room {
        Some(r) if want > r => Some(r),
        _ => own.then_some(want),
    }
}

/// GET /stacks/{name}/add: a new container in the project.
pub async fn page(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<Vec<(String, String)>>,
) -> Result<Markup, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let (s, members) = stacks::load(&st, &name).map_err(|_| Oops::project(&name).in_app(&ctx))?;
    Ok(form(&ctx, &s, &members, &q, false))
}

/// GET /projects/{name}/add-container: a project of one container gets a second one.
pub async fn page_from(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<Vec<(String, String)>>,
) -> Result<Response, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let p = crate::ops::load(&st, &name).map_err(|_| Oops::project(&name).in_app(&ctx))?;
    // Already in a project (made by a previous try): that project's form.
    if let Some(s) = &p.stack {
        let qs = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(q.iter())
            .finish();
        return Ok(Redirect::to(&format!(
            "/stacks/{s}/add{}{qs}",
            if qs.is_empty() { "" } else { "?" }
        ))
        .into_response());
    }
    let s = db::Stack {
        name: name.clone(),
        title: p.title.clone(),
        ..Default::default()
    };
    let member = db::Project {
        stack: Some(name.clone()),
        ..p
    };
    Ok(form(&ctx, &s, &[member], &q, true).into_response())
}

fn role_tiles(v: &Values) -> Markup {
    html! {
        div.tiles.sadd-roles role="radiogroup" aria-label="Type de conteneur" {
            @for r in ROLES {
                label.tile {
                    input type="radio" name="role" value=(r.key) checked[v.role.key == r.key]
                        data-short=(r.short) data-source=(r.source) data-template=(r.template) data-port=(r.port.map(|p| p.to_string()).unwrap_or_default())
                        data-access=(r.access) data-receive=(if r.receive { "1" } else { "" })
                        data-mem=(r.memory_mb.map(|m| m.to_string()).unwrap_or_default()) data-cpus=(r.cpus.map(|c| c.to_string()).unwrap_or_default());
                    span.radio {}
                    span.ic { (icon(r.icon)) }
                    b { span.hide-m { (r.label) } span.show-m { (r.short_label) } }
                    span.d { (r.sub) }
                }
            }
        }
    }
}

fn form(
    ctx: &Ctx,
    s: &db::Stack,
    members: &[db::Project],
    q: &[(String, String)],
    from_container: bool,
) -> Markup {
    let st = &ctx.st;
    let n = &s.name;
    let (mem_now, cpu_now) = stacks::allotted(st, members);
    let (def_mb, def_cpu) = (ctx.default_mb(), ctx.default_cpus());
    let fit = room((s.memory_mb, s.cpus), (mem_now, cpu_now));
    let v = values(q, members, fit, (def_mb, def_cpu));
    let err: HashMap<String, String> = q
        .iter()
        .filter(|(k, _)| k == "err" || k == "ok")
        .cloned()
        .collect();
    let base = crate::proxy::base_host(st);
    let ip = st.cfg.ip_mode;
    let dbs: Vec<&db::Project> = members
        .iter()
        .filter(|m| m.connection().is_some())
        .collect();
    let apps: Vec<&db::Project> = members.iter().filter(|m| !m.is_database()).collect();
    let h = &ctx.host;
    let src_on = |k: &str| v.source == k;
    let acc_on = |k: &str| v.access == k;
    let mem_new = v.memory_mb.parse::<i64>().unwrap_or(def_mb);
    let cpu_new = v.cpus.replace(',', ".").parse::<f64>().unwrap_or(def_cpu);
    let over = s.memory_mb.is_some_and(|c| mem_now + mem_new > c)
        || s.cpus.is_some_and(|c| cpu_now + cpu_new > c + 1e-9);
    // Over the ceiling: the ceilings just high enough, or why the server can't give them.
    let raise = stacks::raised(
        (s.memory_mb, s.cpus),
        (mem_now + mem_new, cpu_now + cpu_new),
        (h.mem_total_mb, h.ncpu),
    );
    let (need_mem, need_cpus) = raise.clone().unwrap_or((s.memory_mb, s.cpus));
    let mem_up = need_mem != s.memory_mb;
    let cpu_up = need_cpus != s.cpus;
    // What the server itself lacks, when even a higher ceiling can't make room.
    let host = (h.mem_total_mb, h.ncpu);
    let short_mem = stacks::raised((s.memory_mb, None), (mem_now + mem_new, 0.0), host).is_err();
    let short_cpus = stacks::raised((None, s.cpus), (0, cpu_now + cpu_new), host).is_err();
    let entry_web = members.iter().any(|m| m.first_http().is_some());
    let back = if from_container {
        format!("/projects/{n}")
    } else {
        format!("/stacks/{n}")
    };
    let body = html! {
        div.page-head {
            div {
                h1 { "Ajouter un conteneur" }
                @if from_container {
                    p.lead {
                        b { (s.label()) } " devient un projet de plusieurs conteneurs ; " b { (s.label()) }
                        @if entry_web { " reste son conteneur d'entrée et garde son adresse." } @else { " garde son nom dans le projet." }
                        " Le nouveau conteneur le joint sous " code { (n) } ", sur le réseau privé du projet."
                    }
                } @else {
                    p.lead {
                        "Dans " b { (s.label()) } ", sur son réseau privé. "
                        @if members.len() == 1 { "Le conteneur déjà là continue de tourner. " } @else { "Les conteneurs déjà là (" (members.len()) ") continuent de tourner. " }
                        a.link href={"/projects/import?stack=" (n)} { "Ou importer un docker-compose.yml dans ce projet" }
                    }
                }
            }
        }
        (flash(&err))
        form #stack-add .sadd method="post" action={"/stacks/" (n) "/add"} data-stack=(n) data-base=(base) data-ip=[ip.then_some("1")] {
            @if from_container { input type="hidden" name="from_container" value="1"; }
            div.split {
                div.stack {
                    section.card {
                        div.card-h { div.step-h { span.step-n { "1" } h3 { "Ce que c'est" } } span.sub.hide-m { "le rôle donne l'icône et les réglages de départ" } }
                        div.card-b { (role_tiles(&v)) }
                    }
                    section.card {
                        div.card-h {
                            div.step-h { span.step-n { "2" } h3 { "D'où il vient" } }
                            div.seg.sadd-seg role="radiogroup" aria-label="Source" {
                                label { input type="radio" name="source" value="template" checked[src_on("template")]; span { "Modèle" } }
                                label { input type="radio" name="source" value="image" checked[src_on("image")]; span { "Image Docker" } }
                                label { input type="radio" name="source" value="git" checked[src_on("git")]; span { "Dépôt Git" } }
                            }
                        }
                        div.card-b.sadd-grid {
                            label.field.wide data-for-src="template" {
                                span.lbl { "Modèle" }
                                select name="template" {
                                    @for t in stacks::container_templates() {
                                        @let (label, sub) = super::projects::tpl_label(t);
                                        option value=(t) selected[v.template == t] data-db=[matches!(t, "postgres" | "redis" | "mariadb").then_some("1")] { (label) " · " (sub) }
                                    }
                                }
                            }
                            label.field.wide data-for-src="image" {
                                span.lbl { "Image Docker" }
                                input.mono-input name="image" value=(v.image) placeholder="ghcr.io/moi/worker:latest" autocomplete="off" spellcheck="false";
                            }
                            label.field.repo data-for-src="git" {
                                span.lbl { "Dépôt" }
                                input.mono-input name="repo" value=(v.repo) placeholder="https://github.com/example/boutique-admin" autocomplete="off" spellcheck="false" list="gh-repos";
                                @if crate::github::cred().is_some() { datalist #gh-repos data-gh-repos="/github/repos" {} }
                            }
                            label.field.branch data-for-src="git" {
                                span.lbl { "Branche" }
                                input.mono-input name="branch" value=(v.branch) placeholder="main" autocomplete="off" spellcheck="false";
                            }
                            p.help.wide data-for-src="git" style="margin:0" { "L'image est construite sur le serveur depuis le " code { "Dockerfile" } " à la racine du dépôt (https), puis « Reconstruire » reprend le dernier commit." }
                            label.field {
                                span.lbl { "Nom dans le projet" }
                                input name="short" value=(v.title.as_deref().unwrap_or(&v.short)) required maxlength="60" autocomplete="off";
                                span.help { "Majuscules et espaces permis. Les autres le joignent sous " code data-v="short" { (v.short) } ". Conteneur : " code { (docker::prefix()) "-" (n) "-" span data-v="short" { (v.short) } } "." }
                            }
                            label.field {
                                span.lbl { "Port de l'appli" }
                                input.mono-input name="port" type="number" min="1" max="65535" value=(v.port) placeholder="aucun";
                                span.help data-port-db hidden { "Une base ou un cache n'a pas de port web : les autres le joignent sur le réseau du projet." }
                            }
                        }
                    }
                    section.card {
                        div.card-h { div.step-h { span.step-n { "3" } h3 { "Qui peut le joindre" } } }
                        div.card-b.sadd-opts {
                            label.tile {
                                input type="radio" name="access" value="internal" checked[acc_on("internal")];
                                span.radio {}
                                b { "Seulement les conteneurs du projet" }
                                span.d { "Aucune adresse publique. Les autres le joignent sous " code data-v="short" { (v.short) } "." }
                            }
                            label.tile {
                                input type="radio" name="access" value="subdomain" checked[acc_on("subdomain")];
                                span.radio {}
                                b { "Un sous-domaine à lui" " " span.tag { "par défaut" } }
                                span.d {
                                    @if ip {
                                        "Un port de l'IP du serveur, " span.mono { "https://" (st.cfg.domain) ":…" }
                                    } @else {
                                        span.mono.accent { (n) "-" span data-v="short" { (v.short) } "." (base) }
                                    }
                                    ", réservé aux profils DevHub connectés (Privé). Rendu public plus tard dans l'onglet Réseau."
                                }
                            }
                            label.tile {
                                input type="radio" name="access" value="path" checked[acc_on("path")];
                                span.radio {}
                                b { "Un chemin sur l'adresse du projet" }
                                span.d { span.mono { (n) "." (base) span data-v="path" { (v.path) } } " → " span.mono { span data-v="short" { (v.short) } ":" span data-v="port" { (v.port) } } ". Pratique pour une API servie sous le même nom que le site (pas de CORS). Le préfixe est retiré avant d'arriver à l'appli, sauf si on coche « garder le chemin »." }
                            }
                            div.sadd-path data-for-access="path" {
                                label.field { span.lbl { "Chemin" } input.mono-input name="path" value=(v.path) placeholder="/api" autocomplete="off" spellcheck="false"; }
                                label.row.tight { input type="checkbox" name="keep" value="1" checked[v.keep]; "Garder le chemin" }
                            }
                        }
                    }
                    section.card {
                        div.card-h { div.step-h { span.step-n { "4" } h3 { "Connexions" } } span.sub.hide-m { "variables ajoutées par DevHub" } }
                        div.card-b.sadd-links {
                            @for d in &dbs {
                                @let (key, _, _) = d.connection().unwrap_or_default();
                                label.row.tight {
                                    input type="checkbox" name="recv" value=(d.name) data-key=(key) checked[v.recv.contains(&d.name)];
                                    span { "Recevoir " code { (key) } " de " b.mono { (d.short_name()) } }
                                }
                            }
                            @for a in &apps {
                                label.row.tight {
                                    input type="checkbox" name="give" value=(a.name) checked[v.give.contains(&a.name)];
                                    span { "Donner " code data-v="givevar" { (stacks::url_var(&v.short)) } " à " b.mono { (a.short_name()) } " " span.dim { "(recrée " (a.short_name()) ")" } }
                                }
                            }
                            @if dbs.is_empty() && apps.is_empty() { p.muted style="margin:0" { "Aucun autre conteneur à relier." } }
                        }
                    }
                }
                aside.stack.sadd-side {
                    section.card {
                        div.card-h { h3 { "Ce qui sera créé" } }
                        div.card-b {
                            ul.sadd-recap {
                                li data-for-src="git" { (icon_c("check", "sm")) span { "Image construite depuis " span.mono data-v="repo" { (v.repo) } "@" span.mono data-v="branch" { (if v.branch.is_empty() { "main" } else { &v.branch }) } } }
                                li data-for-src="image" { (icon_c("check", "sm")) span { "Image " span.mono data-v="image" { (v.image) } } }
                                li data-for-src="template" { (icon_c("check", "sm")) span { "Modèle " span data-v="template" { (super::projects::tpl_label(&v.template).0) } } }
                                li { (icon_c("check", "sm")) span { "Conteneur " span.mono data-v="short" { (v.short) } " sur " span.mono { (docker::stack_network(n)) } } }
                                li data-for-access="internal" { (icon_c("check", "sm")) span { "Aucune adresse : seuls les conteneurs du projet le joignent" } }
                                li data-for-access="subdomain" { (icon_c("check", "sm")) span {
                                    "Adresse " @if ip { span.mono { (st.cfg.domain) ":…" } } @else { span.mono { (n) "-" span data-v="short" { (v.short) } "." (base) } } ", privée"
                                } }
                                li data-for-access="path" { (icon_c("check", "sm")) span { "Chemin " span.mono { (n) "." (base) span data-v="path" { (v.path) } } } }
                                li data-when="vars" hidden[v.recv.is_empty()] { (icon_c("check", "sm")) span { "Variables : " span.mono data-v="vars" { (v.recv.iter().filter_map(|r| members.iter().find(|m| &m.name == r)).filter_map(|m| m.connection()).map(|c| c.0).collect::<Vec<_>>().join(", ")) } } }
                                li data-when="give" hidden[v.give.is_empty()] { (icon_c("check", "sm")) span { "Son adresse donnée à " span.mono data-v="give" { (v.give.iter().filter_map(|g| members.iter().find(|m| &m.name == g)).map(|m| m.short_name()).collect::<Vec<_>>().join(", ")) } } }
                                li { (icon_c("check", "sm")) span { span.mono data-v="mem" { (mem_new) } " Mo de RAM, " span.mono data-v="cpus" { (cpu_new) } " vCPU" } }
                            }
                            details.sadd-res open[!v.memory_mb.is_empty() || !v.cpus.is_empty()] {
                                summary { span.link { "Changer les ressources" } }
                                div.grid2 {
                                    label.field { span.lbl { "RAM max (Mo)" } input.mono-input name="memory_mb" type="number" min="64" max=[(h.mem_total_mb > 0).then_some(h.mem_total_mb)] step="64" value=(v.memory_mb) placeholder=(def_mb); }
                                    label.field { span.lbl { "CPU max (cœurs)" } input.mono-input name="cpus" type="number" min="0.1" max=[(h.ncpu > 0).then_some(h.ncpu)] step="0.1" value=(v.cpus) placeholder=(def_cpu); }
                                }
                                p.help { "Vide : le défaut du serveur (" (def_mb) " Mo, " (def_cpu) " vCPU)." }
                            }
                        }
                        div.card-f.row {
                            button.btn.primary data-add hidden[over] { (icon("plus")) "Ajouter et démarrer" }
                            button.btn.primary data-raise name="raise" value="1" hidden[!over] disabled[raise.is_err()] { (icon("arrow-up")) "Relever le plafond et ajouter" }
                            a.btn.ghost href=(back) { "Annuler" }
                        }
                    }
                    div #sadd-total data-mem=(mem_now) data-cpus=(cpu_now) data-def-mem=(def_mb) data-def-cpus=(def_cpu)
                        data-cap-mem=[s.memory_mb] data-cap-cpus=[s.cpus] data-fit-mem=[fit.0] data-fit-cpus=[fit.1]
                        data-host-mem=[(h.mem_total_mb > 0).then_some(h.mem_total_mb)] data-host-cpus=[(h.ncpu > 0).then_some(h.ncpu)] {
                        (alert(if over { "warn" } else { "info" }, html! {
                            "Mémoire du projet après ajout : " b.mono { span data-v="total-mem" { (mem_now + mem_new) } @if let Some(c) = s.memory_mb { " / " (c) } " Mo" }
                            @if s.memory_mb.is_some() { " (plafond)" }
                            ", processeur " b.mono { span data-v="total-cpus" { (format!("{}", ((cpu_now + cpu_new) * 10.0).round() / 10.0)) } @if let Some(c) = s.cpus { " / " (c) } " vCPU" }
                            ". " "Conteneurs du projet après ajout : " (members.len() + 1) "."
                            div.sadd-raise data-when="over" hidden[!over] {
                                p data-when="room" hidden[raise.is_err()] {
                                    "C'est plus que le plafond du projet. " b { "Relever le plafond et ajouter" } " le passe à "
                                    b.mono {
                                        span data-need="mem" hidden[!mem_up] { span data-v="need-mem" { (need_mem.unwrap_or_default()) } " Mo de RAM" }
                                        span data-need="and" hidden[!(mem_up && cpu_up)] { " et " }
                                        span data-need="cpus" hidden[!cpu_up] { span data-v="need-cpus" { (need_cpus.unwrap_or_default()) } " vCPU" }
                                    }
                                    ", juste ce qu'il faut. Ou baisse la limite du conteneur."
                                }
                                p data-when="no-room" hidden[raise.is_ok()] {
                                    "Le serveur n'a que "
                                    span data-short="mem" hidden[!short_mem] { (h.mem_total_mb) " Mo de RAM" }
                                    span data-short="and" hidden[!(short_mem && short_cpus)] { " et " }
                                    span data-short="cpus" hidden[!short_cpus] { (h.ncpu) " vCPU" }
                                    " : même en relevant le plafond, ce ne serait pas assez. Baisse la limite du conteneur."
                                }
                            }
                        }))
                    }
                }
            }
        }
    };
    let crumb = if from_container {
        (s.label().to_string(), Some(format!("/projects/{n}")))
    } else {
        (s.label().to_string(), Some(format!("/stacks/{n}")))
    };
    render(
        ctx,
        Shell {
            title: "Ajouter un conteneur",
            nav: Nav::Projects,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Projets".into(), Some("/projects".into())),
                crumb,
                ("Ajouter un conteneur".into(), None),
            ],
            actions: html! {},
        },
        body,
    )
}

/// The container asked for by the form.
pub fn parse(form: &[(String, String)]) -> Result<NewContainer, String> {
    let get = |k: &str| {
        form.iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let all = |k: &str| {
        form.iter()
            .filter(|(a, _)| a == k)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
    };
    let source = match get("source").as_str() {
        "template" => Source::Template(get("template")),
        "image" => Source::Image(get("image")),
        "git" => Source::Git {
            repo: get("repo"),
            branch: Some(get("branch")).filter(|b| !b.is_empty()),
        },
        other => return Err(format!("source inconnue : {other}")),
    };
    let access = match get("access").as_str() {
        "internal" | "" => Access::Internal,
        "subdomain" => Access::Subdomain,
        "path" => Access::Path {
            path: get("path"),
            keep: !get("keep").is_empty(),
        },
        other => return Err(format!("accès inconnu : {other}")),
    };
    let (short, title) = stacks::short_ident(&get("short"))?;
    Ok(NewContainer {
        short,
        title,
        source,
        port: opt_num::<u16>(&get("port"))?.filter(|p| *p > 0),
        access,
        receive: all("recv"),
        give: all("give"),
        memory_mb: opt_num::<i64>(&get("memory_mb"))?,
        cpus: opt_num::<f64>(&get("cpus").replace(',', "."))?,
    })
}

/// POST /stacks/{name}/add (`from_container=1`: `name` is a project of one container that
/// becomes a project of several).
pub async fn add(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Redirect, Response> {
    let who = auth::require_admin(&st, &jar)?;
    let from = form.iter().any(|(k, v)| k == "from_container" && v == "1");
    let back = |e: String| {
        let kept = form
            .iter()
            .filter(|(k, _)| k != "from_container" && k != "raise");
        let qs = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(kept)
            .append_pair("err", &e)
            .finish();
        let page = if from {
            format!("/projects/{name}/add-container")
        } else {
            format!("/stacks/{name}/add")
        };
        Redirect::to(&format!("{page}?{qs}"))
    };
    let nc = match parse(&form) {
        Ok(nc) => nc,
        Err(e) => return Ok(back(e)),
    };
    // « Relever le plafond et ajouter »: the project's ceilings raised just enough first, put
    // back if the container can't be added. A project made by `grow` has no ceiling yet.
    let mut raised = None;
    if !from && form.iter().any(|(k, v)| k == "raise" && v == "1") {
        match stacks::raise_caps(&st, &name, "", nc.memory_mb, nc.cpus, &who.actor()) {
            Ok(r) => raised = r,
            Err(e) => return Ok(back(e)),
        }
    }
    let res = if from {
        stacks::grow(&st, &name, &nc, &who.actor()).await
    } else {
        stacks::add_container(&st, &name, &nc, &who.actor()).await
    };
    match res {
        Ok((p, warnings)) => {
            let shown = crate::db::get_stack(&st.db.lock().unwrap(), &name)
                .map(|s| s.label().to_string())
                .unwrap_or_else(|| name.clone());
            let mut msg = format!(
                "{} ajouté à {shown} : son image se prépare, il démarre ensuite.",
                p.short_label()
            );
            if let Some((_, after)) = raised {
                msg.push_str(&format!(
                    " Plafond du projet relevé à {}.",
                    caps_text(after)
                ));
            }
            let ok = with_param(&format!("/stacks/{name}"), "ok", &msg);
            Ok(Redirect::to(&if warnings.is_empty() {
                ok
            } else {
                with_param(&ok, "err", &warnings.join(" · "))
            }))
        }
        Err(e) => {
            if let Some((before, _)) = raised {
                let _ = stacks::set_caps(&st, &name, before.0, before.1, &who.actor());
            }
            Ok(back(e))
        }
    }
}

/// « 448 Mo de RAM, 2 vCPU »: a project's ceilings, those it has.
pub(crate) fn caps_text(caps: stacks::Caps) -> String {
    let mem = caps.0.map(|m| format!("{m} Mo de RAM"));
    let cpus = caps.1.map(|c| format!("{c} vCPU"));
    mem.into_iter().chain(cpus).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use crate::stacks::{Access, Source};

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn roles_give_sensible_starts() {
        let r = super::role("cache");
        assert_eq!(
            (r.source, r.template, r.port, r.access),
            ("template", "redis", None, "internal")
        );
        assert!(!r.receive && r.memory_mb == Some(256));
        let r = super::role("db");
        assert_eq!((r.template, r.access), ("postgres", "internal"));
        assert_eq!(super::role("worker").port, None);
        assert_eq!(super::role("front").port, Some(3000));
        assert_eq!(super::role("api").port, Some(8080));
        assert_eq!(super::role("other").source, "image");
        // Unknown: an API.
        assert_eq!(super::role("nope").key, "api");
        for r in super::ROLES {
            crate::stacks::valid_short(r.short).unwrap();
            assert!(
                crate::stacks::container_templates().any(|t| t == r.template),
                "{}",
                r.key
            );
        }
        assert_eq!(super::free_short("api", &["web", "db"]), "api");
        assert_eq!(super::free_short("api", &["api", "api2"]), "api3");
        assert_eq!(super::default_role(false, &[]), "front");
        assert_eq!(super::default_role(true, &["web"]), "api");
        assert_eq!(super::default_role(true, &["web", "api"]), "worker");
    }

    #[test]
    fn limits_fit_under_the_ceiling() {
        // 4096 MB ceiling, 1792 MB taken: 2304 MB left (a multiple of 64), 1.5 CPU.
        assert_eq!(
            super::room((Some(4096), Some(4.0)), (1792, 2.5)),
            (Some(2304), Some(1.5))
        );
        assert_eq!(super::room((None, None), (1792, 2.5)), (None, None));
        assert_eq!(super::room((Some(1000), None), (1100, 0.0)).0, Some(0));
        // The default fits: nothing to fill in. It doesn't: what is left.
        assert_eq!(super::fitted(4096, None, false), None);
        assert_eq!(super::fitted(4096, Some(2304), false), Some(2304));
        assert_eq!(super::fitted(256, Some(2304), true), Some(256));
        assert_eq!(super::fitted(2.0, Some(1.5), false), Some(1.5));
    }

    #[test]
    fn the_form_becomes_a_container() {
        let nc = super::parse(&pairs(&[
            ("role", "api"),
            ("source", "git"),
            ("repo", "https://example.com/a.git"),
            ("branch", ""),
            ("short", "Admin"),
            ("port", "4000"),
            ("access", "path"),
            ("path", "/admin"),
            ("recv", "shop-db"),
            ("recv", "shop-cache"),
            ("give", "shop-web"),
            ("memory_mb", ""),
            ("cpus", "0,5"),
        ]))
        .unwrap();
        assert_eq!(nc.short, "admin");
        assert_eq!(
            nc.source,
            Source::Git {
                repo: "https://example.com/a.git".into(),
                branch: None
            }
        );
        assert_eq!(nc.port, Some(4000));
        assert_eq!(
            nc.access,
            Access::Path {
                path: "/admin".into(),
                keep: false
            }
        );
        assert_eq!(nc.receive, ["shop-db", "shop-cache"]);
        assert_eq!(nc.give, ["shop-web"]);
        assert_eq!((nc.memory_mb, nc.cpus), (None, Some(0.5)));
        let nc = super::parse(&pairs(&[
            ("source", "template"),
            ("template", "redis"),
            ("short", "cache"),
            ("port", ""),
            ("access", "internal"),
        ]))
        .unwrap();
        assert_eq!(
            (nc.source, nc.port, nc.access),
            (Source::Template("redis".into()), None, Access::Internal)
        );
        assert!(super::parse(&pairs(&[("source", "ftp")])).is_err());
        assert!(super::parse(&pairs(&[("source", "image"), ("port", "abc")])).is_err());
        assert!(super::parse(&pairs(&[("source", "image"), ("access", "public")])).is_err());
    }
}
