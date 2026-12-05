//! Projects: list (cards or table), shared project table, new-project form.

use super::*;
use crate::docker::{self, Detail, TEMPLATES};
use axum::extract::{Query, State};

pub struct Row {
    pub p: Project,
    pub s: Status,
    pub d: Detail,
}

/// Fresh state for every project (one inspect each, in parallel) + cached CPU/RAM.
pub async fn rows(ctx: &Ctx) -> Vec<Row> {
    let d = &ctx.st.docker;
    let details =
        futures_util::future::join_all(ctx.projects.iter().map(|p| docker::detail(d, &p.name)))
            .await;
    ctx.projects
        .iter()
        .cloned()
        .zip(details)
        .map(|(p, d)| {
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
        })
        .collect()
}

/// Latest audit timestamp per project, for "sorted by activity".
pub fn last_activity(ctx: &Ctx) -> HashMap<String, i64> {
    let names = ctx.names();
    let (recent, _) = db::audit_query(
        &ctx.st.db.lock().unwrap(),
        &db::AuditFilter::default(),
        1000,
        0,
    );
    let mut m = HashMap::new();
    for r in recent {
        if let Some(p) = event(&names, &r.action, &r.detail).project {
            m.entry(p).or_insert(r.ts);
        }
    }
    m
}

/// Projects (of one container or several) by their latest activity, newest first.
pub fn sort_items_by_activity(ctx: &Ctx, items: &mut [super::stack::Item]) {
    use super::stack::Item;
    let act = last_activity(ctx);
    let last = |i: &Item| {
        let own = match i {
            Item::Stack(s, _) => act.get(&s.name).copied().unwrap_or(s.created_at),
            Item::Solo(_) => 0,
        };
        i.rows()
            .iter()
            .map(|r| act.get(&r.p.name).copied().unwrap_or(r.p.created_at))
            .fold(own, i64::max)
    };
    items.sort_by_key(|i| std::cmp::Reverse(last(i)));
}

pub fn mem_cell(ctx: &Ctx, r: &Row) -> Markup {
    let n = &r.p.name;
    let used = mb(r.s.mem_used);
    let max = mb(r.s.mem_limit);
    html! {
        div.mem {
            @if r.s.state == "running" {
                span.mono { span data-live={(n) ":mem"} { (used) } " / " span data-live={(n) ":memmax"} { (max) } " Mo" }
                (bar(pct(used as f64, max as f64), Some(format!("{n}:membar")), ""))
            } @else if r.s.state == "absent" {
                (build_line(ctx, n))
            } @else {
                span.mono.dim { "— / " (max) " Mo" }
                div.bar {}
            }
        }
    }
}

pub fn access_cell(ctx: &Ctx, r: &Row) -> Markup {
    let p = &r.p;
    html! {
        @if p.ports.is_empty() { span.dim { "aucun port" } }
        @else {
            div.row.tight {
                @if r.s.state == "running" && p.first_http().is_some() { @if let Some(u) = crate::proxy::auto_url(&ctx.st, p, None) { a.link.mono href=(u) target="_blank" style="font-size:12px" { "ouvrir ↗" } } }
                @for m in &p.ports { span.chip { ":" (m.container) @if m.is_public() { " " (m.proto()) } } }
                @if p.public && p.first_http().is_some() { span.pill.public { (icon_c("globe", "sm")) "Public" } }
            }
        }
    }
}

pub fn row_actions(ctx: &Ctx, r: &Row, back: &str) -> Markup {
    let base = format!("/projects/{}", r.p.name);
    html! {
        @if !ctx.profile.manages(&r.p.name) {
            div.row.end { a.btn.sm href=(base) { "Ouvrir" } }
        } @else if r.s.state == "running" {
            div.row.tight.end {
                form.inline method="post" action={(base) "/stop"} data-confirm={"Arrêter " (r.p.name) " ?"} data-confirm-body="Le conteneur s'arrête, ses fichiers restent. Ses adresses affichent « Projet arrêté » jusqu'au redémarrage." data-tone="neutral" data-confirm-ok="Arrêter" { input type="hidden" name="back" value=(back); button.btn.sm.danger-outline { "Arrêter" } }
                form.inline method="post" action={(base) "/restart"} { input type="hidden" name="back" value=(back); button.btn.sm { "Redémarrer" } }
            }
        } @else if r.s.state == "absent" {
            div.row.end { (build_button(ctx, &r.p.name, back, "sm")) }
        } @else {
            div.row.end { form.inline method="post" action={(base) "/start"} { input type="hidden" name="back" value=(back); button.btn.sm.primary { "Démarrer" } } }
        }
    }
}

/// Selection box of a project for the bulk bar (only the ones this profile may manage).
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

/// Bar shown once projects are selected: one action for all of them.
fn bulk_bar(ctx: &Ctx) -> Markup {
    html! {
        form #bulk.bulkbar method="post" action="/projects/bulk" hidden {
            input type="hidden" name="back" data-back;
            span.n { b data-pick-count { "0" } " sélectionné" span data-pick-s {} }
            button.btn.sm.ghost type="button" data-pick-all { "Tout" }
            span.sep {}
            button.btn.sm name="action" value="start" { (icon_c("play", "sm")) "Démarrer" }
            button.btn.sm name="action" value="stop" { "Arrêter" }
            button.btn.sm name="action" value="restart" { (icon_c("refresh", "sm")) "Redémarrer" }
            @if ctx.profile.admin { button.btn.sm name="action" value="regroup" title="Faire un projet de ces conteneurs" { (icon_c("layers", "sm")) "Regrouper" } }
            button.btn.sm name="action" value="rebuild" data-confirm="Recréer les conteneurs sélectionnés ?" data-confirm-body="Chacun est recréé depuis son image ; les volumes sont gardés. Ils seront indisponibles quelques secondes." data-tone="warn" data-confirm-ok="Recréer" { "Recréer" }
            @if ctx.profile.admin {
                span.sep {}
                label.row.tight.keep { input type="checkbox" name="keep_data" value="1" checked; "garder les données" }
                button.btn.sm.danger-outline name="action" value="delete" data-confirm="Supprimer définitivement les projets sélectionnés ?" data-confirm-body="Leurs conteneurs, réseaux, adresses et URL MCP disparaissent. Les volumes suivent la case « garder les données »." data-tone="danger" data-confirm-ok="Supprimer" data-confirm-type="supprimer" { "Supprimer" }
            }
            button.icon-btn.sm.bare.end type="button" data-pick-cancel title="Annuler la sélection" aria-label="Annuler la sélection" { (icon_c("x", "sm")) }
        }
    }
}

/// `select`: a checkbox column for the bulk actions (projects page only).
fn table_head(select: bool) -> Markup {
    html! { thead { tr { @if select { th.psel-c { span.sr { "Sélection" } } } th { "Projet" } th { "État" } th.num { "CPU" } th { "Mémoire" } th { "Accès" } th.num { "Actions" } } } }
}

fn table_row(ctx: &Ctx, r: &Row, back: &str, select: bool) -> Markup {
    html! {
        tr {
            @if select { td.psel-c { (pick(ctx, &r.p.name)) } }
            td { a.cell-p href={"/projects/" (r.p.name)} { (ctx.avatar(&r.p.name, "", r.p.is_game().then_some("cube"))) span { b { (r.p.label()) } span.mono { (r.p.image) } } } }
            td { (state_pill(ctx, &r.p.name, &r.s.state)) }
            td.num.mono { span data-live={(r.p.name) ":cpu"} { @if r.s.state == "running" { (format!("{:.1} %", r.s.cpu_pct)) } @else { "—" } } }
            td.hide-m { (mem_cell(ctx, r)) }
            td.hide-m { (access_cell(ctx, r)) }
            td { (row_actions(ctx, r, back)) }
        }
    }
}

/// Project card: the whole top opens the project; one line of badges (the ones that don't
/// fit are cut); quiet actions, the orange button only to start a stopped project.
pub fn card(ctx: &Ctx, r: &Row, back: &str) -> Markup {
    let p = &r.p;
    let n = &p.name;
    let base = format!("/projects/{n}");
    let mem_max = mb(r.s.mem_limit);
    let mem_used = mb(r.s.mem_used);
    let mem_pct = pct(mem_used as f64, mem_max as f64);
    let cpu_max = p.cpus.unwrap_or(ctx.default_cpus()) * 100.0;
    let domains = db::domains_of(&ctx.st.db.lock().unwrap(), n);
    let running = r.s.state == "running";
    let http = p.first_http().is_some();
    let site = domains
        .first()
        .map(|(h, _)| format!("https://{h}"))
        .or_else(|| crate::proxy::auto_url(&ctx.st, p, None))
        .unwrap_or_default();
    let manages = ctx.profile.manages(n);
    let console = p.is_service() || ctx.profile.shell(n);
    let game = match p.template.as_str() {
        "minecraft" => Some("Minecraft Java"),
        "pocketmine" => Some("PocketMine"),
        _ => None,
    };
    let chip = |body: Markup, class: &str| html! { span class={"chip " (class)} { (body) } };
    html! {
        article.card.pcard.lift.ptint style={"--pc:" (ctx.color(n))} data-ctx=(super::ctxmenu::key_solo(n)) {
            (super::ctxmenu::solo(ctx, r, Some(site.as_str()).filter(|s| http && !s.is_empty()), back))
            (pick(ctx, n))
            a.ptop href=(base) aria-label={"Aperçu de " (p.label())} {
                div.hd {
                    (ctx.avatar(n, "", p.is_game().then_some("cube")))
                    div.t {
                        span.nm { (p.label()) }
                        @if http && running {
                            span.paddr.web { (site.split("://").nth(1).unwrap_or(&site)) }
                        } @else if let Some(m) = p.public_ports().next() {
                            span.paddr { (crate::proxy::public_address(&ctx.st, m)) }
                        } @else { span.paddr { @if p.label() != n.as_str() { (n) " · " } (p.image) } }
                    }
                    @let state = crate::ops::shown_state(&ctx.st, n, &r.s.state);
                    span class={"pill bare " (state)} data-live={(n) ":state"} { (state_label(&state)) }
                }
                @if !p.description.is_empty() { p.pdesc { (p.description) } }
                @if running {
                    div.gauges {
                        div.g {
                            div.row { span { "CPU" } b data-live={(n) ":cpu"} { (format!("{:.1} %", r.s.cpu_pct)) } }
                            (bar(pct(r.s.cpu_pct, cpu_max), Some(format!("{n}:cpubar")), ""))
                        }
                        div.g {
                            div.row { span { "RAM" } b { span data-live={(n) ":mem"} { (mem_used) } span.dim { " / " (mem_max) " Mo" } } }
                            (bar(mem_pct, Some(format!("{n}:membar")), ""))
                        }
                    }
                } @else if r.s.state != "absent" {
                    p.stopnote {
                        "Arrêté"
                        @if let Some(t) = r.d.finished_at { " " (ago(t)) }
                        @if let Some(c) = r.d.exit_code.filter(|c| *c != 0) { " · code " span.err { (c) } }
                        @if r.d.oom_killed { " · " span.dim { "mémoire saturée" } }
                    }
                }
                div.chips {
                    @if http {
                        @if p.public { (chip(html! { (icon_c("globe", "sm")) "Public" }, "pub")) } @else { (chip(html! { (icon_c("lock", "sm")) "Privé" }, "")) }
                    }
                    @for m in p.ports.iter().filter(|m| m.is_public()) { (chip(html! { (format!("Public · {}", m.proto().to_uppercase())) }, "pub")) }
                    @if let Some(g) = game { (chip(html! { (g) }, "")) }
                    @for m in &p.ports { (chip(html! { ":" (m.container) }, "mono")) }
                    @if !domains.is_empty() { (chip(html! { "+" (domains.len()) " domaine" @if domains.len() > 1 { "s" } }, "")) }
                    @if running && mem_pct >= 80.0 { (chip(html! { "RAM à " (format!("{mem_pct:.0}")) " %" }, "warn")) }
                    @if running {
                        @if let Some(t) = r.d.started_at {
                            @let up = crate::timefmt::duration(db::now() - t);
                            span.up title={"En ligne depuis " (up)} { (icon_c("clock", "sm")) (up) }
                        }
                    }
                }
            }
            @if r.s.state == "absent" { div.pbuild { (build_note(ctx, n)) } }
            div.ft {
                @if running {
                    @if http { a.btn.sm href=(site) target="_blank" rel="noopener" { "Ouvrir le site" } }
                    @else if console && manages { a.btn.sm href={(base) "/terminal"} { "Console" } }
                    a.btn.sm.ghost href={(base) "/logs"} data-reload { "Journaux" }
                    @if manages {
                        form.inline.end method="post" action={(base) "/restart"} {
                            input type="hidden" name="back" value=(back);
                            button.icon-btn.sm type="submit" title="Redémarrer" aria-label={"Redémarrer " (n)} { (icon("refresh")) }
                        }
                    }
                } @else if r.s.state == "absent" {
                    @if manages { (build_button(ctx, n, back, "sm")) }
                    @if ctx.profile.admin { a.btn.sm.ghost href={"/audit?project=" (n)} { "Journal" } }
                } @else {
                    @if manages {
                        form.inline method="post" action={(base) "/start"} { input type="hidden" name="back" value=(back); button.btn.sm.primary { (icon_c("play", "sm")) "Démarrer" } }
                    }
                    a.btn.sm.ghost href={(base) "/logs"} data-reload { "Journaux" }
                }
            }
        }
    }
}

pub async fn list(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    use super::stack::{self, Item};
    let ctx = ctx(&st, &jar)?;
    let (all, mut others) = tokio::join!(rows(&ctx), super::containers::list(&ctx));
    let n_containers = all.len();
    // One item per project: a project of several containers groups them.
    let mut items = stack::group(all, &ctx.stacks);
    let query = q
        .get("q")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(term) = &query {
        items.retain(|i| i.matches(term));
        others.retain(|(o, _)| {
            o.name.to_lowercase().contains(term.as_str())
                || o.image.to_lowercase().contains(term.as_str())
        });
    }
    let stopped = |s: &str| matches!(s, "exited" | "dead" | "created" | "paused");
    // A project of several containers is online when all of them are, stopped when none is,
    // incomplete in between.
    let is_on = |i: &Item| matches!(i.online(), (on, total) if total > 0 && on == total);
    let is_off = |i: &Item| i.online().0 == 0 && i.rows().iter().any(|r| stopped(&r.s.state));
    let is_partial = |i: &Item| matches!(i.online(), (on, total) if on > 0 && on < total);
    let is_building = |i: &Item| i.rows().iter().any(|r| r.s.state == "absent");
    let f = q.get("f").map(String::as_str).unwrap_or("all");
    let view = q.get("view").map(String::as_str).unwrap_or("cards");
    let sort = q.get("sort").map(String::as_str).unwrap_or("activity");
    // Containers created outside DevHub that an administrator hid: only under « Hors DevHub ».
    let (hide_all, hidden) = super::containers::hidden(&st);
    let n_all_others = others.len();
    if f != "others" {
        others.retain(|(o, _)| !hide_all && !hidden.contains(&o.name));
    }
    let n_masked = n_all_others - others.len();
    let count = |pred: &dyn Fn(&Item) -> bool| items.iter().filter(|i| pred(i)).count();
    let n_others = others.len();
    let n_on = count(&is_on) + others.iter().filter(|(o, _)| o.state == "running").count();
    let n_off = count(&is_off) + others.iter().filter(|(o, _)| stopped(&o.state)).count();
    let n_partial = count(&is_partial);
    let n_build = count(&is_building);
    let n_pub = count(&|i| i.public());
    let n_projects = items.len();
    let total = n_projects + n_others;
    let mut shown: Vec<Item> = items
        .into_iter()
        .filter(|i| match f {
            "online" => is_on(i),
            "stopped" => is_off(i),
            "partial" => is_partial(i),
            "building" => is_building(i),
            "public" => i.public(),
            "others" => false,
            _ => true,
        })
        .collect();
    match sort {
        "name" => shown.sort_by_key(|i| i.label().to_lowercase()),
        "cpu" => shown.sort_by(|a, b| b.cpu().total_cmp(&a.cpu())),
        "ram" => shown.sort_by_key(|i| std::cmp::Reverse(i.mem())),
        _ => sort_items_by_activity(&ctx, &mut shown),
    }
    // Stacks imported before projects held several containers: offered for « Regrouper ».
    let piles = if ctx.profile.admin && query.is_none() {
        let c = st.db.lock().unwrap();
        crate::stacks::former_piles(&ctx.projects, &|n| db::name_in_use(&c, n).is_some())
    } else {
        Vec::new()
    };
    // The server's other containers (administrators): same filters, in their own section.
    let mut shown_others: Vec<(docker::Other, Detail)> = others
        .into_iter()
        .filter(|(o, _)| match f {
            "online" => o.state == "running",
            "stopped" => stopped(&o.state),
            "building" | "public" | "partial" => false,
            _ => true,
        })
        .collect();
    let ostat = |o: &docker::Other| super::containers::status(&ctx, o);
    match sort {
        "name" => shown_others.sort_by(|a, b| a.0.name.cmp(&b.0.name)),
        "cpu" => shown_others.sort_by(|a, b| ostat(&b.0).cpu_pct.total_cmp(&ostat(&a.0).cpu_pct)),
        "ram" => shown_others.sort_by_key(|(o, _)| std::cmp::Reverse(ostat(o).mem_used)),
        _ => {}
    }
    let link = |k: &str, v: &str| {
        let mut m: Vec<(String, String)> = q
            .iter()
            .filter(|(a, _)| a.as_str() != k)
            .map(|(a, b)| (a.clone(), b.clone()))
            .collect();
        m.push((k.into(), v.into()));
        format!(
            "/projects?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(m)
                .finish()
        )
    };
    let chip = |key: &str, label: &str, n: usize, dot: Option<&str>| {
        html! {
            a class={"fchip" (if f == key { " on" } else { "" })} href=(link("f", key)) {
                @if let Some(d) = dot { @if d == "globe" { (icon_c("globe", "sm")) } @else { span class={"dot " (d)} {} } }
                (label) " " span.n { (n) }
            }
        }
    };
    let back = if view == "list" {
        "/projects?view=list"
    } else {
        "/projects"
    };
    let body = html! {
        div.page-head {
            div {
                h1 { "Projets" }
                p.lead {
                    @if let Some(t) = &query { (shown.len()) " résultat(s) pour « " (t) " ». " a.link href="/projects" { "Tout afficher" } }
                    @else {
                        (lead(n_projects, n_containers, ctx.host_name(), n_others))
                        @if n_others == 0 { " Chaque projet a son réseau privé : ses conteneurs s'y joignent par leur nom." }
                    }
                }
            }
            div.acts {
                @if !shown.is_empty() && ctx.projects.iter().any(|p| ctx.profile.manages(&p.name)) {
                    button.btn type="button" data-select-toggle aria-pressed="false" { "Sélectionner" }
                }
                div.seg.hide-m { a class=(if view != "list" { "on" } else { "" }) href=(link("view", "cards")) { "Cartes" } a class=(if view == "list" { "on" } else { "" }) href=(link("view", "list")) { "Liste" } }
                @if ctx.profile.admin { a.btn.primary.only-m href="/projects/new" { "Nouveau projet" } }
            }
        }
        (flash(&q))
        @for (pile, names) in &piles { (stack::former_pile(pile, names)) }
        div.filters {
            (chip("all", "Tous", total, None))
            (chip("online", "En ligne", n_on, Some("running")))
            (chip("stopped", "Arrêtés", n_off, Some("exited")))
            @if n_partial > 0 || f == "partial" { (chip("partial", "Incomplets", n_partial, Some("restarting"))) }
            (chip("building", "En construction", n_build, Some("absent")))
            (chip("public", "Publics", n_pub, Some("globe")))
            @if n_all_others > 0 { (chip("others", "Hors DevHub", n_all_others, None)) }
            form.spacer.row.end method="get" action="/projects" {
                @for (k, v) in q.iter().filter(|(k, _)| k.as_str() != "sort") { input type="hidden" name=(k) value=(v); }
                select.sel name="sort" data-autosubmit aria-label="Trier" style="width:auto" {
                    @for (k, l) in [("activity", "Trier : activité récente"), ("name", "Trier : nom"), ("cpu", "Trier : CPU"), ("ram", "Trier : RAM")] {
                        option value=(k) selected[sort == k] { (l) }
                    }
                }
                noscript { button.btn.sm { "Trier" } }
            }
        }
        @if ctx.projects.is_empty() && ctx.stacks.is_empty() && f != "others" {
            div.card { (empty("projects", "Aucun projet", html! { "Crée le premier : une page web prête en dix secondes, ou ton propre conteneur." },
                html! { a.btn.primary href="/projects/new" { (icon("plus")) "Créer le premier projet" } })) }
        } @else if shown.is_empty() && shown_others.is_empty() {
            div.card { (empty("search", "Aucun projet ici", html! { "Rien ne correspond à ce filtre." }, html! { a.btn href="/projects" { "Retirer le filtre" } })) }
        } @else if shown.is_empty() {
        } @else if view == "list" {
            div.card.selectable {
                table.tbl.cards.ptbl {
                    (table_head(true))
                    tbody {
                        @for i in &shown {
                            @match i {
                                Item::Solo(r) => (table_row(&ctx, r, back, true)),
                                Item::Stack(s, rows) => (stack::table_rows(&ctx, s, rows, back, true)),
                            }
                        }
                    }
                }
            }
        } @else {
            div.pgrid.selectable {
                @for i in &shown {
                    @match i {
                        Item::Solo(r) => (card(&ctx, r, back)),
                        Item::Stack(s, rows) => (stack::list_card(&ctx, s, rows, back)),
                    }
                }
            }
        }
        (bulk_bar(&ctx))
        @if ctx.profile.admin { a.newcard href="/projects/new" { (icon("plus")) b { "Nouveau projet" } span.accent.hide-m { " — Node, Rust, Python, Go, Debian, une page web prête à l'emploi ou ton image Docker" } } }
        @if !shown_others.is_empty() {
            div.osec-h {
                div.row {
                    h2 { "Autres conteneurs du serveur" }
                    span.spacer {}
                    @if ctx.profile.admin {
                        form.inline method="post" action="/containers-visibility" {
                            input type="hidden" name="all" value="1";
                            input type="hidden" name="hide" value=(if hide_all { "0" } else { "1" });
                            input type="hidden" name="back" value=(if hide_all { "/projects?f=others" } else { "/projects" });
                            button.btn.sm.ghost type="submit" { (icon_c(if hide_all { "eye" } else { "eye-off" }, "sm")) @if hide_all { "Afficher la section" } @else { "Tout masquer" } }
                        }
                    }
                }
                p.muted { "Créés hors de DevHub (compose, docker run, autres outils) : leur état, leur CPU et leur RAM, leurs journaux, et les démarrer ou les arrêter." }
            }
            @if view == "list" {
                div.card {
                    table.tbl.cards.ptbl {
                        thead { tr { th { "Conteneur" } th { "État" } th.num { "CPU" } th { "Mémoire" } th { "Origine et ports" } th.num { "Actions" } } }
                        tbody { @for (o, _) in &shown_others { (super::containers::row(&ctx, o, false)) } }
                    }
                }
            } @else {
                div.pgrid { @for (o, det) in &shown_others { (super::containers::card(&ctx, o, det)) } }
            }
        }
        @if n_masked > 0 && f != "others" {
            p.muted.masked-note {
                (icon_c("eye-off", "sm"))
                @if hide_all { "Conteneurs hors DevHub masqués (" (n_masked) "). " } @else { (n_masked) " conteneur(s) hors DevHub masqué(s). " }
                a href="/projects?f=others" { "Les voir" }
            }
        }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Projets",
            nav: Nav::Projects,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Projets".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}

/// "4 projets, 11 conteneurs sur vps." (and the containers created outside DevHub), built
/// in each language.
fn lead(projects: usize, containers: usize, host: &str, others: usize) -> String {
    use super::stack::n_of;
    if crate::i18n::en() {
        let mut t = format!(
            "{}, {} on {host}.",
            n_of(projects, ("", ""), ("project", "projects")),
            n_of(containers, ("", ""), ("container", "containers"))
        );
        if others > 0 {
            t += &format!(
                " And {} created outside DevHub.",
                n_of(others, ("", ""), ("other", "others"))
            );
        }
        t
    } else {
        let mut t = format!(
            "{}, {} sur {host}.",
            n_of(projects, ("projet", "projets"), ("", "")),
            n_of(containers, ("conteneur", "conteneurs"), ("", ""))
        );
        if others > 0 {
            t += &format!(
                " Et {}, créé{} hors de DevHub.",
                n_of(others, ("autre", "autres"), ("", "")),
                if others > 1 { "s" } else { "" }
            );
        }
        t
    }
}

fn tpl_icon(key: &str) -> &'static str {
    match key {
        "site" => "browser",
        "node" => "nodejs",
        "rust" => "rust",
        "python" => "python",
        "go" => "go",
        "base" => "terminal",
        "minecraft" | "pocketmine" => "cube",
        "postgres" | "redis" | "mariadb" => "database",
        _ => "plus-hex",
    }
}

pub(super) fn tpl_label(key: &str) -> (&'static str, &'static str) {
    match key {
        "site" => ("Page web", "prête · port 8000"),
        "node" => ("Node.js 22", "node:22-bookworm"),
        "rust" => ("Rust stable", "rust:1-bookworm"),
        "python" => ("Python 3.12", "python:3.12"),
        "go" => ("Go 1.23", "golang:1.23"),
        "base" => ("Debian + outils", "git, curl, build-essential"),
        "minecraft" => ("Minecraft Java", "Paper · 25565/tcp"),
        "pocketmine" => ("Minecraft Bedrock", "PocketMine · 19132/udp"),
        "postgres" => ("PostgreSQL", "base de données · 5432"),
        "redis" => ("Redis", "cache · 6379"),
        "mariadb" => ("MariaDB", "MySQL · 3306"),
        _ => ("Image perso…", "n'importe quelle image"),
    }
}

/// Without a domain name: may a new project's site take this port of the IP? For the live
/// check of the "Adresse du site" field.
pub async fn port_check(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Result<axum::Json<serde_json::Value>, Response> {
    ctx_admin(&st, &jar)?;
    let res = match q.get("port").and_then(|p| p.trim().parse::<u16>().ok()) {
        None => Err("indique un numéro de port".to_string()),
        Some(p) => crate::ops::web_port_free(&st, p),
    };
    Ok(axum::Json(match res {
        Ok(()) => serde_json::json!({ "ok": true, "msg": "Port libre" }),
        Err(e) => serde_json::json!({ "ok": false, "msg": e }),
    }))
}

pub async fn new_form(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let suffix = format!(".{}", crate::proxy::base_host(&st));
    // Without a domain name there are no subdomains: the site answers on a port of the IP,
    // the next free one unless chosen.
    let free_port = st
        .cfg
        .ip_mode
        .then(|| db::allocate_port(&st.db.lock().unwrap(), st.cfg.port_range, &[]).ok())
        .flatten();
    let web_port = q
        .get("web_port")
        .filter(|p| !p.is_empty())
        .cloned()
        .or(free_port.map(|p| p.to_string()))
        .unwrap_or_default();
    let (lo, hi) = st.cfg.port_range;
    let v = |k: &str| q.get(k).cloned().unwrap_or_default();
    let chosen = q.get("template").cloned().unwrap_or_else(|| "site".into());
    let catalog = db::catalog(&st.db.lock().unwrap());
    let picked_image = |r: &str| chosen == "custom" && v("image") == r;
    let vols = super::volumes::list(&st).await;
    let body = html! {
        div.page-head {
            div { h1 { "Nouveau projet" } p.lead { "Le modèle choisit l'image Docker de base (les outils déjà installés). Le dépôt Git, optionnel, est cloné dans " code { "/workspace" } " au premier démarrage." } }
            div.acts { a.btn href="/projects/import" { (icon("layers")) "Importer un docker-compose.yml" } }
        }
        (flash(&q))
        form #new-project method="post" action="/projects" {
            div.split {
                div.stack {
                    div.card {
                        div.card-h { div.step-h { span.step-n { "1" } h3 { "Identité" } } }
                        div.card-b {
                            label.field {
                                span.lbl { "Nom du projet" }
                                input name="name" required maxlength="60" placeholder="Mon portfolio" value=(v("name")) autocomplete="off" autofocus data-ident="32" style="max-width:560px";
                                p.help {
                                    "Majuscules, espaces et accents permis · "
                                    @if st.cfg.ip_mode { "identifiant : " code data-ident-out { "mon-portfolio" } }
                                    @else { "adresse : " code { span data-ident-out { "mon-portfolio" } (suffix) } }
                                    " (unique, fait à partir du nom)"
                                }
                            }
                            @if st.cfg.ip_mode {
                                label.field data-show-for="other" style="margin-top:16px" {
                                    span.lbl { "Adresse du site" }
                                    div.ig #web-port style="max-width:340px" {
                                        span.pre { "https://" (st.cfg.domain) ":" }
                                        input.mono-input name="web_port" type="number" min=(lo) max=(hi) value=(web_port) required aria-label="Port de l'IP pour le site" data-check="/projects/port-check";
                                    }
                                    p.help { span #web-port-state {} "Sans nom de domaine, chaque site a son port sur l'IP du serveur : " span.mono { (lo) "–" (hi) } "." }
                                }
                            }
                        }
                    }
                    div.card {
                        div.card-h { div.step-h { span.step-n { "2" } h3 { "Modèle" } } span.sub { "l'image de départ, tu pourras tout installer ensuite" } }
                        div.card-b {
                            div.tiles role="radiogroup" aria-label="Modèle" {
                                @for key in TEMPLATES.iter().map(|t| t.0).chain(["custom"]) {
                                    @let (label, sub) = tpl_label(key);
                                    label.tile {
                                        input type="radio" name="template" value=(key) data-label=(label) checked[chosen == key && !(key == "custom" && catalog.iter().any(|c| picked_image(&c.reference)))];
                                        span.radio {}
                                        span.ic { (icon(tpl_icon(key))) }
                                        b { (label) } span.mono { (sub) }
                                    }
                                }
                            }
                            @if !catalog.is_empty() {
                                div.row style="margin:18px 0 10px;justify-content:space-between" {
                                    span.lbl style="margin:0" { "Mes images" }
                                    a.link href="/images" style="font-size:12.5px" { "Gérer" }
                                }
                                div.tiles role="radiogroup" aria-label="Mes images" {
                                    @for c in &catalog {
                                        label.tile {
                                            input type="radio" name="template" value="custom" data-label=(c.label) data-image=(c.reference) data-ports=(c.ports) data-volumes=(c.volumes) data-service=(if c.service { "1" } else { "" }) checked[picked_image(&c.reference)];
                                            span.radio {}
                                            span.ic { (icon("layers")) }
                                            b { (c.label) } span.mono style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" { (c.reference) }
                                        }
                                    }
                                }
                            }
                            label.field style="margin-top:18px" {
                                span.lbl { "Image Docker personnalisée " span.dim { "— seulement avec « Image perso »" } }
                                input.mono-input name="image" placeholder="ghcr.io/moi/env:latest" value=(v("image")) style="max-width:560px";
                            }
                            label.row.tight data-show-for-custom hidden style="margin-top:14px;align-items:flex-start" {
                                input type="checkbox" name="service" value="1" checked[!q.contains_key("service") || !v("service").is_empty()] style="margin-top:4px";
                                span {
                                    b { "Lancer la commande de l'image (service)" }
                                    span.help style="display:block;margin-top:2px" { "Pour un serveur, un bot ou une app prête à l'emploi : la console du projet écrit sur son entrée standard. Décoche pour un conteneur de dev qui lance " code { "/workspace/start.sh" } "." }
                                }
                            }
                        }
                    }
                    div.card {
                        div.card-h { div.step-h { span.step-n { "3" } h3 { "Source & réseau" } } span.sub { "optionnel" } }
                        div.card-b.grid2 {
                            label.field {
                                span.lbl { "Dépôt Git" }
                                div.ig { span.pre { (icon_c("git", "sm")) } input.mono-input name="git_url" placeholder="https://github.com/moi/projet.git" value=(v("git_url")) list="gh-repos" autocomplete="off"; }
                                @if let Some(c) = crate::github::cred() {
                                    datalist #gh-repos data-gh-repos="/github/repos" {}
                                    p.help { "Cloné dans /workspace au premier démarrage. Tes dépôts GitHub (@" (c.login) ") sont proposés, privés compris." }
                                } @else {
                                    p.help { "Cloné dans /workspace au premier démarrage. Dépôt privé : " a.link href="/security#github" { "connecte GitHub" } "." }
                                }
                            }
                            label.field {
                                span.lbl { "Ports à exposer" }
                                input.mono-input name="ports" placeholder="3000, 5173" value=(v("ports"));
                                p.help { "Séparés par des virgules. " code { "3000" } " = site web via sous-domaine HTTPS, " code { "25565/tcp" } " ou " code { "19132/udp" } " = port TCP ou UDP public (jeux). « Page web » utilise 8000, « Minecraft Java » 25565/tcp, « Minecraft Bedrock » 19132/udp par défaut." }
                                p.help data-show-for="db" hidden { "Une base de données n'a besoin d'aucun port : les projets liés la joignent sur le réseau interne. Un port ici l'ouvre à tout Internet." }
                            }
                        }
                        @if !ctx.projects.is_empty() {
                            div.card-b style="border-top:1px solid var(--border)" {
                                div.field {
                                    span.lbl { "Lier à " span.dim { "— optionnel" } }
                                    div.links-pick {
                                        @for p in ctx.projects.iter().filter(|p| p.is_database()).chain(ctx.projects.iter().filter(|p| !p.is_database())) {
                                            label.row.tight {
                                                input type="checkbox" name={"link:" (p.name)} value="1" checked[q.contains_key(&format!("link:{}", p.name))];
                                                (name_and_id(p.label(), &p.name))
                                                @if let Some((key, _, port)) = p.connection() { span.dim { "· " (tpl_label(&p.template).0) " · " code { (key) } " ajouté" } span.dim.mono { " :" (port) } }
                                            }
                                        }
                                    }
                                    p.help { "Le projet joint ceux qui sont cochés par leur nom, sur un réseau privé (ex. " code { "ma-base:5432" } "). Pour une base de données, son URL de connexion est ajoutée aux variables." }
                                }
                            }
                        }
                        div.card-b style="border-top:1px solid var(--border)" {
                            div.field {
                                span.lbl { "Volumes" }
                                p.help style="margin:0 0 10px" { "Le projet a déjà son volume, monté sur " code { "/workspace" } " (" code { "/data" } " pour un serveur de jeu). Ajoute ceux dont l'image a besoin (base de données, config…) : un nouveau volume, ou un volume existant comme les données d'un projet supprimé." }
                                (super::volumes::editor(&v("volumes"), &vols, &ctx.projects, None))
                            }
                        }
                    }
                }
                div.card style="position:sticky;top:84px" {
                    div.card-h { h3 { "Récapitulatif" } }
                    div.card-b {
                        div.row style="margin-bottom:16px;flex-wrap:nowrap" {
                            span.avatar.lg.g0 data-recap="initials" { "MP" }
                            div { b style="font-size:16px" data-recap="name" { "mon-projet" } div.mono.dim style="font-size:12px" { "modèle · " span data-recap="model" {} } }
                        }
                        table.tbl style="border:1px solid var(--border);border-radius:12px;border-collapse:separate;overflow:hidden" {
                            tr { td.muted { "Adresse" } td.num.mono style="font-size:12px" {
                                @if st.cfg.ip_mode { span data-recap="ipaddr" data-ip=(st.cfg.domain) { (st.cfg.domain) ":" (web_port) } }
                                @else { span data-recap="host" data-suffix=(suffix) { "mon-projet" (suffix) } }
                            } }
                            tr { td.muted { "Accès" } td.num { span.pill.private { (icon_c("lock", "sm")) "privé (connexion requise)" } } }
                            tr { td.muted { "RAM max" } td.num.mono { (ctx.default_mb()) " Mo" } }
                            tr { td.muted { "CPU max" } td.num.mono { (ctx.default_cpus()) " cœurs" } }
                            tr { td.muted { "HTTPS" } td.num { "automatique" } }
                        }
                        div style="margin:16px 0" data-show-for="other" { (alert("info", html! { "Après création, il faudra rendre le projet public pour que les visiteurs le voient." })) }
                        div style="margin:16px 0" data-show-for="minecraft" hidden { (alert("warn", html! { "Le port " b { "25565/tcp" } " sera ouvert sur Internet pour que les joueurs se connectent. Pense à l'autoriser dans le pare-feu du VPS." })) }
                        div style="margin:16px 0" data-show-for="pocketmine" hidden { (alert("warn", html! { "Le port " b { "19132/udp" } " sera ouvert sur Internet pour que les joueurs Bedrock (mobile, console, Windows) se connectent. Pense à l'autoriser dans le pare-feu du VPS : " code { "ufw allow 19132/udp" } "." })) }
                        button.btn.primary.lg.block { "Créer le projet" }
                        a.btn.ghost.block href="/projects" style="margin-top:10px" { "Annuler" }
                    }
                }
            }
        }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Nouveau projet",
            nav: Nav::Projects,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Projets".into(), Some("/projects".into())),
                ("Nouveau".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}

/// Import of a docker-compose.yml: the file, then what it will create (one project, a
/// container per service), then the creation. `?stack=<projet>`: the services go into that
/// existing project instead.
pub async fn import_page(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let into = q
        .get("stack")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(s) = &into {
        if db::get_stack(&st.db.lock().unwrap(), s).is_none() {
            return Err(axum::response::Redirect::to(&crate::with_param(
                "/projects",
                "err",
                &format!("projet introuvable : {s}"),
            ))
            .into_response());
        }
    }
    let f = ImportForm {
        stack: into.clone().unwrap_or_default(),
        into: into.unwrap_or_default(),
        ..Default::default()
    };
    Ok(import_render(&ctx, &f, &Default::default(), None, None))
}

#[derive(serde::Deserialize, Default)]
pub struct ImportForm {
    /// The new project's name (absent when the services go `into` an existing one).
    #[serde(default)]
    stack: String,
    yaml: String,
    /// The Git repository the file comes from, for its `build:` (optional).
    #[serde(default)]
    repo: String,
    /// An existing project of several containers the services go into (empty = a new one).
    #[serde(default)]
    into: String,
    go: Option<String>,
    /// "envfile:<path>": the content of an `env_file` of the compose file, pasted on the page.
    #[serde(flatten)]
    rest: std::collections::HashMap<String, String>,
}

pub async fn import_post(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<ImportForm>,
) -> Result<Response, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let files: std::collections::BTreeMap<String, String> = f
        .rest
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix("envfile:")?.to_string(), v.clone())))
        .collect();
    let parsed = if f.into.is_empty() {
        let c = st.db.lock().unwrap();
        crate::compose::parse(&f.yaml, &f.stack, &f.repo, &files, |id| {
            db::name_in_use(&c, id).is_some()
        })
    } else {
        crate::compose::parse_into(&f.yaml, &f.into, &f.repo, &files)
    };
    let plan = match parsed {
        Ok(p) => p,
        Err(e) => return Ok(import_render(&ctx, &f, &files, None, Some(e)).into_response()),
    };
    // Names already taken: said before the creation is offered.
    if let Err(e) = crate::compose::check_names(&st.db.lock().unwrap(), &plan) {
        return Ok(import_render(&ctx, &f, &files, Some(&plan), Some(e)).into_response());
    }
    if f.go.is_none() {
        return Ok(import_render(&ctx, &f, &files, Some(&plan), None).into_response());
    }
    match crate::compose::import(&st, &plan, &ctx.profile.actor()).await {
        Ok(made) => {
            let msg = if plan.into {
                format!(
                    "{} conteneurs ajoutés à {} ({})",
                    made.len(),
                    plan.stack,
                    made.join(", ")
                )
            } else {
                format!(
                    "Projet {} créé : {} conteneurs ({})",
                    if plan.title.is_empty() {
                        &plan.stack
                    } else {
                        &plan.title
                    },
                    made.len(),
                    made.join(", ")
                )
            };
            Ok(axum::response::Redirect::to(&crate::with_param(
                &format!("/stacks/{}", plan.stack),
                "ok",
                &msg,
            ))
            .into_response())
        }
        Err(e) => Ok(import_render(&ctx, &f, &files, Some(&plan), Some(e)).into_response()),
    }
}

fn import_render(
    ctx: &Ctx,
    f: &ImportForm,
    files: &std::collections::BTreeMap<String, String>,
    plan: Option<&crate::compose::Plan>,
    err: Option<String>,
) -> Markup {
    let (stack, yaml) = (&f.stack, &f.yaml);
    let into = Some(f.into.as_str()).filter(|i| !i.is_empty());
    let body = html! {
        div.page-head { div { h1 { "Importer un docker-compose.yml" } p.lead {
            @if let Some(i) = into {
                "Dans " b { (i) } " : un conteneur par service, sur le réseau privé du projet. Ses conteneurs déjà là continuent de tourner."
            } @else {
                "Le fichier devient un projet, avec un conteneur par service. Ils se joignent par leur nom de service sur le réseau privé du projet, comme avec compose (" code { "db:5432" } ")."
            }
        } } }
        @if let Some(e) = &err { div.flash { (alert("err", html! { (e) })) } }
        form.compose-form method="post" action="/projects/import" {
            input type="hidden" name="into" value=(f.into);
            div.split {
                div.stack {
                    div.card {
                        div.card-h { div.step-h { span.step-n { "1" } h3 { "Le fichier" } } }
                        div.card-b {
                            @if into.is_none() {
                                label.field {
                                    span.lbl { "Nom du projet" }
                                    input name="stack" required maxlength="60" placeholder="La Boutique" value=(stack) style="max-width:360px" autocomplete="off" data-ident="20";
                                    p.help { "Majuscules, espaces et accents permis. Identifiant : " code data-ident-out { "boutique" } " · ses conteneurs s'appellent " code { "boutique-web" } ", " code { "boutique-db" } "…" }
                                }
                            }
                            div.field {
                                span.lbl { "docker-compose.yml" }
                                input #compose-file type="file" accept=".yml,.yaml,text/yaml" style="margin-bottom:10px";
                                textarea.mono-input name="yaml" required rows="16" spellcheck="false" placeholder="services:\n  web:\n    image: ghcr.io/moi/app:latest\n    ports: [\"3000\"]\n  db:\n    image: postgres:17\n    environment:\n      POSTGRES_PASSWORD: secret" { (yaml) }
                                p.help { "Pris en compte : " code { "image" } ", " code { "build" } ", " code { "ports" } ", " code { "environment" } ", " code { "env_file" } ", " code { "command" } ", " code { "entrypoint" } ", les volumes nommés. Un dossier du serveur ne peut pas l'être : il est signalé avant de créer quoi que ce soit." }
                            }
                            label.field {
                                span.lbl { "Dépôt Git " span.dim { "(facultatif)" } }
                                input.mono-input name="repo" type="url" maxlength="300" placeholder="https://github.com/moi/app#main" value=(f.repo) autocomplete="off";
                                p.help { "Pour les services avec " code { "build" } " : le dépôt qui contient ce fichier, avec " code { "#branche" } " en option. DevHub le clone et construit l'image sur le serveur, dans un conteneur temporaire. Un dépôt GitHub privé passe par le compte connecté dans Mon profil." }
                            }
                            button.btn { "Analyser le fichier" }
                        }
                    }
                    @if let Some(p) = plan.filter(|p| !p.env_files.is_empty()) {
                        div.card {
                            div.card-h { div.step-h { span.step-n { "2" } h3 { "Les fichiers env_file" } } }
                            div.card-b {
                                p.help { "DevHub ne lit aucun fichier du serveur : colle ici le contenu de chaque fichier (" code { "CLE=valeur" } ", une par ligne). Les variables de " code { "environment" } " passent par-dessus, comme avec compose." }
                                @for path in &p.env_files {
                                    label.field {
                                        span.lbl.mono { (path) }
                                        textarea.mono-input name={ "envfile:" (path) } rows="5" spellcheck="false" placeholder="CLE=valeur" { (files.get(path).map(String::as_str).unwrap_or("")) }
                                    }
                                }
                                button.btn { "Analyser à nouveau" }
                            }
                        }
                    }
                }
                @if let Some(p) = plan {
                    div.card style="position:sticky;top:84px" {
                        div.card-h {
                            h3 { "À créer" }
                            span.sub {
                                @if !p.into { "1 projet · " }
                                (p.services.len()) " conteneur" @if p.services.len() > 1 { "s" }
                            }
                        }
                        div.card-b {
                            ul.compose-plan {
                                @for s in &p.services {
                                    li {
                                        b.mono { (s.project) }
                                        @if let Some(b) = &s.build {
                                            span.dim.mono { "construite depuis " (b.repo) @if let Some(r) = &b.git_ref { "#" (r) } @if !b.context.is_empty() { " · " (b.context) } }
                                        } @else {
                                            span.dim.mono { (s.image) }
                                        }
                                        span.help {
                                            "nom sur le réseau : " code { (s.service) }
                                            @for port in &s.ports { " · " @if port.udp { "UDP " (port.container) " public" } @else { "site web :" (port.container) } }
                                            @if s.ports.is_empty() { " · aucun port public" }
                                            @if !s.volumes.is_empty() { " · " (s.volumes.len()) " volume" @if s.volumes.len() > 1 { "s" } }
                                            @if !s.env.is_empty() { " · " (s.env.len()) " variable" @if s.env.len() > 1 { "s" } }
                                            @for f in &s.env_files { " · " code { (f) } }
                                            @if !s.entrypoint.is_empty() { " · entrypoint " code { (s.entrypoint.join(" ")) } }
                                        }
                                    }
                                }
                            }
                            @if !p.warnings.is_empty() {
                                (alert("warn", html! { b { "Laissé de côté" } ul.compose-warn { @for w in &p.warnings { li { (w) } } } }))
                            }
                            p.help { "Les conteneurs sont privés et se joignent sur le réseau du projet. Tout se règle ensuite conteneur par conteneur. Si un service ne peut pas être créé, rien n'est gardé." }
                            button.btn.primary.block name="go" value="1" {
                                @if p.into { "Ajouter à " (p.stack) }
                                @else { "Créer le projet " (p.stack) }
                            }
                        }
                    }
                }
            }
        }
        script { (PreEscaped(r#"
(()=>{const f=document.getElementById('compose-file');if(!f||f.dataset.ready)return;f.dataset.ready=1;
f.addEventListener('change',async()=>{const file=f.files[0];if(!file)return;const t=f.form.querySelector('textarea[name=yaml]');t.value=await file.text();
const s=f.form.querySelector('input[name=stack]');if(s&&!s.value){const m=file.name.match(/^(.*?)(docker-)?compose/i);if(m&&m[1])s.value=m[1].replace(/[^a-z0-9-]/gi,'-').replace(/-+$/,'').toLowerCase();}});})();
"#)) }
    };
    render(
        ctx,
        Shell {
            title: "Importer un docker-compose.yml",
            nav: Nav::Projects,
            crumbs: vec![
                ("Projets".into(), Some("/projects".into())),
                ("Nouveau projet".into(), Some("/projects/new".into())),
                ("Importer".into(), None),
            ],
            actions: html! {},
        },
        body,
    )
}
