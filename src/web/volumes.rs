//! Volumes: the data of each project (/workspace, or /data for game servers) and the extra
//! volumes added at creation or in Paramètres. A volume no project mounts (project deleted
//! with "Garder le volume", volume removed) is listed as orphan, to attach to a project
//! again or delete for good.

use super::*;
use crate::docker;
use axum::extract::{Path, Query, State};
use axum::response::Redirect;
use bollard::query_parameters::ListVolumesOptions;
use std::collections::HashSet;

pub(crate) struct Vol {
    pub name: String,
    pub created: Option<i64>,
}

pub(crate) async fn list(st: &AppState) -> Vec<Vol> {
    let filters = HashMap::from([(
        "name".to_string(),
        vec![docker::volume_prefix().to_string()],
    )]);
    let mut v: Vec<Vol> = st
        .docker
        .list_volumes(Some(ListVolumesOptions {
            filters: Some(filters),
        }))
        .await
        .ok()
        .and_then(|r| r.volumes)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|x| {
            x.name.strip_prefix(docker::volume_prefix())?;
            Some(Vol {
                created: x.created_at.as_deref().and_then(timefmt::parse_rfc3339),
                name: x.name,
            })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// Where each volume is mounted: (project, path) pairs.
pub(crate) fn uses<'a>(projects: &'a [Project], volume: &str) -> Vec<(&'a str, String)> {
    let mut out = Vec::new();
    for p in projects {
        if p.main_volume() == volume {
            out.push((p.name.as_str(), "/workspace".to_string()));
            if p.is_game() {
                out.push((p.name.as_str(), "/data".to_string()));
            }
        }
        out.extend(
            p.mounts
                .iter()
                .filter(|m| m.volume == volume)
                .map(|m| (p.name.as_str(), m.path.clone())),
        );
    }
    out
}

const ARROW: &str = r#"<svg class="varrow" width="56" height="14" viewBox="0 0 56 14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M4 7h46M44 2l6 5-6 5"/></svg>"#;

/// The volumes editor of the new-project form and of Paramètres, drawn as a mounting
/// plan: each volume on the server, an arrow, the folder it appears as in the container.
/// The project's own volume comes first and stays; the rows below are kept in the hidden
/// `volumes` field as "path" / "volume:path" lines (see ops::parse_volumes), and the
/// volumes not attached yet are offered as chips.
pub(crate) fn editor(
    value: &str,
    vols: &[Vol],
    projects: &[Project],
    this: Option<&Project>,
) -> Markup {
    let choices: Vec<serde_json::Value> = vols
        .iter()
        .filter(|v| this.is_none_or(|p| v.name != p.main_volume()))
        .map(|v| {
            let users: Vec<&str> = uses(projects, &v.name).into_iter().map(|(p, _)| p).filter(|p| this.is_none_or(|t| t.name != *p)).collect();
            let orphan = uses(projects, &v.name).is_empty();
            serde_json::json!({ "v": v.name, "s": v.name.strip_prefix(docker::volume_prefix()).unwrap_or(&v.name), "orphan": orphan, "with": users.first() })
        })
        .collect();
    let main = this.map(|p| p.name.as_str());
    html! {
        div.vols data-vols data-sizes="/volumes/sizes" data-choices=(serde_json::Value::Array(choices)) {
            input type="hidden" name="volumes" value=(value);
            div.vmap {
                span.vh { "Sur le serveur" } span {} span.vh { "Dans le conteneur" } span {}
                div.vcard {
                    div.vtop {
                        @match main { Some(n) => b.mono { (n) }, None => b { "Volume du projet" } }
                        span.tag { "principal" }
                        span.spacer {}
                        @if main.is_some() { span.vsz.mono data-vsize=(this.map(|p| p.main_volume()).unwrap_or_default()) {} }
                    }
                    div.vbar { i {} }
                }
                (PreEscaped(ARROW))
                span.vpath.mono { @if this.is_some_and(|p| p.is_game()) { "/workspace, /data" } @else { "/workspace" } }
                span.vlock title="Le volume principal ne se retire pas" { (icon_c("lock", "sm")) }
                div.vrows {}
                button.vadd type="button" data-vol-add { (icon_c("plus", "sm")) "Nouveau volume" }
                span.varrow.dash { (PreEscaped(ARROW)) }
                span.dim.vaddhint { "puis le dossier dans le conteneur" }
                span {}
            }
            div.vavail hidden {
                div.row.tight { b { "Volumes disponibles" } span.dim { "clique pour l'attacher, puis choisis son dossier" } }
                div.vchips {}
            }
        }
    }
}

/// A size in words (the JSON of /volumes/sizes isn't translated afterwards: in both languages here).
fn human(bytes: i64) -> String {
    let en = crate::i18n::en();
    let (k, m, g) = if en {
        ("KB", "MB", "GB")
    } else {
        ("Ko", "Mo", "Go")
    };
    match bytes {
        b if b < 0 => "—".into(),
        0 if en => "empty".into(),
        0 => "vide".into(),
        b if b < 1024 * 1024 => format!("{} {k}", (b + 1023) / 1024),
        b if b < 1024 * 1024 * 1024 => format!("{:.0} {m}", b as f64 / 1_048_576.0),
        b => format!("{:.1} {g}", b as f64 / 1_073_741_824.0),
    }
}

/// Where a list entry leads: a project's sheet, or every volume of the server (`?tab=all`).
fn here(project: Option<&str>) -> String {
    match project {
        Some(p) => format!(
            "/volumes?project={}",
            url::form_urlencoded::byte_serialize(p.as_bytes()).collect::<String>()
        ),
        None => "/volumes?tab=all".into(),
    }
}

/// GET /volumes: one project at a time, like Réseau. The projects on the left, with how
/// many volumes each keeps; on the right, the picture of where the chosen project's data is
/// kept (volmap), to change by dragging. The table of every volume, orphans included, is
/// one entry of the list (`?tab=all`).
pub async fn page(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let ctx = ctx_admin(&st, &jar)?;
    let vols = list(&st).await;
    let used: Vec<Vec<(&str, String)>> =
        vols.iter().map(|v| uses(&ctx.projects, &v.name)).collect();
    let orphans = used.iter().filter(|u| u.is_empty()).count();
    let say = crate::lan::say;
    let all = q.get("tab").is_some_and(|t| t == "all");
    let mut owners: Vec<String> = Vec::new();
    for p in &ctx.projects {
        let o = p.stack.clone().unwrap_or_else(|| p.name.clone());
        if !owners.contains(&o) {
            owners.push(o);
        }
    }
    let asked = q.get("project").filter(|n| owners.contains(n)).cloned();
    let sel: Option<String> = if all {
        None
    } else {
        asked.clone().or_else(|| owners.first().cloned())
    };
    // In the list: how many volumes the project keeps, and whether one is shared.
    let count = |o: &str| -> (usize, bool) {
        let members: Vec<&Project> = ctx
            .projects
            .iter()
            .filter(|p| p.stack.as_deref().unwrap_or(&p.name) == o)
            .collect();
        let mut v: Vec<String> = Vec::new();
        for p in &members {
            for x in
                std::iter::once(p.main_volume()).chain(p.mounts.iter().map(|m| m.volume.clone()))
            {
                if !v.contains(&x) {
                    v.push(x);
                }
            }
        }
        let shared = v.iter().any(|x| {
            uses(&ctx.projects, x)
                .iter()
                .map(|(n, _)| *n)
                .collect::<HashSet<_>>()
                .len()
                > 1
        });
        (v.len(), shared)
    };
    let sheet = match &sel {
        Some(o) => {
            let map = super::volmap::section(&ctx, o, &vols, &here(Some(o))).await;
            let is_stack = ctx.stacks.iter().any(|s| &s.name == o);
            html! {
                div.card.r2-sh {
                    div.h {
                        (ctx.avatar(o, "sm", None))
                        span.n { b { (ctx.label(o)) } span.muted { "où sont gardées ses données" } }
                        a.btn.sm.ghost.end href=(if is_stack { format!("/stacks/{o}/volumes") } else { format!("/projects/{o}/volumes") }) { "Page du projet →" }
                    }
                    section.sec.rs-sec { (map) }
                }
            }
        }
        None => html! {},
    };
    let side = html! {
        nav.card.r2-sidebar aria-label="Projets" {
            @for o in &owners {
                @let (n, shared) = count(o);
                a class={"r2-side" (if sel.as_deref() == Some(o.as_str()) { " on" } else { "" })} href=(here(Some(o))) aria-current=[(sel.as_deref() == Some(o.as_str())).then_some("true")] {
                    (ctx.avatar(o, "sm", None))
                    b { (ctx.label(o)) }
                    span.s { (icon_c("disk", "sm")) (say(format!("{n} volume{}", if n > 1 { "s" } else { "" }), format!("{n} volume{}", if n > 1 { "s" } else { "" }))) @if shared { " · " (say("partagé".into(), "shared".into())) } }
                }
            }
            a class={"r2-side" (if all { " on" } else { "" })} href=(here(None)) aria-current=[all.then_some("true")] {
                span.avatar.sm.r2-out { (icon_c("layers", "sm")) }
                b { "Tous les volumes" }
                span.s { (say(format!("{} en tout", vols.len()), format!("{} in all", vols.len()))) @if orphans > 0 { " · " (say(format!("{orphans} orphelin{}", if orphans > 1 { "s" } else { "" }), format!("{orphans} orphan{}", if orphans > 1 { "s" } else { "" }))) } }
            }
        }
    };
    if !all {
        let body = html! {
            div.page-head { div {
                h1 { "Volumes" }
                p.lead { "Choisis un projet : quels dossiers de ses conteneurs sont gardés, et dans quels volumes du serveur. Glisse un volume sur un conteneur pour l'y monter ou le partager." }
            } }
            (flash(&q))
            div class={"r2-two" (if asked.is_some() { " picked" } else { "" })} {
                (side)
                div.r2-sheet {
                    a.r2-back.only-m href="/volumes" { (icon_c("chevron-left", "sm")) "Tous les projets" }
                    @if owners.is_empty() { div.card { div.card-b.muted { "Aucun projet pour l'instant." } } }
                    (sheet)
                }
            }
        };
        return Ok(render(
            &ctx,
            Shell {
                title: "Volumes",
                nav: Nav::Volumes,
                crumbs: vec![
                    ("DevHub".into(), Some("/".into())),
                    ("Volumes".into(), None),
                ],
                actions: html! {},
            },
            body,
        ));
    }
    let body = html! {
        div.page-head { div {
            h1 { "Volumes" }
            p.lead { "Les données des projets : " code { "/workspace" } " (" code { "/data" } " pour un serveur de jeu), plus les volumes ajoutés à la création ou dans Paramètres. Elles survivent aux redémarrages et aux recréations du conteneur." }
        } }
        (flash(&q))
        div.r2-two.picked {
        (side)
        div.r2-sheet {
        a.r2-back.only-m href="/volumes" { (icon_c("chevron-left", "sm")) "Tous les projets" }
        div.card data-volume-sizes="/volumes/sizes" {
            div.card-h {
                h3 { "Volumes des projets" }
                span.sub { (vols.len()) " volume" @if vols.len() > 1 { "s" } " · " span data-vsize="_total" { "taille…" } }
                @if orphans > 0 {
                    div.end {
                        form.inline method="post" action="/volumes/prune" data-confirm={"Supprimer les " (orphans) " volume(s) orphelin(s) ?"} data-confirm-body="Leurs données sont effacées pour de bon." data-tone="danger" data-confirm-ok="Supprimer" data-confirm-type="supprimer" {
                            button.btn.sm.danger-outline { "Supprimer les " (orphans) " orphelin" @if orphans > 1 { "s" } }
                        }
                    }
                }
            }
            @if vols.is_empty() {
                (empty("folder", "Aucun volume", html! { "Chaque projet crée le sien à sa création." }, html! {}))
            } @else {
                table.tbl {
                    thead { tr { th { "Volume" } th.hide-m { "Monté sur" } th.num { "Taille" } th.hide-m { "Créé le" } th.num { "" } } }
                    tbody {
                        @for (v, u) in vols.iter().zip(&used) {
                            @let short = v.name.strip_prefix(docker::volume_prefix()).unwrap_or(&v.name);
                            tr {
                                td {
                                    @if u.is_empty() { b.dim { (short) } " " span.pill.exited.plain { "orphelin" } }
                                    @else { b { (short) } }
                                    div.mono.dim.hide-m style="font-size:11.5px;margin-top:2px" { (v.name) }
                                }
                                td.hide-m style="font-size:12.5px" {
                                    @if u.is_empty() { span.dim { "—" } }
                                    @for (p, path) in u {
                                        div { a.link href={"/projects/" (p)} { (p) } " " span.mono.dim { (path) } }
                                    }
                                }
                                td.num.mono { span data-vsize=(v.name) { "…" } }
                                td.hide-m.dim { @if let Some(t) = v.created { (timefmt::date_short(t)) } }
                                td.num {
                                    @if let Some((p, _)) = u.first() {
                                        a.btn.sm.ghost href={"/projects/" (p) "/files"} { "Fichiers" }
                                    } @else {
                                        form.inline method="post" action={"/volumes/" (v.name) "/delete"} data-confirm={"Supprimer le volume " (short) " ?"} data-confirm-body="Ses données sont effacées pour de bon." data-tone="danger" data-confirm-ok="Supprimer le volume" data-confirm-type=(short) {
                                            button.btn.sm.danger-outline { "Supprimer" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                @if orphans > 0 {
                    div.card-f.help { "Un volume orphelin n'est monté par aucun projet (projet supprimé en gardant ses données, volume retiré). Pour retrouver ses données, glisse-le sur un conteneur dans la fiche d'un projet, ou choisis-le dans « Volumes » en créant un projet. Recréer un projet du même nom réutilise aussi son volume principal." }
                }
            }
        }
        }
        }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Volumes",
            nav: Nav::Volumes,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Paramètres".into(), None),
                ("Volumes".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}

/// Sizes of the volumes, computed by Docker (`docker system df -v`): slow on big volumes,
/// so the page asks for them after it has rendered.
pub async fn sizes(
    State(st): State<AppState>,
    jar: CookieJar,
) -> Result<axum::Json<HashMap<String, String>>, Response> {
    crate::auth::require_admin(&st, &jar)?;
    let df = docker::disk_usage()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()).into_response())?;
    let mut out = HashMap::new();
    let mut total = 0;
    for (name, size) in df.volumes {
        if !name.starts_with(docker::volume_prefix()) {
            continue;
        }
        total += size.max(0);
        out.insert(format!("{name}#b"), size.max(0).to_string());
        out.insert(name, human(size));
    }
    out.insert(
        "_total".into(),
        crate::lan::say(
            format!("{} en tout", human(total)),
            format!("{} in all", human(total)),
        ),
    );
    Ok(axum::Json(out))
}

/// Deletes an orphan volume (never one a project still mounts).
pub async fn delete(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(volume): Path<String>,
) -> Result<Redirect, Response> {
    let who = crate::auth::require_admin(&st, &jar)?;
    let short = volume
        .strip_prefix(docker::volume_prefix())
        .unwrap_or(&volume)
        .to_string();
    Ok(Redirect::to(&match remove(&st, &volume).await {
        Ok(()) => {
            db::audit(
                &st.db.lock().unwrap(),
                &who.actor(),
                "volume.delete",
                &volume,
            );
            crate::with_param(
                "/volumes?tab=all",
                "ok",
                &format!("Volume « {short} » supprimé."),
            )
        }
        Err(e) => crate::with_param("/volumes?tab=all", "err", &e),
    }))
}

/// Deletes every orphan volume.
pub async fn prune(State(st): State<AppState>, jar: CookieJar) -> Result<Redirect, Response> {
    let who = crate::auth::require_admin(&st, &jar)?;
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for v in list(&st).await {
        match remove(&st, &v.name).await {
            Ok(()) => done.push(v.name),
            Err(_) if in_use(&st, &v.name) => {}
            Err(e) => failed.push(e),
        }
    }
    if !done.is_empty() {
        db::audit(
            &st.db.lock().unwrap(),
            &who.actor(),
            "volume.delete",
            &done.join(", "),
        );
    }
    Ok(Redirect::to(&if failed.is_empty() {
        crate::with_param(
            "/volumes?tab=all",
            "ok",
            &format!("{} volume(s) orphelin(s) supprimé(s).", done.len()),
        )
    } else {
        crate::with_param("/volumes?tab=all", "err", &failed.join(" · "))
    }))
}

fn in_use(st: &AppState, volume: &str) -> bool {
    let projects = db::list_projects(&st.db.lock().unwrap()).unwrap_or_default();
    !uses(&projects, volume).is_empty()
}

pub(crate) async fn remove(st: &AppState, volume: &str) -> Result<(), String> {
    let short = volume
        .strip_prefix(docker::volume_prefix())
        .ok_or("pas un volume DevHub")?;
    if in_use(st, volume) {
        return Err(format!(
            "« {short} » est monté par un projet : retire-le de ses Paramètres d'abord."
        ));
    }
    st.docker
        .remove_volume(
            volume,
            None::<bollard::query_parameters::RemoveVolumeOptions>,
        )
        .await
        .map_err(|e| match e {
            bollard::errors::Error::DockerResponseServerError {
                status_code: 409, ..
            } => format!("le volume « {short} » est encore utilisé par un conteneur"),
            e => format!("volume « {short} » : {e}"),
        })
}

/// Paramètres' "Dossiers gardés" card: the folders whose content survives the container
/// being recreated. /workspace always; the others switch off (their volume stays, see
/// /volumes); folders the image declares and volumes no project mounts are offered.
/// The rows are sent as the hidden `volumes` field (ops::parse_volumes).
pub(crate) fn kept_card(
    p: &Project,
    vols: &[Vol],
    projects: &[Project],
    image_vols: &[String],
    base: &str,
    back: &str,
) -> Markup {
    let reserved = crate::ops::reserved_paths(p.is_game());
    let own = format!("{}.", p.main_volume());
    let suggested: Vec<&String> = image_vols
        .iter()
        .filter(|v| {
            !reserved.contains(&v.as_str())
                && !p.mounts.iter().any(|m| &m.path == *v)
                && crate::ops::parse_volumes(v, &p.name, reserved).is_ok()
        })
        .collect();
    let orphans: Vec<&Vol> = vols
        .iter()
        .filter(|v| v.name != p.main_volume() && uses(projects, &v.name).is_empty())
        .collect();
    let main_paths = if p.is_game() {
        "/workspace, /data"
    } else {
        "/workspace"
    };
    html! {
        form.card #volumes method="post" action={(base) "/volumes"} data-kept {
            input type="hidden" name="back" value=(back);
            input type="hidden" name="volumes" value=(crate::ops::volumes_text(p));
            div.card-h { h3 { "Dossiers gardés" } span.sub { "leur contenu survit quand le conteneur est recréé" } }
            div.kexplain {
                div.kx { span.kxi.dash { (icon("cube")) } span { b { "Le conteneur" } br; span.muted { "jetable : Recréer, changer d'image, de port ou de nom repart de zéro" } } }
                span.kxa aria-hidden="true" { (PreEscaped(ARROW)) }
                div.kx { span.kxi.ok { (icon("folder")) } span { b { "Les dossiers gardés" } br; span.muted { "rebranchés tels quels sur le nouveau conteneur" } } }
            }
            ul.klist data-volume-sizes="/volumes/sizes" {
                li.krow {
                    span.kic { (icon("folder")) }
                    span.kt { b.mono { (main_paths) } span.ks { "Tes fichiers de projet (onglet Fichiers, git, start.sh)" } }
                    span.ksz.mono data-vsize=(p.main_volume()) { "…" }
                    span.kact.muted { (icon_c("lock", "sm")) "toujours gardé" }
                }
                @for m in &p.mounts {
                    @let others: Vec<&str> = uses(projects, &m.volume).into_iter().map(|(n, _)| n).filter(|n| *n != p.name).collect();
                    @let short = m.volume.strip_prefix(docker::volume_prefix()).unwrap_or(&m.volume);
                    li.krow data-spec={(m.volume) ":" (m.path)} {
                        span.kic.ok { (icon("folder")) }
                        span.kt {
                            b.mono { (m.path) }
                            span.ks {
                                @if m.volume.starts_with(&own) { "Gardé pour ce projet" } @else { "Données de « " (short) " »" }
                                @if image_vols.contains(&m.path) { " · " span.okt { "proposé par l'image" } }
                                @if !others.is_empty() { " · " span.warnt { "partagé avec " (others.join(", ")) } }
                            }
                        }
                        span.ksz.mono data-vsize=(m.volume) { "…" }
                        span.kact {
                            span.koff { "retiré à l'application" }
                            button.switch type="button" role="switch" aria-checked="true" data-kept-toggle aria-label={"Garder " (m.path)} { span {} }
                        }
                    }
                }
            }
            div.kadd {
                @if !suggested.is_empty() {
                    span.muted { "L'image propose aussi :" }
                    div.kchips { @for s in &suggested { button.kchip type="button" data-kept-path=(s) { span.plus { "+" } (s) } } }
                }
                @if !orphans.is_empty() {
                    span.muted { "Reprendre les données d'un ancien projet :" }
                    div.kchips { @for v in &orphans { button.kchip type="button" data-kept-vol=(v.name) { span.plus { "+" } (v.name.strip_prefix(docker::volume_prefix()).unwrap_or(&v.name)) } } }
                }
                div.kform {
                    label.kin { span.muted { "Dossier" } input.mono-input type="text" data-kept-input placeholder="/data" autocomplete="off" spellcheck="false" aria-label="Dossier à garder"; }
                    button.btn type="button" data-kept-add { "Garder ce dossier" }
                }
                p.help data-kept-err hidden {}
            }
            div.kbar data-kept-bar hidden {
                (icon_c("alert", "sm"))
                span { b data-kept-count {} " · le conteneur redémarre (quelques secondes)" }
                span.spacer {}
                button.btn.ghost type="button" data-kept-reset { "Annuler" }
                button.btn.primary { "Appliquer" }
            }
            template data-kept-new {
                li.krow.new {
                    span.kic.ok { (icon("folder")) }
                    span.kt { span.knew { b.mono data-path {} span.badge-new { "nouveau" } } span.ks data-sub { "Son contenu actuel est gardé" } }
                    span.ksz.mono { "—" }
                    span.kact { button.icon-btn.bare type="button" data-kept-drop aria-label="Retirer" { (icon_c("x", "sm")) } }
                }
            }
        }
    }
}
