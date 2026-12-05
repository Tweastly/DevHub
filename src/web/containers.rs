//! The server's other containers (not created by this DevHub): cards and rows in the projects
//! list, a page with their details, logs, terminal, CPU and RAM limits, start / stop / restart.
//! Administrators see them all and may make one part of a project: followed as it is
//! (`followed`, « Suivre ») or made again by DevHub (`takeover`, « Reprendre »). The profiles
//! that see that project then see it too.

use super::*;
use crate::auth::Need;
use crate::docker::{self, Detail, Other, OtherKind};
use crate::followed;
use crate::takeover::{self, PortChoice};
use axum::extract::{Path, Query, State};
use axum::response::Redirect;
use axum::Form;

/// State of another container (as listed just now) with its CPU and RAM from the
/// collector's cache, while it runs.
pub fn status(ctx: &Ctx, o: &Other) -> Status {
    let mut s = if o.state == "running" {
        ctx.stats
            .get(&docker::other_key(&o.name))
            .cloned()
            .unwrap_or_default()
    } else {
        Status::default()
    };
    s.state = o.state.clone();
    if s.mem_limit == 0
        || (ctx.host.mem_total_mb > 0 && s.mem_limit / 1_048_576 > ctx.host.mem_total_mb as u64)
    {
        s.mem_limit = ctx.host.mem_total_mb.max(0) as u64 * 1_048_576;
    }
    s
}

/// The containers to show: every one for an administrator, those followed in the projects
/// it sees for anyone else.
pub async fn list(ctx: &Ctx) -> Vec<(Other, Detail)> {
    let followed = db::followed(&ctx.st.db.lock().unwrap());
    if !ctx.profile.admin && !followed.iter().any(|(_, p)| ctx.profile.sees(p)) {
        return Vec::new();
    }
    let d = &ctx.st.docker;
    let names: Vec<String> = db::list_projects(&ctx.st.db.lock().unwrap())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.name)
        .collect();
    let mut others = docker::others(d, &names, ctx.st.cfg.self_container.as_deref()).await;
    others.retain(|o| {
        ctx.profile.admin
            || followed
                .iter()
                .any(|(c, p)| *c == o.name && ctx.profile.sees(p))
    });
    let details =
        futures_util::future::join_all(others.iter().map(|o| docker::container_detail(d, &o.id)))
            .await;
    others.into_iter().zip(details).collect()
}

/// Setting: every container created outside DevHub hidden from the projects list.
pub const HIDE_ALL: &str = "hide_others";

/// What the projects list hides: (all of them, those hidden one by one).
pub fn hidden(st: &AppState) -> (bool, std::collections::HashSet<String>) {
    let c = st.db.lock().unwrap();
    (
        db::setting(&c, HIDE_ALL).is_some(),
        db::hidden_containers(&c),
    )
}

/// Shown only under « Hors DevHub » when it is hidden from the list.
fn hidden_chip(ctx: &Ctx, o: &Other) -> Markup {
    let (all, one) = hidden(&ctx.st);
    html! { @if ctx.profile.admin && (all || one.contains(&o.name)) { span.chip title="Masqué de la liste des projets" { (icon_c("eye-off", "sm")) "masqué" } } }
}

/// "Masquer" / "Afficher" in the projects list (administrators).
fn hide_button(ctx: &Ctx, o: &Other, back: &str, label: bool) -> Markup {
    let hidden = db::hidden_containers(&ctx.st.db.lock().unwrap()).contains(&o.name);
    html! {
        @if ctx.profile.admin {
            form.inline method="post" action="/containers-visibility" {
                input type="hidden" name="name" value=(o.name);
                input type="hidden" name="hide" value=(if hidden { "0" } else { "1" });
                input type="hidden" name="back" value=(back);
                @if label {
                    button.btn.sm.ghost type="submit" { (icon_c(if hidden { "eye" } else { "eye-off" }, "sm")) @if hidden { "Afficher dans la liste" } @else { "Masquer de la liste" } }
                } @else {
                    @let t = if hidden { "Afficher dans la liste des projets" } else { "Masquer de la liste des projets" };
                    button.icon-btn.sm type="submit" title=(t) aria-label={(t) " : " (o.name)} { (icon(if hidden { "eye" } else { "eye-off" })) }
                }
            }
        }
    }
}

/// The project it is followed in, if any.
fn followed_in(ctx: &Ctx, o: &Other) -> Option<String> {
    db::followed_in(&ctx.st.db.lock().unwrap(), &o.name)
}

fn may(ctx: &Ctx, o: &Other, need: Need) -> bool {
    followed::allowed(&ctx.profile, followed_in(ctx, o).as_deref(), need)
}

/// The page of a project: of several containers, or of one.
fn project_url(st: &AppState, p: &str) -> String {
    if db::get_stack(&st.db.lock().unwrap(), p).is_some() {
        format!("/stacks/{p}")
    } else {
        format!("/projects/{p}")
    }
}

fn followed_chip(ctx: &Ctx, o: &Other) -> Markup {
    html! {
        @if let Some(p) = followed_in(ctx, o) {
            a.chip.pub href=(project_url(&ctx.st, &p)) title="Suivi dans ce projet : DevHub le pilote sans l'avoir créé" { (icon_c("link", "sm")) "suivi · " (p) }
        }
    }
}

fn kind_chip(k: &OtherKind) -> Markup {
    let (label, class) = match k {
        OtherKind::DevHub => ("DevHub · ce panel".to_string(), "pub"),
        OtherKind::Helper(t) => (format!("DevHub · {t}"), ""),
        OtherKind::Nested(p) => (format!("autre DevHub · {p}"), ""),
        OtherKind::Compose(p) => (format!("compose · {p}"), ""),
        OtherKind::Plain => ("hors DevHub".to_string(), ""),
    };
    html! { span class={"chip " (class)} title="Conteneur créé hors de la liste des projets de DevHub" { (label) } }
}

fn avatar(o: &Other) -> Markup {
    html! {
        span.avatar.oc {
            @match o.kind {
                OtherKind::DevHub | OtherKind::Helper(_) => (logo(16)),
                OtherKind::Compose(_) => (icon("layers")),
                _ => (icon("box")),
            }
        }
    }
}

fn port_text(p: &(u16, u16, String)) -> String {
    let proto = if p.2 == "tcp" {
        String::new()
    } else {
        format!("/{}", p.2)
    };
    if p.0 == p.1 {
        format!(":{}{proto}", p.0)
    } else {
        format!(":{}→{}{proto}", p.0, p.1)
    }
}

fn page_url(o: &Other) -> String {
    format!("/containers/{}", o.name)
}

/// Start / stop / restart buttons, when DevHub may act on it and this profile may manage it.
fn actions(ctx: &Ctx, o: &Other, running: bool, back: &str, class: &str) -> Markup {
    let base = page_url(o);
    html! {
        @if o.controllable() && may(ctx, o, Need::Manage) {
            @if running {
                form.inline method="post" action={(base) "/stop"} data-confirm={"Arrêter " (o.name) " ?"} data-confirm-body="Ce conteneur n'a pas été créé par DevHub : ce qui l'a lancé (compose, un script…) peut compter sur lui." data-tone="warn" data-confirm-ok="Arrêter" {
                    input type="hidden" name="back" value=(back);
                    button class={"btn sm danger-outline " (class)} { "Arrêter" }
                }
                form.inline method="post" action={(base) "/restart"} {
                    input type="hidden" name="back" value=(back);
                    button.icon-btn.sm type="submit" title="Redémarrer" aria-label={"Redémarrer " (o.name)} { (icon("refresh")) }
                }
            } @else {
                form.inline method="post" action={(base) "/start"} {
                    input type="hidden" name="back" value=(back);
                    button.btn.sm.primary { (icon_c("play", "sm")) "Démarrer" }
                }
            }
        }
    }
}

/// Card in the projects grid, in the style of a project card, without its colour.
pub fn card(ctx: &Ctx, o: &Other, det: &Detail) -> Markup {
    let s = status(ctx, o);
    let key = docker::other_key(&o.name);
    let running = s.state == "running";
    let mem_used = mb(s.mem_used);
    let mem_max = mb(s.mem_limit);
    let cpu_max = ctx.host.ncpu.max(1) as f64 * 100.0;
    html! {
        article.card.pcard.ocard {
            a.ptop href=(page_url(o)) aria-label={"Détails de " (o.name)} {
                div.hd {
                    (avatar(o))
                    div.t { span.nm { (o.name) } span.paddr { (o.image) } }
                    span class={"pill bare " (s.state)} data-live={(key) ":state"} { (state_label(&s.state)) }
                }
                @if running {
                    div.gauges {
                        div.g {
                            div.row { span { "CPU" } b data-live={(key) ":cpu"} { (format!("{:.1} %", s.cpu_pct)) } }
                            (bar(pct(s.cpu_pct, cpu_max), Some(format!("{key}:cpubar")), ""))
                        }
                        div.g {
                            div.row { span { "RAM" } b { span data-live={(key) ":mem"} { (mem_used) } span.dim { " / " (mem_max) " Mo" } } }
                            (bar(pct(mem_used as f64, mem_max as f64), Some(format!("{key}:membar")), ""))
                        }
                    }
                } @else {
                    p.stopnote {
                        (state_label(&s.state))
                        @if let Some(t) = det.finished_at.filter(|t| *t > 0) { " " (ago(t)) }
                        @if let Some(c) = det.exit_code.filter(|c| *c != 0) { " · code " span.err { (c) } }
                        @if det.oom_killed { " · " span.dim { "mémoire saturée" } }
                    }
                }
                div.chips {
                    (kind_chip(&o.kind))
                    (followed_chip(ctx, o))
                    (hidden_chip(ctx, o))
                    @for p in &o.ports { span.chip.mono { (port_text(p)) } }
                    @if running {
                        @if let Some(t) = det.started_at {
                            @let up = crate::timefmt::duration(db::now() - t);
                            span.up title={"En ligne depuis " (up)} { (icon_c("clock", "sm")) (up) }
                        }
                    }
                }
            }
            div.ft {
                a.btn.sm.ghost href={(page_url(o)) "#logs"} { "Journaux" }
                div.row.tight.end { (hide_button(ctx, o, "/projects", false)) (actions(ctx, o, running, "/projects", "")) }
            }
        }
    }
}

/// Row of the projects table (list view).
pub fn row(ctx: &Ctx, o: &Other, select: bool) -> Markup {
    let s = status(ctx, o);
    let key = docker::other_key(&o.name);
    let running = s.state == "running";
    let (used, max) = (mb(s.mem_used), mb(s.mem_limit));
    html! {
        tr.orow {
            @if select { td.psel-c {} }
            td { a.cell-p href=(page_url(o)) { (avatar(o)) span { b { (o.name) } span.mono { (o.image) } } } }
            td { span class={"pill " (s.state)} data-live={(key) ":state"} { (state_label(&s.state)) } }
            td.num.mono { span data-live={(key) ":cpu"} { @if running { (format!("{:.1} %", s.cpu_pct)) } @else { "—" } } }
            td.hide-m {
                div.mem {
                    @if running {
                        span.mono { span data-live={(key) ":mem"} { (used) } " / " span data-live={(key) ":memmax"} { (max) } " Mo" }
                        (bar(pct(used as f64, max as f64), Some(format!("{key}:membar")), ""))
                    } @else { span.mono.dim { "—" } div.bar {} }
                }
            }
            td.hide-m { div.row.tight { (kind_chip(&o.kind)) (followed_chip(ctx, o)) (hidden_chip(ctx, o)) @for p in &o.ports { span.chip { (port_text(p)) } } } }
            td { div.row.tight.end { (hide_button(ctx, o, "/projects?view=list", false)) (actions(ctx, o, running, "/projects?view=list", "")) a.btn.sm href=(page_url(o)) { "Ouvrir" } } }
        }
    }
}

// ---------- Page of one container ----------

fn info_row(label: &str, value: Markup) -> Markup {
    html! { tr { td.muted { (label) } td { (value) } } }
}

/// The projects a container may join, for the select of the forms.
fn project_options(targets: &[(String, bool)], selected: Option<&str>) -> Markup {
    html! {
        @for (name, several) in targets {
            option value=(name) selected[selected == Some(name.as_str())] { (name) @if *several { " · plusieurs conteneurs" } }
        }
    }
}

/// What a value of a variable shows: secrets hidden.
fn env_line(k: &str) -> Markup {
    let k_up = k.to_ascii_uppercase();
    let secret = ["SECRET", "KEY", "TOKEN", "PASSWORD", "PASS", "PRIVATE"]
        .iter()
        .any(|w| k_up.contains(w));
    html! { code { (k) } @if secret { " " span.dim { "(masquée)" } } }
}

/// Recap of what « Reprendre » keeps, copies and leaves.
fn plan_recap(ctx: &Ctx, plan: &takeover::Plan) -> Markup {
    let ok = |body: Markup| html! { li { (icon_c("check", "sm")) span { (body) } } };
    let no = |body: Markup| html! { li.no { (icon_c("alert", "sm")) span { (body) } } };
    html! {
        ul.recap {
            @for b in &plan.blockers { li.err { (icon_c("error", "sm")) span { "Impossible : " (b) } } }
            (ok(html! { "Image " span.mono { (plan.image) } }))
            @for (bind, src, dest) in &plan.mounts {
                @if *bind {
                    (no(html! { "Dossier du serveur " span.mono { (src) } " monté sur " span.mono { (dest) } " : copié dans un volume DevHub, le dossier reste tel quel" }))
                } @else {
                    (ok(html! { "Volume " span.mono { (src) } " (" span.mono { (dest) } ") : copié dans un volume DevHub, l'ancien est gardé" }))
                }
            }
            @if !plan.env.is_empty() {
                (ok(html! { (plan.env.len()) " variable(s) : " @for (i, k) in plan.env.keys().enumerate() { @if i > 0 { ", " } (env_line(k)) } }))
            }
            @if !plan.command.is_empty() { (ok(html! { "Commande " code { (plan.command.join(" ")) } })) }
            @if !plan.entrypoint.is_empty() { (ok(html! { "Point d'entrée " code { (plan.entrypoint.join(" ")) } })) }
            @for n in &plan.networks { (ok(html! { "Réseau " span.mono { (n.network) } " : rejoint, sous le nom " span.mono { (n.aliases.first().cloned().unwrap_or_default()) } })) }
            @match (plan.memory_mb, plan.cpus) {
                (None, None) => (no(html! { "Pas de limite : DevHub lui donne celles par défaut (" (ctx.default_mb()) " Mo, " (ctx.default_cpus()) " vCPU), modifiables ensuite" })),
                (m, c) => (ok(html! { "Limites : " @if let Some(m) = m { (m) " Mo" } @if m.is_some() && c.is_some() { ", " } @if let Some(c) = c { (c) " vCPU" } })),
            }
            @if !plan.autostart { (no(html! { "Ne redémarrait pas seul : il restera ainsi (réglable ensuite)" })) }
            @for l in &plan.left { (no(html! { "Non repris : " (l) })) }
        }
    }
}

pub async fn page(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx(&st, &jar)?;
    let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.name)
        .collect();
    if let Some(p) = names.iter().find(|p| docker::container_name(p) == name) {
        if ctx.profile.sees(p) {
            return Err(Redirect::to(&format!("/projects/{p}")).into_response());
        }
    }
    let followed_project = db::followed_in(&st.db.lock().unwrap(), &name);
    if !followed::allowed(&ctx.profile, followed_project.as_deref(), Need::See) {
        return Err(Oops::page().in_app(&ctx));
    }
    let Some(o) = docker::other(&st.docker, &names, st.cfg.self_container.as_deref(), &name).await
    else {
        return Err(Oops::page().in_app(&ctx));
    };
    let info = st.docker.inspect_container(&o.id, None).await.ok();
    let det = docker::container_detail(&st.docker, &o.id).await;
    let s = status(&ctx, &o);
    let running = s.state == "running";
    let key = docker::other_key(&o.name);
    let logs = docker::container_logs(&st.docker, &o.id, 400).await;
    let cfg = info
        .as_ref()
        .and_then(|i| i.config.clone())
        .unwrap_or_default();
    let labels = cfg.labels.clone().unwrap_or_default();
    let mounts = info
        .as_ref()
        .and_then(|i| i.mounts.clone())
        .unwrap_or_default();
    let networks: Vec<String> = info
        .as_ref()
        .and_then(|i| i.network_settings.as_ref())
        .and_then(|n| n.networks.as_ref())
        .map(|n| n.keys().cloned().collect())
        .unwrap_or_default();
    let hc = info
        .as_ref()
        .and_then(|i| i.host_config.clone())
        .unwrap_or_default();
    let network_mode = hc.network_mode.clone().unwrap_or_default();
    let restart = hc
        .restart_policy
        .as_ref()
        .and_then(|r| r.name)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let cmd = cfg.cmd.clone().unwrap_or_default().join(" ");
    let created = info
        .as_ref()
        .and_then(|i| i.created.as_deref())
        .and_then(crate::timefmt::parse_rfc3339);
    let here = page_url(&o);
    let manage = o.controllable() && may(&ctx, &o, Need::Manage);
    let shell = o.controllable() && running && may(&ctx, &o, Need::Shell);
    let no_shell = shell && matches!(docker::shell_of(&st.docker, &o.id).await, Ok(None));
    // Its limits now: none set = the whole server.
    let mem_limit = hc
        .memory
        .filter(|m| *m > 0)
        .map(|m| m / 1_048_576)
        .filter(|m| ctx.host.mem_total_mb <= 0 || *m < ctx.host.mem_total_mb);
    let cpu_limit = hc
        .nano_cpus
        .filter(|c| *c > 0)
        .map(|c| c as f64 / 1e9)
        .filter(|c| *c < ctx.host.ncpu.max(1) as f64);
    // « Rattacher » (administrators): where it could go, and what « Reprendre » would make of it.
    let attach = ctx.profile.admin && o.attachable();
    let targets = if attach {
        followed::targets(&st)
    } else {
        Vec::new()
    };
    let stacks: Vec<&String> = targets
        .iter()
        .filter(|(_, several)| *several)
        .map(|(n, _)| n)
        .collect();
    let mut plans: Vec<(Other, takeover::Plan)> = Vec::new();
    if attach {
        let mut pile: Vec<Other> = vec![o.clone()];
        if let OtherKind::Compose(p) = &o.kind {
            let all = docker::others(&st.docker, &names, st.cfg.self_container.as_deref()).await;
            pile.extend(all.into_iter().filter(|x| {
                x.name != o.name && x.attachable() && x.kind == OtherKind::Compose(p.clone())
            }));
        }
        for x in pile {
            if let Ok(seen) = takeover::seen(&st, &x).await {
                plans.push((x, takeover::plan(&seen)));
            }
        }
    }
    let pile_name = match &o.kind {
        OtherKind::Compose(p) => takeover::slug(p),
        _ => String::new(),
    };
    let body = html! {
        div.page-head {
            div.row.tight style="flex-wrap:nowrap;gap:14px" {
                (avatar(&o))
                div {
                    h1 { (o.name) }
                    p.lead.row.tight {
                        span class={"pill " (s.state)} data-live={(key) ":state"} { (state_label(&s.state)) }
                        (kind_chip(&o.kind))
                        (followed_chip(&ctx, &o))
                        span.mono.dim { (o.image) }
                    }
                }
            }
            div.acts { (hide_button(&ctx, &o, &here, true)) (actions(&ctx, &o, running, &here, "")) }
        }
        (flash(&q))
        @if !o.controllable() {
            div style="margin-bottom:20px" { (alert("info", html! {
                @if o.kind == OtherKind::DevHub { "Le conteneur de DevHub lui-même : il se redémarre par une mise à jour, ou sur le serveur avec " code { "docker restart devhub" } "." }
                @else { "Un conteneur temporaire de DevHub : il disparaît ou se remplace tout seul à la prochaine tâche." }
            })) }
        } @else if let Some(p) = &followed_project {
            div style="margin-bottom:20px" { (alert("info", html! {
                "Suivi dans le projet " a href=(project_url(&st, p)) { b { (p) } } " : DevHub le démarre, l'arrête, ouvre son terminal et change ses limites, sans l'avoir créé. "
                "Ses variables, ses ports et son image restent gérés par ce qui l'a lancé"
                @if let OtherKind::Compose(c) = &o.kind { " (compose " span.mono { (c) } ")" }
                "."
            })) }
        } @else {
            div style="margin-bottom:20px" { (alert("info", html! { "Ce conteneur n'a pas été créé par DevHub. Pour le gérer d'ici, rattache-le à un projet : suivi tel quel, ou repris par DevHub." })) }
        }
        div.grid2 style="margin-bottom:24px" {
            div.card {
                div.card-h { h3 { "Utilisation" } }
                div.card-b {
                    @if running {
                        div.g style="margin-bottom:14px" {
                            div.row style="justify-content:space-between" { span.muted { "CPU" } b.mono data-live={(key) ":cpu"} { (format!("{:.1} %", s.cpu_pct)) } }
                            (bar(pct(s.cpu_pct, ctx.host.ncpu.max(1) as f64 * 100.0), Some(format!("{key}:cpubar")), ""))
                        }
                        div.g {
                            div.row style="justify-content:space-between" { span.muted { "RAM" } b.mono { span data-live={(key) ":mem"} { (mb(s.mem_used)) } " / " (mb(s.mem_limit)) " Mo" } }
                            (bar(pct(mb(s.mem_used) as f64, mb(s.mem_limit) as f64), Some(format!("{key}:membar")), ""))
                        }
                    } @else {
                        p.muted style="margin:0" {
                            (state_label(&s.state))
                            @if let Some(t) = det.finished_at.filter(|t| *t > 0) { " " (ago(t)) }
                            @if let Some(c) = det.exit_code.filter(|c| *c != 0) { " · code de sortie " b.mono { (c) } }
                            @if det.oom_killed { " · mémoire saturée" }
                        }
                    }
                    @if manage {
                        form.stack method="post" action={(here) "/limits"} style="margin-top:18px;gap:12px" {
                            div.grid2 style="gap:12px" {
                                label.field { span.lbl { "Limite de RAM " span.dim { "(Mo)" } } input.mono-input name="memory_mb" inputmode="numeric" value=[mem_limit] placeholder="aucune"; }
                                label.field { span.lbl { "Limite de CPU " span.dim { "(vCPU)" } } input.mono-input name="cpus" inputmode="decimal" value=[cpu_limit] placeholder="aucune"; }
                            }
                            p.help style="margin:0" { "Appliquées à chaud, sans redémarrage. Vide = tout le serveur (" (ctx.host.mem_total_mb) " Mo, " (ctx.host.ncpu) " vCPU)." }
                            div { button.btn.sm { "Enregistrer les limites" } }
                        }
                    }
                }
            }
            div.card {
                div.card-h { h3 { "Conteneur" } }
                table.tbl {
                    (info_row("Identifiant", html! { span.mono { (o.id.chars().take(12).collect::<String>()) } }))
                    @if let Some(t) = created { (info_row("Créé", html! { (ago(t)) })) }
                    @if running { @if let Some(t) = det.started_at { (info_row("En ligne depuis", html! { (crate::timefmt::duration(db::now() - t)) })) } }
                    @if !cmd.is_empty() { (info_row("Commande", html! { code { (cmd) } })) }
                    (info_row("Ports publiés", html! { @if o.ports.is_empty() { span.dim { "aucun" } } @else { div.row.tight { @for p in &o.ports { span.chip.mono { (port_text(p)) } } } } }))
                    (info_row("Réseau", html! { span.mono { @if network_mode == "host" { "réseau du serveur" } @else { (networks.join(", ")) } } }))
                    @if !restart.is_empty() && restart != "no" { (info_row("Redémarrage", html! { span.mono { (restart) } })) }
                    @if let Some(p) = labels.get("com.docker.compose.project") {
                        (info_row("Compose", html! { span.mono { (p) @if let Some(sv) = labels.get("com.docker.compose.service") { " › " (sv) } } }))
                    }
                    @if !mounts.is_empty() {
                        (info_row("Montages", html! {
                            div.stack style="gap:4px" {
                                @for m in &mounts {
                                    div.mono style="font-size:12px" { (m.name.clone().or_else(|| m.source.clone()).unwrap_or_default()) " → " (m.destination.clone().unwrap_or_default()) }
                                }
                            }
                        }))
                    }
                }
            }
        }
        @if attach {
            (attach_card(&ctx, &o, followed_project.as_deref(), &targets, &stacks, &plans, &pile_name))
        }
        div #logs.row style="margin-bottom:14px" {
            span.label { "Journaux du conteneur" }
            span.spacer {}
            button.fchip.on type="button" data-logfilter="all" data-target="#logpre" { "Tout" }
            button.fchip type="button" data-logfilter="err" data-target="#logpre" { "Erreurs " span.n data-errcount="#logpre" { "0" } }
        }
        div.term {
            div.term-h { span { "docker logs --tail 400 -f " (o.name) } span.end { span.live-tag #logtag { "flux actif" } } }
            pre.logs #logpre data-stream={(here) "/logs/stream"} data-tag="#logtag" { (logs) }
            div.term-f { span { "400 dernières lignes · " span data-errcount="#logpre" { "0" } " erreur(s)" } }
        }
        @if no_shell {
            div style="margin-top:24px" { (super::project::no_shell_card("")) }
        } @else if shell {
            details.card.shell #shell style="margin-top:24px" {
                summary.card-h style="cursor:pointer;border-bottom:0" {
                    h3 { "Terminal" } span.sub { "un shell dans le conteneur (bash, sinon sh)" }
                    span.end { span.pill.exited #tstate { "fermé" } }
                }
                div.term style="border-radius:0;border:0" {
                    div.term-h { span { "sh · " (o.name) } span.end #tsize { "sh" } }
                    div.term-body #term {}
                    div.keys #keys {
                        @for (label, seq) in [("Tab", "\t"), ("Ctrl", "CTRL"), ("Échap", "\x1b"), ("←", "\x1b[D"), ("↑", "\x1b[A"), ("↓", "\x1b[B"), ("→", "\x1b[C"), ("|", "|"), ("~", "~"), ("/", "/"), ("Ctrl C", "\x03")] {
                            button type="button" data-seq=(seq) { (label) }
                        }
                    }
                }
            }
            (crate::web::xterm_assets())
            script { (PreEscaped(super::project::TERMINAL_JS.replace("/projects/__NAME__/", &format!("/containers/{}/", js_safe(&o.name))))) }
        }
    };
    let mut crumbs = vec![
        ("DevHub".into(), Some("/".into())),
        ("Projets".into(), Some("/projects".into())),
    ];
    if let Some(p) = &followed_project {
        crumbs.push((p.clone(), Some(project_url(&st, p))));
    }
    crumbs.push((o.name.clone(), None));
    Ok(render(
        &ctx,
        Shell {
            title: &o.name,
            nav: Nav::Projects,
            crumbs,
            actions: html! {},
        },
        body,
    ))
}

/// A container name as it may go in a script: Docker's own characters only.
fn js_safe(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_.-".contains(*c))
        .collect()
}

/// « Rattacher à un projet »: follow it as it is, or have DevHub make it again.
fn attach_card(
    ctx: &Ctx,
    o: &Other,
    followed_project: Option<&str>,
    targets: &[(String, bool)],
    stacks: &[&String],
    plans: &[(Other, takeover::Plan)],
    pile_name: &str,
) -> Markup {
    let here = page_url(o);
    let own = plans.iter().find(|(x, _)| x.name == o.name).map(|(_, p)| p);
    let pile = plans.len() > 1;
    let compose = match &o.kind {
        OtherKind::Compose(p) => Some(p.as_str()),
        _ => None,
    };
    let with_ports: Vec<&(Other, takeover::Plan)> =
        plans.iter().filter(|(_, p)| !p.ports.is_empty()).collect();
    html! {
        div.grid2.attach style="margin-bottom:24px;align-items:start" {
            section.card.takeover {
                div.card-h {
                    h3 { @if followed_project.is_some() { "Changer de projet ou reprendre" } @else { "Rattacher à un projet" } }
                    span.sub { "pour le gérer depuis DevHub" }
                }
                form.card-b.stack method="post" action={(here) "/attach"} style="gap:20px" {
                    div.field {
                        span.lbl { "Comment DevHub le prend en main" }
                        div.access {
                            label.tile {
                                input type="radio" name="mode" value="follow" checked;
                                span.radio {}
                                b { "Suivre" }
                                span.d { "Rien n'est recréé, aucune coupure. DevHub le montre dans le projet, le démarre, l'arrête, lit ses journaux, ouvre un terminal et change ses limites CPU et RAM à chaud. Ce qui l'a lancé reste son propriétaire." }
                            }
                            label.tile {
                                input type="radio" name="mode" value="take";
                                span.radio {}
                                b { "Reprendre" }
                                span.d { "DevHub le recrée à l'identique sous son nom, avec la même image, les mêmes variables, ports et données. Ensuite tout se modifie comme un conteneur DevHub. Quelques secondes de coupure." }
                            }
                        }
                    }
                    div.if-follow.stack style="gap:14px" {
                        @if targets.is_empty() {
                            p.help style="margin:0" { "Aucun projet pour l'instant : crée-en un, ou choisis « Reprendre »." }
                        } @else {
                            label.field {
                                span.lbl { "Projet" }
                                select name="project" { (project_options(targets, followed_project)) }
                                span.help { "Il rejoint le réseau privé du projet sous le nom " span.mono { (o.short_name()) } ", et les profils qui voient ce projet le voient aussi." }
                            }
                        }
                    }
                    div.if-take.stack style="gap:14px" {
                        label.field {
                            span.lbl { "Où le mettre" }
                            select name="dest" {
                                option value="own" { "Un projet à lui seul" }
                                @if pile { option value="pile" selected { "Nouveau projet avec toute la pile compose (" (plans.len()) " conteneurs)" } }
                                @for s in stacks { option value={"stack:" (s)} { "Dans le projet " (s) } }
                            }
                        }
                        div.grid2 style="gap:12px" {
                            label.field {
                                span.lbl { "Nom du conteneur" }
                                input name="name" value=(own.map(|p| p.name.clone()).unwrap_or_default()) required maxlength="60";
                            }
                            @if pile {
                                label.field {
                                    span.lbl { "Nom du projet " span.dim { "(toute la pile)" } }
                                    input name="pile_name" value=(pile_name) maxlength="60";
                                }
                            }
                        }
                        @if pile {
                            p.help style="margin:0" {
                                "Avec toute la pile, chaque conteneur garde le nom de son service : "
                                @for (i, (_, p)) in plans.iter().enumerate() { @if i > 0 { ", " } span.mono { (p.name) } }
                                "."
                            }
                        }
                        @if !with_ports.is_empty() {
                            div.field {
                                span.lbl { "Ports ouverts sur le serveur" }
                                table.tbl {
                                    @for (x, p) in &with_ports {
                                        @for port in &p.ports {
                                            tr {
                                                td.mono { @if pile { (x.name) " · " } ":" (port.host) "→" (port.key()) @if port.local { " " span.dim { "(serveur seul)" } } }
                                                td {
                                                    select name={"port:" (x.name) ":" (port.key())} aria-label={"Port " (port.key())} {
                                                        @let d = PortChoice::default_for(port);
                                                        option value="public" selected[d == PortChoice::Public] { "Ouvert sur Internet" }
                                                        @if !port.udp { option value="web" { "Adresse HTTPS de DevHub" } }
                                                        option value="close" selected[d == PortChoice::Closed] { "Fermé (réseau privé seulement)" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                span.help { "Les projets le joignent toujours par le réseau privé : un port fermé ne coupe que l'accès depuis Internet." }
                            }
                        }
                        @if let Some(p) = own {
                            div.field { span.lbl { "Ce que DevHub a trouvé" } (plan_recap(ctx, p)) }
                        }
                        @if let Some(c) = compose {
                            (alert("warn", html! {
                                b { "DevHub supprime l'ancien conteneur." }
                                " Les autres services de la pile continuent de tourner et le fichier compose n'est pas touché. Mais un "
                                code { "docker compose up" } " dans " span.mono { (c) } " le recréerait en double : retire ce service du fichier compose."
                            }))
                        }
                    }
                    div.row {
                        button.btn.primary { (icon_c("link", "sm")) "Rattacher" }
                    }
                }
                @if followed_project.is_some() {
                    form.card-b method="post" action={(here) "/unfollow"} style="border-top:1px solid var(--border);padding-top:16px" data-confirm={"Ne plus suivre " (o.name) " ?"} data-confirm-body="Il quitte le projet et son réseau, et redevient un conteneur hors DevHub. Il continue de tourner." data-confirm-ok="Ne plus suivre" {
                        button.btn.sm.danger-outline { "Ne plus suivre" }
                    }
                }
            }
            div.stack {
                section.card {
                    div.card-h { h3 { "Suivre ou reprendre" } }
                    table.tbl.cmp {
                        thead { tr { th { "Ce que DevHub peut faire" } th { "Suivre" } th { "Reprendre" } } }
                        tbody {
                            @for (what, follow, take) in [
                                ("Démarrer, arrêter, redémarrer", "oui", "oui"),
                                ("Journaux, terminal, statistiques", "oui", "oui"),
                                ("Limites CPU et RAM", "oui, à chaud", "oui"),
                                ("Joindre le réseau du projet", "oui, à chaud", "oui"),
                                ("Variables, ports, image, commande", "non", "oui"),
                                ("Fichiers, volumes, adresse HTTPS", "non", "oui"),
                                ("Supprimer", "ne plus suivre", "oui"),
                            ] {
                                tr { td { (what) } td class=(if follow == "non" || follow == "ne plus suivre" { "dim" } else { "ok" }) { (follow) } td.ok { (take) } }
                            }
                        }
                    }
                }
                p.help style="margin:0" { "Jamais rattachables : DevHub lui-même, ses conteneurs temporaires (installation, mise à jour, construction) et ceux d'un autre DevHub." }
            }
        }
    }
}

/// Where to go back after a form: a page of DevHub (never another site).
fn back_to(f: &HashMap<String, String>, default: String) -> String {
    f.get("back")
        // "/\\evil.example" is read as "//evil.example" by browsers.
        .filter(|b| b.starts_with('/') && !b.starts_with("//") && !b.contains('\\'))
        .cloned()
        .unwrap_or(default)
}

/// Start, stop, restart, limits (« manage »), and joining a project (administrators).
pub async fn action(
    State(st): State<AppState>,
    jar: CookieJar,
    Path((name, action)): Path<(String, String)>,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let Some(who) = crate::auth::current_profile(&st, &jar) else {
        return Redirect::to("/login").into_response();
    };
    let followed_project = db::followed_in(&st.db.lock().unwrap(), &name);
    let need = match action.as_str() {
        "start" | "stop" | "restart" | "limits" => Need::Manage,
        _ => Need::See,
    };
    let admin_only = matches!(action.as_str(), "attach" | "unfollow");
    if !followed::allowed(&who, followed_project.as_deref(), need) || (admin_only && !who.admin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let back = back_to(&f, format!("/containers/{name}"));
    let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.name)
        .collect();
    let Some(o) = docker::other(&st.docker, &names, st.cfg.self_container.as_deref(), &name).await
    else {
        return Redirect::to(&crate::with_param(
            &back,
            "err",
            &format!("conteneur introuvable : {name}"),
        ))
        .into_response();
    };
    if !o.controllable() {
        return Redirect::to(&crate::with_param(
            &back,
            "err",
            "ce conteneur est celui de DevHub : il ne se pilote pas d'ici",
        ))
        .into_response();
    }
    let d = &st.docker;
    let actor = who.actor();
    let res: Result<Option<String>, String> = match action.as_str() {
        "start" => d
            .start_container::<String>(&o.id, None)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        "stop" => d
            .stop_container(&o.id, None)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        "restart" => d
            .restart_container(&o.id, None)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        "limits" => set_limits(&st, &o, &f).await.map(Some),
        "unfollow" => {
            followed::unfollow(&st, &o, &actor).await;
            Ok(Some(format!(
                "{} n'est plus suivi : il redevient un conteneur hors DevHub.",
                o.name
            )))
        }
        "attach" if f.get("mode").map(String::as_str) == Some("take") => {
            return match take(&st, &o, &f, &actor).await {
                Ok((url, msg)) => {
                    Redirect::to(&crate::with_param(&url, "ok", &msg)).into_response()
                }
                Err(e) => Redirect::to(&crate::with_param(&back, "err", &e)).into_response(),
            };
        }
        "attach" => {
            let p = f
                .get("project")
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            followed::follow(&st, &o, &p, &actor)
                .await
                .map(|_| Some(format!("{} est suivi dans le projet {p}.", o.name)))
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match res {
        Ok(msg) => {
            if matches!(action.as_str(), "start" | "stop" | "restart") {
                db::audit(
                    &st.db.lock().unwrap(),
                    &actor,
                    &format!("container.{action}"),
                    &o.name,
                );
            }
            match msg {
                Some(m) => Redirect::to(&crate::with_param(&back, "ok", &m)).into_response(),
                None => Redirect::to(&back).into_response(),
            }
        }
        Err(e) => Redirect::to(&crate::with_param(&back, "err", &e)).into_response(),
    }
}

/// New CPU and RAM limits, live (`docker update`). Empty = the whole server.
async fn set_limits(
    st: &AppState,
    o: &Other,
    f: &HashMap<String, String>,
) -> Result<String, String> {
    let field = |k: &str| {
        f.get(k)
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .replace(',', ".")
    };
    let mem: Option<i64> = crate::opt_num(&field("memory_mb"))?;
    let cpus: Option<f64> = crate::opt_num(&field("cpus"))?;
    let (ncpu, total_mb) = docker::host_resources(&st.docker).await;
    if let Some(m) = mem {
        if m < 6 || (total_mb > 0 && m > total_mb) {
            return Err(format!("RAM : entre 6 et {total_mb} Mo"));
        }
    }
    if let Some(c) = cpus {
        if !(0.01..=ncpu as f64).contains(&c) {
            return Err(format!("CPU : entre 0,01 et {ncpu} vCPU"));
        }
    }
    docker::limit_container(&st.docker, &o.id, mem, cpus)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let shown = |v: Option<String>| v.unwrap_or_else(|| "aucune".into());
    db::audit(
        &st.db.lock().unwrap(),
        "system",
        "container.limits",
        &format!(
            "{} : {} Mo, {} vCPU",
            o.name,
            shown(mem.map(|m| m.to_string())),
            shown(cpus.map(|c| c.to_string()))
        ),
    );
    Ok("Limites enregistrées.".to_string())
}

/// « Reprendre »: this container (or its whole compose project) made again by DevHub.
/// Where to go next, and what to say.
async fn take(
    st: &AppState,
    o: &Other,
    f: &HashMap<String, String>,
    actor: &str,
) -> Result<(String, String), String> {
    let field = |k: &str| f.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let dest = field("dest");
    let ports_of = |x: &Other| -> HashMap<String, PortChoice> {
        let prefix = format!("port:{}:", x.name);
        f.iter()
            .filter_map(|(k, v)| {
                Some((k.strip_prefix(&prefix)?.to_string(), PortChoice::parse(v)?))
            })
            .collect()
    };
    let (items, into) = if dest == "pile" {
        let OtherKind::Compose(pile) = &o.kind else {
            return Err("ce conteneur n'est pas dans une pile compose".into());
        };
        let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name)
            .collect();
        let all = docker::others_now(&st.docker, &names, st.cfg.self_container.as_deref()).await;
        let mut items = Vec::new();
        for x in all
            .into_iter()
            .filter(|x| x.attachable() && x.kind == o.kind)
        {
            let plan = takeover::plan(&takeover::seen(st, &x).await?);
            let ports = ports_of(&x);
            items.push((x, plan.name, ports));
        }
        let stack = Some(field("pile_name"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| takeover::slug(pile));
        (items, takeover::Into::New(stack))
    } else {
        let into = match dest.strip_prefix("stack:") {
            Some(s) => takeover::Into::Stack(s.to_string()),
            None => takeover::Into::Own,
        };
        (vec![(o.clone(), field("name"), ports_of(o))], into)
    };
    let names = takeover::start(st, items, into, actor).await?;
    let url = match db::get_project(&st.db.lock().unwrap(), &names[0])
        .ok()
        .flatten()
        .and_then(|p| p.stack)
    {
        Some(s) => format!("/stacks/{s}"),
        None => format!("/projects/{}", names[0]),
    };
    let mut msg = format!(
        "Reprise en cours : {}. Les données sont copiées, puis l'ancien conteneur est supprimé.",
        names.join(", ")
    );
    if let OtherKind::Compose(c) = &o.kind {
        msg.push_str(&format!(" Retire ces services du fichier compose de {c} : un docker compose up les recréerait en double."));
    }
    Ok((url, msg))
}

/// The containers created outside DevHub followed in `project`, for its overview page.
pub async fn followed_section(ctx: &Ctx, project: &str) -> Markup {
    let followed = db::followed(&ctx.st.db.lock().unwrap());
    if !followed.iter().any(|(_, p)| p == project) {
        return html! {};
    }
    let mut shown = list(ctx).await;
    shown.retain(|(o, _)| followed.iter().any(|(c, p)| *c == o.name && p == project));
    html! {
        @if !shown.is_empty() {
            div.osec-h {
                h2 { "Suivis, créés hors DevHub" }
                p.muted { "Ces conteneurs viennent d'ailleurs (compose, docker run) : DevHub les pilote sans les avoir créés." }
            }
            div.pgrid style="margin-bottom:24px" { @for (o, det) in &shown { (card(ctx, o, det)) } }
        }
    }
}

/// On the page of a container DevHub took over from a compose project: compose could make
/// the old one again.
pub fn taken_note(p: &Project) -> Markup {
    html! {
        @if let Some(c) = &p.taken_from {
            div style="margin-bottom:20px" { (alert("warn", html! {
                "Repris d'un conteneur de la pile compose " span.mono { (c) } " : un " code { "docker compose up" } " dans cette pile le recréerait en double, à côté de celui-ci. Retire ce service du fichier compose."
            })) }
        }
    }
}

/// POST /containers-visibility: hides a container created outside DevHub from the projects
/// list, or shows it again (`name`, `hide` = 1 or 0); all of them with `all` instead of `name`.
/// Administrators. Nothing changes for the container itself, nor in its project.
pub async fn visibility(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let who = match crate::auth::require_admin(&st, &jar) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let back = back_to(&f, "/projects".into());
    let hide = f.get("hide").map(String::as_str) == Some("1");
    let c = st.db.lock().unwrap();
    let res = if f.contains_key("all") {
        if !hide {
            // Showing them all again also brings back those hidden one by one.
            let _ = c.execute("DELETE FROM hidden_containers", []);
        }
        db::set_setting(&c, HIDE_ALL, hide.then_some("1")).map(|_| {
            if hide {
                "Conteneurs hors DevHub masqués de la liste.".to_string()
            } else {
                "Conteneurs hors DevHub affichés de nouveau.".to_string()
            }
        })
    } else {
        let name = f
            .get("name")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return StatusCode::BAD_REQUEST.into_response();
        }
        db::set_hidden(&c, &name, hide).map(|_| {
            if hide {
                format!("{name} masqué de la liste des projets.")
            } else {
                format!("{name} affiché dans la liste des projets.")
            }
        })
    };
    match res {
        Ok(msg) => {
            db::audit(
                &c,
                &who.actor(),
                if hide {
                    "container.hide"
                } else {
                    "container.show"
                },
                f.get("name").map(String::as_str).unwrap_or("*"),
            );
            Redirect::to(&crate::with_param(&back, "ok", &msg)).into_response()
        }
        Err(e) => Redirect::to(&crate::with_param(&back, "err", &format!("{e:#}"))).into_response(),
    }
}
