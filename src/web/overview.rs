//! "Vue d'ensemble": server KPIs, projects by activity, recent activity, RAM allocation.

use super::projects::{card, rows, sort_items_by_activity};
use super::stack::{self, Item};
use super::*;
use axum::extract::{Query, State};

pub fn period(q: &HashMap<String, String>) -> Period {
    Period::of(q.get("p").map(String::as_str).unwrap_or("24h"))
}

pub fn period_seg(base: &str, current: &str) -> Markup {
    html! {
        div.seg {
            @for p in ["24h", "7j", "30j"] {
                a class=(if p == current { "on" } else { "" }) href={(base) "?p=" (p)} { (p.replace('j', if crate::i18n::en() { " d" } else { " j" }).replace("24h", "24 h")) }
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
    // The owner is on the dashboard: the installation guide is over for good.
    if ctx.profile.admin {
        super::setup::finish(&st);
    }
    let all = rows(&ctx).await;
    // Containers, before they are grouped by project.
    let n_containers = all.len();
    let c_on = all.iter().filter(|r| r.s.state == "running").count();
    let down: Vec<(String, String)> = all
        .iter()
        .filter(|r| r.s.state != "running")
        .map(|r| {
            (
                r.p.label().to_string(),
                crate::ops::shown_state(&ctx.st, &r.p.name, &r.s.state),
            )
        })
        .collect();
    // One item per project: a project of several containers groups them.
    let mut items = stack::group(all, &ctx.stacks);
    sort_items_by_activity(&ctx, &mut items);
    let per = period(&q);
    let names = ctx.names();
    let h = &ctx.host;

    let (series, peak, mem_series, mem_peak, recent, claude_today) = {
        let c = st.db.lock().unwrap();
        let (series, peak) = db::metrics_series(&c, "", per.since, per.span, per.buckets);
        let peak = peak.map(|(v, ts)| (v, ts, db::metrics_top_at(&c, ts)));
        let (mem_series, mem_peak) =
            db::metrics_series_mem(&c, "", per.since, per.span, per.buckets);
        // Non-admin profiles only see what happened to their projects.
        let (mut recent, _) = db::audit_query(
            &c,
            &db::AuditFilter::default(),
            if ctx.profile.admin { 6 } else { 300 },
            0,
        );
        if !ctx.profile.admin {
            recent.retain(|r| event(&names, &r.action, &r.detail).project.is_some());
            recent.truncate(6);
        }
        let day = db::now() / 86400 * 86400;
        let today = |a: &str| {
            db::audit_query(
                &c,
                &db::AuditFilter {
                    actor: Some(a.into()),
                    since: Some(day),
                    ..Default::default()
                },
                1,
                0,
            )
            .1
        };
        (series, peak, mem_series, mem_peak, recent, today("ia"))
    };
    // Memory history as a share of the server's RAM, like the CPU's.
    let mem_total = h.mem_total_mb.max(1) as f64;
    let mem_series: Vec<Option<f64>> = mem_series
        .iter()
        .map(|v| v.map(|m| m / mem_total * 100.0))
        .collect();

    let is_on = |i: &Item| matches!(i.online(), (on, total) if total > 0 && on == total);
    let online = items.iter().filter(|i| is_on(i)).count();
    let n_pub = items.iter().filter(|i| i.public()).count();
    let f = q.get("f").map(String::as_str).unwrap_or("all");
    let shown: Vec<&Item> = items
        .iter()
        .filter(|i| match f {
            "online" => is_on(i),
            "public" => i.public(),
            _ => true,
        })
        .collect();
    // The dashboard shows the latest ones; the projects page has them all.
    const SHOWN: usize = 6;

    // RAM reservations (limits) vs the server's RAM.
    // By project: the containers of a project add up.
    let mut alloc: Vec<(String, i64)> = Vec::new();
    for i in &items {
        let mb: i64 = i
            .rows()
            .iter()
            .map(|r| r.p.memory_mb.unwrap_or(ctx.default_mb()))
            .sum();
        if !i.rows().is_empty() {
            alloc.push((i.name().to_string(), mb));
        }
    }
    let alloc_total: i64 = alloc.iter().map(|a| a.1).sum();
    let cpu_total: f64 = ctx
        .projects
        .iter()
        .map(|p| p.cpus.unwrap_or(ctx.default_cpus()))
        .sum();
    let scale = (alloc_total.max(h.mem_total_mb)).max(1) as f64;

    let last = recent.first();
    let body = html! {
        div.page-head {
            div {
                h1 { span.grad-text { (online) " projet" @if online > 1 { "s" } } " en ligne sur " (items.len()) }
                p.lead {
                    (ctx.host_name()) " tourne depuis " (crate::timefmt::duration(h.uptime_secs)) "."
                    @if let Some(r) = last {
                        " Dernière action : " (sentence(&r.actor, &event(&names, &r.action, &r.detail))) " " (ago(r.ts)) "."
                    }
                }
            }
            div.acts { (period_seg("/", per.key)) }
        }
        div.grid4.kpis style="margin-bottom:20px" {
            // Same blocks in each card: title, value, a visual of the same height, one line.
            div.card.kpi {
                div.kpi-h { span.ic { (icon("box")) } "Projets" }
                div.kpi-v { (online) small { " / " (items.len()) " en ligne" } }
                div.kpi-viz {
                    div.ctiles role="img" aria-label={(c_on) " conteneurs en ligne sur " (n_containers)} {
                        @for i in &items {
                            @for r in i.rows() {
                                @let state = crate::ops::shown_state(&ctx.st, &r.p.name, &r.s.state);
                                i class={"dot " (state)} title={(r.p.name) " · " (state_label(&state).to_lowercase())} {}
                            }
                        }
                        @if n_containers == 0 { i.none {} }
                    }
                    ul.kleg {
                        li { span.kl { span.dot.running {} "Conteneurs" } b { (c_on) " / " (n_containers) } }
                        li { span.kl { span.dot.exited {} "Hors ligne" } b class=[(!down.is_empty()).then_some("bad")] { (down.len()) } }
                        li { span.kl { (icon_c("globe", "sm")) "Publics" } b { (n_pub) } }
                    }
                }
                div.foot {
                    @if items.is_empty() { "Aucun projet pour l'instant." }
                    @else if down.is_empty() { "Tout tourne." }
                    @else {
                        "À voir : "
                        @for (k, (n, s)) in down.iter().take(2).enumerate() {
                            @if k > 0 { ", " }
                            b { (n) } " (" (state_label(s).to_lowercase()) ")"
                        }
                        @if down.len() > 2 { " +" (down.len() - 2) }
                    }
                }
            }
            div.card.kpi {
                div.kpi-h { span.ic { (icon("cpu")) } "CPU serveur" }
                div.kpi-v { span data-live="_host:cpuint" { (format!("{:.0}", h.cpu_pct)) } small { " %" } }
                div.kpi-viz { (spark(&series, &per)) }
                div.foot {
                    @if let Some((v, ts, top)) = &peak {
                        "Pic à " (format!("{v:.0}")) " % vers " (crate::timefmt::hm(*ts))
                        @if let Some(t) = top { " — " (t) }
                    } @else { "L'historique se remplit (un point par minute)." }
                }
            }
            div.card.kpi {
                div.kpi-h { span.ic { (icon("memory")) } "Mémoire" }
                div.kpi-v { span data-live="_host:memgb" { (gb(h.mem_used_mb)) } small { " / " (gb(h.mem_total_mb)) " Go" } }
                div.kpi-viz { (spark(&mem_series, &per)) }
                div.foot {
                    @if let Some((v, ts)) = mem_peak {
                        (gb(h.mem_total_mb - h.mem_used_mb)) " Go libres · pic à " (gb(v as i64)) " Go vers " (crate::timefmt::hm(ts))
                    } @else { (gb(h.mem_total_mb - h.mem_used_mb)) " Go de marge avant saturation" }
                }
            }
            div.card.kpi {
                @let free = h.disk_total.saturating_sub(h.disk_used);
                @let images = (h.images_bytes.max(0) as u64).min(h.disk_used);
                @let other = h.disk_used - images;
                @let share = |b: u64| if h.disk_total == 0 { 0.0 } else { b as f64 / h.disk_total as f64 * 100.0 };
                @let level = if h.disk_pct() >= 92.0 { " err" } else if h.disk_pct() >= 80.0 { " warn" } else { "" };
                div.kpi-h { span.ic.warn[h.disk_pct() >= 80.0] { (icon("disk")) } "Disque" }
                div.kpi-v { span data-live="_host:disk" { (format!("{:.0}", h.disk_pct())) } small { " % utilisés" } }
                div.kpi-viz {
                    div class={"bar thick dsegs" (level)} role="img" aria-label={(format!("{:.0}", h.disk_pct())) " % utilisés"} {
                        @if images > 0 { i.img style={"width:" (format!("{:.1}", share(images))) "%"} {} }
                        i style={"width:" (format!("{:.1}", share(other))) "%"} {}
                    }
                    ul.kleg {
                        li { span.kl { span.ksw.img {} @if crate::i18n::en() { span.hide-m { "Docker images" } span.only-m { "Images" } } @else { "Images" span.hide-m { "Docker" } } } b { (size(images)) } }
                        li { span.kl { span.ksw {} "Autres" span.hide-m { "données" } } b { (size(other)) } }
                        li { span.kl { span.ksw.free {} "Libre" } b { (size(free)) } }
                    }
                }
                div.foot { (size(free)) " libres sur " (size(h.disk_total)) }
            }
        }
        div.card style="margin-bottom:20px" {
            div.card-h {
                h3 { "Projets" } span.sub { "triés par activité" }
                div.end.row.tight {
                    @for (k, l, n) in [("all", "Tous", items.len()), ("online", "En ligne", online), ("public", "Publics", n_pub)] {
                        a class={"fchip" (if f == k { " on" } else { "" })} href={"/?f=" (k) "&p=" (per.key)} style="height:28px" { (l) " " span.n { (n) } }
                    }
                }
            }
            @if items.is_empty() {
                (empty("projects", "Aucun projet", html! { "Crée le premier : une page web prête en dix secondes, ou ton propre conteneur." },
                    html! { a.btn.primary href="/projects/new" { (icon("plus")) "Créer le premier projet" } }))
            } @else if shown.is_empty() {
                div.card-b.muted { "Aucun projet ici." }
            } @else {
                @let back = format!("/?f={f}&p={}", per.key);
                div.card-b {
                    div.pgrid.ogrid {
                        @for i in shown.iter().take(SHOWN) {
                            @match i {
                                Item::Solo(r) => (card(&ctx, r, &back)),
                                Item::Stack(s, rows) => (stack::list_card(&ctx, s, rows, &back)),
                            }
                        }
                    }
                    @if shown.len() > SHOWN {
                        a.btn.ghost.sm href="/projects" style="margin-top:14px" {
                            @if crate::i18n::en() { "All " (shown.len()) " projects →" } @else { "Voir les " (shown.len()) " projets →" }
                        }
                    }
                }
            }
        }
        div.split.wide {
            div.card {
                div.card-h { h3 { "Activité récente" } span.sub { @if ctx.profile.admin { "propriétaire, assistants IA et système" } @else { "sur tes projets" } } @if ctx.profile.admin { div.end { a.btn.sm.ghost href="/audit" { "Tout le journal →" } } } }
                @if recent.is_empty() { div.card-b.muted { "Rien pour l'instant." } }
                @for r in &recent {
                    @let ev = event(&names, &r.action, &r.detail);
                    div.list-row {
                        (actor(&r.actor))
                        span.t {
                            @if let Some(p) = &ev.project { b { (p) } " · " }
                            (ev.label) " " code.dim style="font-size:12px" { (ev.detail) }
                        }
                        span.when { (ago(r.ts)) }
                    }
                }
            }
            div.stack {
                div.card {
                    div.card-h { h3 { "Allocation de la RAM" } span.sub { "limites max cumulées" } }
                    div.card-b {
                        div.kpi-v style="font-size:24px" { (alloc_total) small { " / " (h.mem_total_mb) " Mo réservables" } }
                        div.alloc style="margin-top:14px" {
                            @for (n, m) in &alloc { i style={"width:" (format!("{:.2}", *m as f64 / scale * 100.0)) "%;background:" (ctx.color(n))} title={(n) " · " (m) " Mo"} {} }
                        }
                        div.legend { @for (n, m) in &alloc { span { i style={"background:" (ctx.color(n))} {} (n) " " (gb(*m)) " Go" } } }
                        @if alloc_total > h.mem_total_mb && h.mem_total_mb > 0 {
                            div style="margin-top:16px" { (alert("warn", html! { b { (alloc_total) " Mo réservés pour " (h.mem_total_mb) " Mo." } " Le noyau tuera un conteneur si tous atteignent leur limite en même temps." })) }
                        } @else if cpu_total > h.ncpu as f64 && h.ncpu > 0 {
                            div style="margin-top:16px" { (alert("warn", html! { b { (format!("{cpu_total:.1}")) " cœurs alloués pour " (h.ncpu) " disponibles." } " Sans risque tant que les projets ne pointent pas en même temps." })) }
                        }
                    }
                }
                @if ctx.admin && ctx.profile.admin {
                    a.card.glow.card-b.row href="/ia" style="flex-wrap:nowrap" {
                        span.hero-ic style="width:38px;height:38px" { (icon("sparkles")) }
                        div { b { "Les assistants IA ont l'accès complet" } div.muted style="font-size:13px" { (claude_today) " action" @if claude_today > 1 { "s" } " aujourd'hui, toutes dans le journal. Tu peux révoquer l'URL à tout moment." } }
                    }
                }
            }
        }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Vue d'ensemble",
            nav: Nav::Overview,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Vue d'ensemble".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}
