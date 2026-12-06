//! Access page of private TCP/UDP ports (`portguard`): opens a project's « connexion
//! demandée » ports to one address for 1 h, 24 h or 7 days. Reached from the link (or QR
//! code) a refused app shows, which names the address it came from (`/a/<code>`), or from
//! DevHub for this browser's own address (`/access?project=…`). The profile must see the
//! project; taking an opening back is for who opened it or who manages the project.

use super::*;
use crate::portguard;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Redirect;
use axum::Form;

/// The project's private ports: (container, port as written, address to give).
fn guarded(st: &AppState, projects: &[Project], unit: &str) -> Vec<(String, String, String)> {
    projects
        .iter()
        .filter(|p| portguard::access_unit(p) == unit)
        .flat_map(|p| {
            p.ports
                .iter()
                .filter(|m| m.is_public() && m.guarded)
                .map(move |m| {
                    (
                        p.short_label().to_string(),
                        format!("{} {}", m.proto().to_uppercase(), m.host),
                        crate::proxy::public_address(st, m),
                    )
                })
        })
        .collect()
}

const DURATIONS: [(&str, i64, &str); 3] = [
    ("1h", 3600, "1 h"),
    ("24h", 86400, "24 h"),
    ("7j", 7 * 86400, "7 jours"),
];

/// `/a/<code>` (or in capitals, as the QR code writes it): the access page of that link.
pub async fn short(Path(code): Path<String>) -> Redirect {
    let code: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect::<String>()
        .to_ascii_uppercase();
    Redirect::to(&format!("/access/{code}"))
}

/// `/a/<code>/pack.zip`: the resource pack a refused Minecraft Java player downloads, the
/// same for everyone (the QR code is in the menu's text, `portguard::reply::java`). Only
/// while the code is valid.
pub async fn java_pack(Path(code): Path<String>) -> Response {
    if portguard::lookup(&code.to_ascii_uppercase()).is_none() {
        tracing::info!("porte Java : pack demandé pour un code inconnu ou expiré");
        return StatusCode::NOT_FOUND.into_response();
    };
    match portguard::reply::java::pack() {
        Some((zip, _)) => {
            tracing::info!("porte Java : pack téléchargé ({} octets)", zip.len());
            (
                [
                    (axum::http::header::CONTENT_TYPE, "application/zip"),
                    (axum::http::header::CACHE_CONTROL, "no-store"),
                ],
                zip.clone(),
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `/a/<code>/b/<name>`: the pictures of a refused Minecraft Bedrock player's own link, which
/// the gate's form shows (the game downloads them, so the gate's pack is the same for every
/// player, `bedrock-gate/main.go`, `imageBase`): `qr.png` (the QR code), `link.png` (the
/// link as text), `addr.png?h=<address>` (the address the player typed, on the transfer
/// screen) and `timer.png?r=<seconds>` (the countdown under the QR code, every second's
/// frame, drawn by the gate). Only while the code is valid.
pub async fn bedrock_picture(
    State(st): State<AppState>,
    Path((code, name)): Path<(String, String)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let code = code.to_ascii_uppercase();
    if portguard::lookup(&code).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // A picture never changes for its address (the code, and the query): drawn once, kept
    // (the form shown again after « J'ai ouvert l'accès » asks for the same QR code), and
    // marked as such for the game (immutable, ETag).
    let mut query: Vec<_> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
    query.sort();
    let key = format!("{code}/{name}?{}", query.join("&"));
    let png = match picture_cache(&key) {
        Some(png) => Some(png),
        None => {
            let png = draw_picture(&st, &code, &name, &q).await;
            if let Some(png) = &png {
                keep_picture(&key, png);
            }
            png
        }
    };
    match png {
        Some(png) => {
            let tag = format!("\"{}\"", &crate::db::sha256_hex(&key)[..16]);
            let headers_out = [
                (axum::http::header::CONTENT_TYPE, "image/png".to_string()),
                (
                    axum::http::header::CACHE_CONTROL,
                    "public, max-age=1800, immutable".to_string(),
                ),
                (axum::http::header::ETAG, tag.clone()),
            ];
            let same = headers
                .get(axum::http::header::IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.split(',').any(|t| t.trim() == tag));
            if same {
                return (StatusCode::NOT_MODIFIED, headers_out).into_response();
            }
            (headers_out, png.to_vec()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Pictures already drawn, by address, for as long as a code lasts.
type Pictures = std::collections::HashMap<String, (std::time::Instant, std::sync::Arc<[u8]>)>;
static PICTURES: std::sync::LazyLock<std::sync::Mutex<Pictures>> =
    std::sync::LazyLock::new(Default::default);
const PICTURE_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

fn picture_cache(key: &str) -> Option<std::sync::Arc<[u8]>> {
    let all = PICTURES.lock().unwrap();
    all.get(key)
        .filter(|(at, _)| at.elapsed() < PICTURE_TTL)
        .map(|(_, png)| png.clone())
}

fn keep_picture(key: &str, png: &std::sync::Arc<[u8]>) {
    let mut all = PICTURES.lock().unwrap();
    all.retain(|_, (at, _)| at.elapsed() < PICTURE_TTL);
    if all.len() < 2_000 {
        all.insert(key.to_string(), (std::time::Instant::now(), png.clone()));
    }
}

async fn draw_picture(
    st: &AppState,
    code: &str,
    name: &str,
    q: &std::collections::HashMap<String, String>,
) -> Option<std::sync::Arc<[u8]>> {
    let origin = st.cfg.origin.trim_end_matches('/');
    let png = match name {
        "qr.png" => portguard::qr_png(&portguard::qr_text(origin, code)),
        "link.png" => {
            let link = format!("{origin}/a/{code}");
            let short = link
                .split_once("://")
                .map(|x| x.1)
                .unwrap_or(&link)
                .to_string();
            portguard::gate_picture(st, "link", &short).await
        }
        // The countdown under the QR code: every second's frame from r seconds left.
        "timer.png" => match q.get("r").and_then(|r| r.parse::<u32>().ok()) {
            Some(r) if r <= 24 * 3600 => portguard::gate_picture(st, "timer", &r.to_string()).await,
            _ => None,
        },
        "addr.png" => match q.get("h").filter(|h| address_text(h)) {
            Some(h) => portguard::gate_picture(st, "addr", h).await,
            None => None,
        },
        _ => None,
    };
    png.map(Into::into)
}

/// An address as a player types it (name or IP, and port): nothing else is drawn.
fn address_text(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 80
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '[' | ']'))
}

/// Signed out, back here once signed in.
fn sign_in(st: &AppState, path: &str) -> Response {
    let next = format!("{}{path}", st.cfg.origin.trim_end_matches('/'));
    Redirect::to(&format!(
        "/login?{}",
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("next", &next)
            .finish()
    ))
    .into_response()
}

fn context(st: &AppState, jar: &CookieJar, path: &str) -> Result<Ctx, Response> {
    if crate::auth::current_profile(st, jar).is_none() {
        return Err(sign_in(st, path));
    }
    ctx(st, jar)
}

/// The page of a link given to a refused address.
pub async fn by_code(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(code): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let here = crate::auth::client_ip(&headers);
    if crate::auth::current_profile(&st, &jar).is_none() {
        // No session: a guest whose invitation is for this project, else sign in (or open
        // an invitation first).
        let found = portguard::lookup(&code);
        let invite = found
            .as_ref()
            .and_then(|c| guest_invite(&st, &jar, &c.unit));
        return Ok(match (found, invite) {
            (Some(c), Some(inv)) => guest_body(
                &st,
                &inv,
                &c.ip,
                &c.shown,
                &format!("/access/{code}"),
                Some(&code),
                &here,
                &q,
            ),
            (None, _) => guest_card(
                &st,
                "Lien expiré",
                html! { h1 { "Ce lien a expiré" } p.sub { "Un lien d'accès dure 30 minutes. Relance la connexion dans ton jeu ou ton application : un nouveau lien s'affichera." } },
            ),
            (Some(_), None) => {
                let next = format!("{}/access/{code}", st.cfg.origin.trim_end_matches('/'));
                let login = format!(
                    "/login?{}",
                    url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("next", &next)
                        .finish()
                );
                guest_card(
                    &st,
                    "Serveur privé",
                    html! {
                        h1 { "Serveur privé" }
                        p.sub { "Connecte-toi à DevHub pour ouvrir l'accès à ton adresse." }
                        a.btn.primary href=(login) { (icon("lock")) "Se connecter" }
                        p.sub style="margin:18px 0 0;font-size:13px" { "Pas de compte ? Ouvre d'abord le lien d'invitation qu'on t'a envoyé, puis reviens sur ce lien (ou rescanne le QR code)." }
                    },
                )
            }
        });
    }
    let ctx = context(&st, &jar, &format!("/access/{code}"))?;
    let Some(c) = portguard::lookup(&code) else {
        return Ok(page(
            &ctx,
            None,
            html! {
                div.card { div.card-b {
                    h3 { "Ce lien a expiré" }
                    p.muted { "Un lien d'accès dure 30 minutes. Relance la connexion dans ton jeu ou ton application : un nouveau lien s'affichera." }
                } }
            },
        ));
    };
    Ok(body(
        &st,
        &ctx,
        &c.unit,
        &c.ip,
        &c.shown,
        Some(&code),
        &here,
        &q,
    ))
}

/// This browser's own address.
pub async fn mine(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Markup, Response> {
    let unit = q.get("project").cloned().unwrap_or_default();
    let ctx = context(&st, &jar, &format!("/access?project={unit}"))?;
    let here = crate::auth::client_ip(&headers);
    let key = here.parse().map(portguard::ip_key).unwrap_or_default();
    Ok(body(&st, &ctx, &unit, &key, &here, None, &here, &q))
}

#[allow(clippy::too_many_arguments)]
fn body(
    st: &AppState,
    ctx: &Ctx,
    unit: &str,
    ip: &str,
    shown: &str,
    code: Option<&str>,
    here: &str,
    q: &HashMap<String, String>,
) -> Markup {
    if unit.is_empty() || !ctx.profile.sees(unit) {
        return page(
            ctx,
            None,
            html! {
                div.card { div.card-b {
                    h3 { "Pas d'accès à ce projet" }
                    p.muted { "Ton profil DevHub ne voit pas ce projet. Demande à la personne qui gère ce serveur de te le donner, puis rouvre ce lien." }
                } }
            },
        );
    }
    let ports = guarded(st, &ctx.projects, unit);
    let same = here.parse().map(portguard::ip_key).ok().as_deref() == Some(ip);
    let manages = ctx.profile.manages(unit);
    let (open, opened_here) = {
        let c = st.db.lock().unwrap();
        let all = db::port_access_list(&c, unit);
        let here_line = all.iter().find(|a| a.ip == ip).map(|a| {
            let may = manages || a.profile_id == ctx.profile.id;
            (a.expires_at, may.then_some(a.id))
        });
        (
            all.into_iter()
                .filter(|a| manages || a.profile_id == ctx.profile.id)
                .collect::<Vec<_>>(),
            here_line,
        )
    };
    let action = match code {
        Some(c) => format!("/access/{c}"),
        None => "/access".into(),
    };
    let back = match code {
        Some(c) => format!("/access/{c}"),
        None => format!("/access?project={unit}"),
    };
    // Addresses refused since let in are no longer shown.
    let refused: Vec<(i64, String)> = if manages {
        portguard::refused(unit)
    } else {
        Vec::new()
    }
    .into_iter()
    .filter(|(_, r)| {
        !r.parse()
            .is_ok_and(|ip| open.iter().any(|a| a.ip == portguard::ip_key(ip)))
    })
    .collect();
    page(
        ctx,
        Some(unit),
        html! {
            (flash(q))
            div.card.acc-card {
                div.card-h {
                    (ctx.avatar(unit, "sm", None))
                    h3 { (ctx.label(unit)) }
                    span.sub { "ports privés : il faut une adresse ouverte pour s'y connecter" }
                }
                div.card-b {
                    @if ports.is_empty() {
                        p.muted { "Ce projet n'a pas de port privé en ce moment : ses ports sont ouverts à tous, ou fermés." }
                    } @else {
                        div.acc-ports {
                            @for (c, spec, addr) in &ports {
                                div.acc-port { span.tag { (spec) } b.mono { (addr) } span.muted { (c) } }
                            }
                        }
                        div.acc-ip {
                            span.muted { "Adresse à ouvrir" }
                            b.mono { (shown) }
                            @if let Some((until, id)) = opened_here {
                                span.pill.public { (icon_c("check", "sm")) "ouverte, encore " (crate::timefmt::duration(until - db::now())) }
                                // Leaving the game: the address is closed and its games are
                                // cut (an encrypted game can't be asked for « /logout »).
                                @if let Some(id) = id {
                                    form.inline method="post" action={"/access/revoke/" (id)} data-confirm="Fermer l'accès de cette adresse ?" data-confirm-body="Les parties en cours depuis cette adresse sont coupées dans les 10 secondes. Il faudra rouvrir l'accès pour revenir." data-tone="warn" data-confirm-ok="Fermer l'accès" {
                                        input type="hidden" name="back" value=(back);
                                        button.btn.sm { (icon_c("logout", "sm")) "Fermer l'accès" }
                                    }
                                }
                            }
                        }
                        @if ip.is_empty() {
                            (alert("warn", html! { "DevHub ne voit pas l'adresse de ce navigateur. Ouvre le lien que ton application affiche quand elle est refusée." }))
                        } @else {
                            @if code.is_some() && !same {
                                (alert("info", html! {
                                    "Ce n'est pas l'adresse de ce navigateur (" span.mono { (if here.is_empty() { "inconnue" } else { here }) } "). "
                                    "C'est normal si tu as scanné le QR code avec ton téléphone. Ouvre seulement si c'est bien toi qui viens d'essayer de te connecter."
                                }))
                            }
                            form.acc-go method="post" action=(action) {
                                input type="hidden" name="project" value=(unit);
                                span.muted { "Ouvrir pour" }
                                @for (v, _, label) in DURATIONS {
                                    button class={"btn" (if v == "24h" { " primary" } else { "" })} name="for" value=(v) { (label) }
                                }
                            }
                            p.help { "Une partie en cours n'est pas coupée quand la durée se termine. Toutes les personnes qui partagent cette adresse (même box, même réseau) pourront se connecter." }
                        }
                    }
                }
            }
            @if !open.is_empty() {
                div.card style="margin-top:20px" {
                    div.card-h { h3 { "Adresses ouvertes" } span.sub { @if manages { "toutes, pour ce projet" } @else { "celles que tu as ouvertes" } } }
                    @for a in &open {
                        div.list-row {
                            span.avatar { (icon("globe")) }
                            div.t {
                                b.mono { (a.ip) }
                                div.dim style="font-size:12px" { "ouverte par " (if a.actor == "owner" { "le propriétaire" } else { a.actor.as_str() }) " · " (crate::timefmt::relative(a.created_at)) }
                            }
                            span.when { "encore " (crate::timefmt::duration(a.expires_at - db::now())) }
                            form.inline method="post" action={"/access/revoke/" (a.id)} data-confirm={"Retirer l'accès de " (a.ip) " ?"} data-confirm-body="Ses connexions en cours sont coupées dans les 30 secondes." data-tone="warn" data-confirm-ok="Retirer" {
                                input type="hidden" name="back" value=(back);
                                button.btn.sm { "Retirer" }
                            }
                        }
                    }
                }
            }
            @if manages {
                (lang_card(st, unit, &back))
                (invitations(st, unit, &back, q.get("invite_link").map(String::as_str)))
            }
            @if !refused.is_empty() {
                div.card style="margin-top:20px" {
                    div.card-h { h3 { "Refusées récemment" } span.sub { "adresses qui ont essayé de se connecter" } }
                    @for (at, ip) in &refused {
                        div.list-row {
                            span.avatar { (icon("lock")) }
                            div.t { b.mono { (ip) } }
                            span.when { (crate::timefmt::relative(*at)) }
                        }
                    }
                }
            }
        },
    )
}

fn page(ctx: &Ctx, unit: Option<&str>, body: Markup) -> Markup {
    let mut crumbs = vec![("DevHub".into(), Some("/".into()))];
    if let Some(u) = unit {
        let link = if ctx.stacks.iter().any(|s| s.name == u) {
            format!("/stacks/{u}")
        } else {
            format!("/projects/{u}")
        };
        crumbs.push((ctx.label(u).to_string(), Some(link)));
    }
    crumbs.push(("Accès aux ports".into(), None));
    render(
        ctx,
        Shell {
            title: "Accès aux ports",
            nav: Nav::Network,
            crumbs,
            actions: html! {},
        },
        html! {
            div.page-head { div { h1 { "Accès aux ports" } p.lead { "Ouvre les ports privés d'un projet à une adresse IP, le temps de jouer ou de travailler." } } }
            (body)
        },
    )
}

#[derive(serde::Deserialize)]
pub struct Open {
    #[serde(default)]
    project: String,
    #[serde(default, rename = "for")]
    duration: String,
}

/// Opens from a link: the address the link was given to.
pub async fn open_code(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(code): Path<String>,
    Form(f): Form<Open>,
) -> Result<Redirect, Response> {
    let back = format!("/access/{code}");
    let Some(c) = portguard::lookup(&code) else {
        return Ok(Redirect::to(&back));
    };
    grant(&st, &jar, &c.unit, &c.ip, &f.duration, &back)
}

/// Opens this browser's own address.
pub async fn open_mine(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(f): Form<Open>,
) -> Result<Redirect, Response> {
    let back = format!("/access?project={}", f.project);
    let Ok(ip) = crate::auth::client_ip(&headers).parse() else {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "adresse de ce navigateur inconnue",
        )));
    };
    grant(
        &st,
        &jar,
        &f.project,
        &portguard::ip_key(ip),
        &f.duration,
        &back,
    )
}

fn grant(
    st: &AppState,
    jar: &CookieJar,
    unit: &str,
    ip: &str,
    duration: &str,
    back: &str,
) -> Result<Redirect, Response> {
    let (who, until_max) = match crate::auth::current_profile(st, jar) {
        Some(p) if p.sees(unit) => (db::Opener::profile(&p), i64::MAX),
        Some(_) => {
            return Ok(Redirect::to(&crate::with_param(
                back,
                "err",
                "projet introuvable",
            )))
        }
        // A guest: up to the end of their invitation.
        None => match guest_invite(st, jar, unit) {
            Some(inv) => (db::Opener::guest(&inv), inv.expires_at),
            None => return Err(sign_in(st, back)),
        },
    };
    let Some((_, secs, label)) = DURATIONS.iter().find(|d| d.0 == duration) else {
        return Ok(Redirect::to(&crate::with_param(
            back,
            "err",
            "durée invalide",
        )));
    };
    let c = st.db.lock().unwrap();
    if let Err(e) = db::port_access_grant(&c, ip, unit, &who, (db::now() + secs).min(until_max)) {
        return Ok(Redirect::to(&crate::with_param(
            back,
            "err",
            &format!("{e:#}"),
        )));
    }
    db::audit(
        &c,
        &who.actor,
        "port-access",
        &format!("{unit} ← {ip} ({label})"),
    );
    Ok(Redirect::to(&crate::with_param(
        back,
        "ok",
        &format!(
            "C'est ouvert pour {label}. Relance la connexion dans ton jeu ou ton application."
        ),
    )))
}

#[derive(serde::Deserialize)]
pub struct Revoke {
    #[serde(default)]
    back: String,
}

pub async fn revoke(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(f): Form<Revoke>,
) -> Result<Redirect, Response> {
    let back = Some(f.back)
        .filter(|b| b.starts_with("/access") && !b.contains('\\'))
        .unwrap_or_else(|| "/network".into());
    let Some(who) = crate::auth::current_profile(&st, &jar) else {
        return Err(sign_in(&st, &back));
    };
    let c = st.db.lock().unwrap();
    let Some(a) = db::port_access_get(&c, id) else {
        return Ok(Redirect::to(&back));
    };
    if !(who.manages(&a.project) || (a.profile_id == who.id && who.sees(&a.project))) {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "tu ne peux pas retirer cet accès",
        )));
    }
    db::port_access_revoke(&c, id);
    db::audit(
        &c,
        &who.actor(),
        "port-access-revoke",
        &format!("{} ← {}", a.project, a.ip),
    );
    Ok(Redirect::to(&crate::with_param(
        &back,
        "ok",
        "Accès retiré.",
    )))
}

// ---------- Invitations (people without a DevHub profile) ----------

/// Invitations this browser opened (their links' secrets), newest first.
const GUEST: &str = "devhub_guest";

fn guest_tokens(jar: &CookieJar) -> Vec<String> {
    jar.get(GUEST)
        .map(|c| {
            c.value()
                .split('~')
                .filter(|t| !t.is_empty())
                .take(8)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// The valid invitation this browser holds for `unit`.
fn guest_invite(st: &AppState, jar: &CookieJar, unit: &str) -> Option<db::PortInvite> {
    let c = st.db.lock().unwrap();
    guest_tokens(jar)
        .iter()
        .filter_map(|t| db::port_invite_by_token(&c, t))
        .find(|i| i.project == unit)
}

fn guest_card(st: &AppState, title: &str, body: Markup) -> Markup {
    super::auth::standalone(title, crate::proxy::base_host(st), true, body)
}

/// Guest version of the access page: the project, its ports, the address and the durations.
#[allow(clippy::too_many_arguments)]
fn guest_body(
    st: &AppState,
    inv: &db::PortInvite,
    ip: &str,
    shown: &str,
    action: &str,
    code: Option<&str>,
    here: &str,
    q: &HashMap<String, String>,
) -> Markup {
    let projects = db::list_projects(&st.db.lock().unwrap()).unwrap_or_default();
    let ports = guarded(st, &projects, &inv.project);
    let title = db::list_stacks(&st.db.lock().unwrap())
        .into_iter()
        .find(|s| s.name == inv.project)
        .map(|s| s.label().to_string())
        .or_else(|| {
            projects
                .iter()
                .find(|p| p.name == inv.project)
                .map(|p| p.label().to_string())
        })
        .unwrap_or_else(|| inv.project.clone());
    let opened = db::port_access_list(&st.db.lock().unwrap(), &inv.project)
        .into_iter()
        .find(|a| a.ip == ip)
        .map(|a| a.expires_at);
    let same = here.parse().map(portguard::ip_key).ok().as_deref() == Some(ip);
    guest_card(
        st,
        &title,
        html! {
            h1 { (title) }
            p.sub { "Invitation pour " b style="color:var(--text)" { (inv.label) } " · encore " (crate::timefmt::duration(inv.expires_at - db::now())) }
            @if let Some(m) = q.get("ok") { p.sub style="color:var(--accent-ink)" { (m) } }
            @if let Some(m) = q.get("err") { p.sub style="color:var(--st-err)" { (m) } }
            @if ports.is_empty() {
                p.sub { "Ce projet n'a pas de port privé en ce moment : ses ports sont ouverts à tous, ou fermés." }
            } @else {
                div.detail { @for (c, spec, addr) in &ports { (spec) "  " (addr) "  (" (c) ")\n" } }
                @if ip.is_empty() {
                    p.sub { "DevHub ne voit pas l'adresse de ce navigateur. Ouvre le lien que ton application affiche quand elle est refusée." }
                } @else {
                    p.sub { "Adresse à ouvrir : " b.mono style="color:var(--text)" { (shown) }
                        @if let Some(until) = opened { br; "ouverte, encore " (crate::timefmt::duration(until - db::now())) } }
                    @if code.is_some() && !same {
                        p.sub style="font-size:13px" { "Ce n'est pas l'adresse de ce navigateur. C'est normal si tu as scanné le QR code avec ton téléphone. Ouvre seulement si c'est bien toi qui viens d'essayer de te connecter." }
                    }
                    form method="post" action=(action) {
                        @for (v, _, label) in DURATIONS {
                            button class={"btn" (if v == "24h" { " primary" } else { "" })} name="for" value=(v) { "Ouvrir pour " (label) }
                        }
                    }
                }
            }
        },
    )
}

/// `/g/<token>`: an invitation's link. The browser keeps it (cookie), so the links of a
/// refused game (QR code) open later without an account; its own address can be opened now.
pub async fn invite_page(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(token): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> (CookieJar, Markup) {
    let inv = db::port_invite_by_token(&st.db.lock().unwrap(), &token);
    let Some(inv) = inv else {
        return (
            jar,
            guest_card(
                &st,
                "Invitation",
                html! { h1 { "Invitation expirée" } p.sub { "Ce lien d'invitation a expiré ou a été retiré. Demande-en un nouveau à la personne qui gère ce serveur." } },
            ),
        );
    };
    let mut tokens = guest_tokens(&jar);
    tokens.retain(|t| *t != token);
    tokens.insert(0, token.clone());
    tokens.truncate(8);
    let cookie = axum_extra::extract::cookie::Cookie::build((GUEST, tokens.join("~")))
        .http_only(true)
        .secure(st.cfg.origin.starts_with("https"))
        .same_site(axum_extra::extract::cookie::SameSite::Lax)
        .path("/")
        .max_age(cookie::time::Duration::days(31))
        .build();
    let here = crate::auth::client_ip(&headers);
    let key = here.parse().map(portguard::ip_key).unwrap_or_default();
    let page = guest_body(
        &st,
        &inv,
        &key,
        &here,
        &format!("/g/{token}"),
        None,
        &here,
        &q,
    );
    (jar.add(cookie), page)
}

/// Opens the guest's own address from their invitation.
pub async fn invite_open(
    State(st): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Form(f): Form<Open>,
) -> Result<Redirect, Response> {
    let back = format!("/g/{token}");
    let Some(inv) = db::port_invite_by_token(&st.db.lock().unwrap(), &token) else {
        return Ok(Redirect::to(&back));
    };
    let Ok(ip) = crate::auth::client_ip(&headers).parse() else {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "adresse de ce navigateur inconnue",
        )));
    };
    let Some((_, secs, label)) = DURATIONS.iter().find(|d| d.0 == f.duration) else {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "durée invalide",
        )));
    };
    let c = st.db.lock().unwrap();
    let who = db::Opener::guest(&inv);
    let key = portguard::ip_key(ip);
    if let Err(e) = db::port_access_grant(
        &c,
        &key,
        &inv.project,
        &who,
        (db::now() + secs).min(inv.expires_at),
    ) {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            &format!("{e:#}"),
        )));
    }
    db::audit(
        &c,
        &who.actor,
        "port-access",
        &format!("{} ← {key} ({label})", inv.project),
    );
    Ok(Redirect::to(&crate::with_param(
        &back,
        "ok",
        &format!(
            "C'est ouvert pour {label}. Relance la connexion dans ton jeu ou ton application."
        ),
    )))
}

const VALIDITY: [(&str, i64, &str); 3] = [
    ("1j", 86400, "1 jour"),
    ("7j", 7 * 86400, "7 jours"),
    ("30j", 30 * 86400, "30 jours"),
];

/// The project's invitations, and the form to make one (who manages it).
fn invitations(st: &AppState, unit: &str, back: &str, new_link: Option<&str>) -> Markup {
    let list = db::port_invites(&st.db.lock().unwrap(), unit);
    html! {
        div.card style="margin-top:20px" #invitations {
            div.card-h { h3 { "Invitations" } span.sub { "pour les personnes sans compte DevHub" } }
            @if let Some(link) = new_link {
                div.card-b style="border-bottom:1px solid var(--line)" {
                    (alert("ok", html! { "Invitation créée. Envoie ce lien à la personne : il ne sera plus affiché." }))
                    div.row style="flex-wrap:nowrap;margin-top:12px" {
                        input.mono-input readonly value=(link) aria-label="Lien d'invitation" style="flex:1";
                        button.btn type="button" data-copy=(link) { (icon_c("copy", "sm")) "Copier" }
                    }
                }
            }
            @for i in &list {
                div.list-row {
                    span.avatar { (icon("mail")) }
                    div.t {
                        b { (i.label) }
                        div.dim style="font-size:12px" { "créée par " (if i.actor == "owner" { "le propriétaire" } else { i.actor.as_str() }) " · " (crate::timefmt::relative(i.created_at)) }
                    }
                    span.when { "encore " (crate::timefmt::duration(i.expires_at - db::now())) }
                    form.inline method="post" action={"/access/invite/revoke/" (i.id)} data-confirm={"Retirer l'invitation de " (i.label) " ?"} data-confirm-body="Son lien ne marchera plus, et les adresses qu'il a ouvertes sont fermées." data-tone="warn" data-confirm-ok="Retirer" {
                        input type="hidden" name="back" value=(back);
                        button.btn.sm { "Retirer" }
                    }
                }
            }
            div.card-b {
                form.acc-inv method="post" action="/access/invite" {
                    input type="hidden" name="project" value=(unit);
                    input type="hidden" name="back" value=(back);
                    input name="label" required maxlength="40" placeholder="Pour qui ? (ex. Lucas)" aria-label="Pour qui ?";
                    select name="valid" aria-label="Durée de l'invitation" {
                        @for (v, _, l) in VALIDITY { option value=(v) selected[v == "7j"] { "valable " (l) } }
                    }
                    button.btn { (icon_c("plus", "sm")) "Créer un lien" }
                }
                p.help { "Le lien permet d'ouvrir les ports privés de ce projet à sa propre adresse, sans compte. Retirer l'invitation ferme aussi les adresses qu'elle a ouvertes." }
            }
        }
    }
}

#[derive(serde::Deserialize)]
pub struct NewInvite {
    #[serde(default)]
    project: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    valid: String,
    #[serde(default)]
    back: String,
}

/// Makes an invitation and shows its link once (the base only keeps its sha256).
pub async fn invite_create(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(f): Form<NewInvite>,
) -> Result<Response, Response> {
    let back = Some(f.back.clone())
        .filter(|b| b.starts_with("/access") && !b.contains('\\'))
        .unwrap_or_else(|| format!("/access?project={}", f.project));
    let ctx = context(&st, &jar, &back)?;
    if !ctx.profile.manages(&f.project) {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "seule une personne qui gère ce projet peut inviter",
        ))
        .into_response());
    }
    let label: String = f
        .label
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    if label.is_empty() {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "indique pour qui est l'invitation",
        ))
        .into_response());
    }
    let Some((_, secs, _)) = VALIDITY.iter().find(|v| v.0 == f.valid) else {
        return Ok(
            Redirect::to(&crate::with_param(&back, "err", "durée invalide")).into_response(),
        );
    };
    let token = crate::random_token(24);
    {
        let c = st.db.lock().unwrap();
        db::port_invite_create(
            &c,
            &token,
            &f.project,
            &label,
            &ctx.profile,
            db::now() + secs,
        )
        .map_err(|e| {
            Redirect::to(&crate::with_param(&back, "err", &format!("{e:#}"))).into_response()
        })?;
        db::audit(
            &c,
            &ctx.profile.actor(),
            "port-invite",
            &format!("{} → {label}", f.project),
        );
    }
    let link = format!("{}/g/{token}", st.cfg.origin.trim_end_matches('/'));
    let here = crate::auth::client_ip(&headers);
    let key = here.parse().map(portguard::ip_key).unwrap_or_default();
    let q = HashMap::from([("invite_link".to_string(), link)]);
    Ok(body(&st, &ctx, &f.project, &key, &here, None, &here, &q).into_response())
}

pub async fn invite_revoke(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(f): Form<Revoke>,
) -> Result<Redirect, Response> {
    let back = Some(f.back)
        .filter(|b| b.starts_with("/access") && !b.contains('\\'))
        .unwrap_or_else(|| "/network".into());
    let Some(who) = crate::auth::current_profile(&st, &jar) else {
        return Err(sign_in(&st, &back));
    };
    let c = st.db.lock().unwrap();
    let Some(i) = db::port_invite_get(&c, id) else {
        return Ok(Redirect::to(&back));
    };
    if !who.manages(&i.project) {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "tu ne peux pas retirer cette invitation",
        )));
    }
    db::port_invite_revoke(&c, id);
    db::audit(
        &c,
        &who.actor(),
        "port-invite-revoke",
        &format!("{} → {}", i.project, i.label),
    );
    Ok(Redirect::to(&crate::with_param(
        &back,
        "ok",
        "Invitation retirée.",
    )))
}

// ---------- Language of the refusals ----------

/// The language the game shows a refused player (who manages the project): the games don't
/// say the player's before DevHub answers.
fn lang_card(st: &AppState, unit: &str, back: &str) -> Markup {
    let now = portguard::lang_of(st, unit);
    html! {
        div.card style="margin-top:20px" #lang {
            div.card-h { h3 { "Langue des messages" } span.sub { "ce que voit un joueur refusé" } }
            div.card-b {
                form.acc-inv method="post" action="/access/lang" {
                    input type="hidden" name="project" value=(unit);
                    input type="hidden" name="back" value=(back);
                    select name="lang" aria-label="Langue des messages" {
                        @for (l, code, label) in portguard::reply::Lang::ALL { option value=(code) selected[l == now] { (label) } }
                    }
                    button.btn { "Enregistrer" }
                }
                p.help { "Le message « connecte-toi sur … » s'affiche dans cette langue pour tous les joueurs de ce projet : le jeu ne dit pas la langue du joueur avant que DevHub réponde." }
            }
        }
    }
}

#[derive(serde::Deserialize)]
pub struct SetLang {
    #[serde(default)]
    project: String,
    #[serde(default)]
    lang: String,
    #[serde(default)]
    back: String,
}

pub async fn set_lang(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(f): Form<SetLang>,
) -> Result<Redirect, Response> {
    let back = Some(f.back.clone())
        .filter(|b| b.starts_with("/access") && !b.contains('\\'))
        .unwrap_or_else(|| format!("/access?project={}", f.project));
    let Some(who) = crate::auth::current_profile(&st, &jar) else {
        return Err(sign_in(&st, &back));
    };
    if !who.manages(&f.project) {
        return Ok(Redirect::to(&crate::with_param(
            &back,
            "err",
            "seule une personne qui gère ce projet peut changer la langue",
        )));
    }
    let lang = portguard::reply::Lang::of(Some(f.lang.as_str()));
    let c = st.db.lock().unwrap();
    let stored = (lang != portguard::reply::Lang::Fr).then_some(lang.code());
    db::set_setting(&c, &portguard::lang_key(&f.project), stored).map_err(|e| {
        Redirect::to(&crate::with_param(&back, "err", &format!("{e:#}"))).into_response()
    })?;
    db::audit(
        &c,
        &who.actor(),
        "port-lang",
        &format!("{} → {}", f.project, lang.code()),
    );
    Ok(Redirect::to(&crate::with_param(
        &back,
        "ok",
        "Langue des messages enregistrée.",
    )))
}

#[cfg(test)]
mod picture_tests {
    #[test]
    fn only_an_address_is_drawn() {
        for ok in [
            "play.example.com:19132",
            "203.0.113.7:19132",
            "[2001:db8::1]:19132",
        ] {
            assert!(super::address_text(ok), "{ok}");
        }
        for bad in ["", "a b", "<script>", "x/y", &"a".repeat(81)] {
            assert!(!super::address_text(bad), "{bad}");
        }
    }

    #[test]
    fn a_picture_is_drawn_once_for_its_address() {
        let png: std::sync::Arc<[u8]> = vec![1u8, 2, 3].into();
        assert!(super::picture_cache("K7F3QZ/qr.png?").is_none());
        super::keep_picture("K7F3QZ/qr.png?", &png);
        assert_eq!(
            &*super::picture_cache("K7F3QZ/qr.png?").unwrap(),
            &[1, 2, 3]
        );
        assert!(super::picture_cache("K7F3QZ/timer.png?r=4").is_none());
    }

    #[test]
    fn the_qr_code_is_a_png() {
        let png = crate::portguard::qr_png("DEV.EXAMPLE.COM/A/K7F3QZ").unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        // IHDR: 8 bits, colour type 6 (RGBA): the game leaves a greyscale image blank.
        assert_eq!(&png[24..26], &[8, 6]);
    }
}
