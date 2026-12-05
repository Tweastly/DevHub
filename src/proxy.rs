//! Subdomain reverse proxy: <project>.<domain> → first port, <project>-<port>.<domain> → that port.
//! Handles WebSocket upgrades (dev servers' HMR) and never forwards the DevHub session cookie.

use crate::{auth, db, docker, AppState};
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use hyper_util::rt::TokioIo;
use std::collections::HashMap;

pub struct Target {
    pub project: db::Project,
    pub container_port: u16,
    pub host_port: u16,
}

/// Base host of the dashboard, port included (e.g. "dev.example.com" or "localhost:8080").
pub fn base_host(st: &AppState) -> &str {
    st.cfg
        .origin
        .split_once("://")
        .map(|x| x.1)
        .unwrap_or(&st.cfg.origin)
}

/// Only allow post-login redirects to the dashboard or one of its project subdomains.
pub fn safe_next(st: &AppState, next: &str) -> Option<String> {
    let u = url::Url::parse(next).ok()?;
    let scheme = st.cfg.origin.split_once("://")?.0;
    let host = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str()?),
        None => u.host_str()?.to_string(),
    };
    let base = base_host(st);
    // Without a domain, projects are the same address on other ports.
    let same_ip =
        st.cfg.ip_mode && host.rsplit_once(':').map_or(host.as_str(), |x| x.0) == base_ip(st);
    (u.scheme() == scheme && (host == base || host.ends_with(&format!(".{base}")) || same_ip))
        .then(|| u.to_string())
}

/// Host players connect to: the dashboard's domain already points at the VPS.
/// Override with DEVHUB_PUBLIC_HOST (e.g. "mc.example.com").
pub fn public_host(st: &AppState) -> String {
    std::env::var("DEVHUB_PUBLIC_HOST")
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| st.cfg.domain.clone())
}

/// What players type to join a public port. Minecraft Java's default port is implied,
/// so 25565/tcp shows as just the host; UDP (Bedrock asks address and port apart) keeps it.
pub fn public_address(st: &AppState, m: &crate::db::PortMap) -> String {
    let host = public_host(st);
    if m.tcp && m.host == 25565 {
        host
    } else {
        format!("{host}:{}", m.host)
    }
}

/// The server's address without the dashboard's port ("203.0.113.7" for "203.0.113.7:8443").
fn base_ip(st: &AppState) -> &str {
    let b = base_host(st);
    b.rsplit_once(':').map_or(b, |x| x.0)
}

/// Address of a project's web port (`port`: container port, None = the first one).
pub fn url_for(st: &AppState, p: &db::Project, port: Option<u16>) -> String {
    let scheme = st
        .cfg
        .origin
        .split_once("://")
        .map(|x| x.0)
        .unwrap_or("https");
    if st.cfg.ip_mode {
        // No subdomains: the project's port on the server answers for it.
        let m = match port {
            Some(c) => p.http_ports().find(|m| m.container == c),
            None => p.first_http(),
        };
        return match m {
            Some(m) => format!("{scheme}://{}:{}", base_ip(st), m.host),
            None => format!("{scheme}://{}", base_ip(st)),
        };
    }
    match port {
        Some(port) => format!("{scheme}://{}-{port}.{}", p.name, base_host(st)),
        None => format!("{scheme}://{}.{}", p.name, base_host(st)),
    }
}

/// Without a domain: the project whose web port has this number on the server.
fn resolve_port(st: &AppState, port: u16) -> Option<Target> {
    let c = st.db.lock().unwrap();
    db::list_projects(&c)
        .ok()?
        .into_iter()
        .filter(|p| p.auto_domain)
        .find_map(|p| {
            let m = p.http_ports().find(|m| m.host == port)?.clone();
            Some(Target {
                project: p,
                container_port: m.container,
                host_port: m.host,
            })
        })
}

/// The automatic address of a project (its first web port, or `port`), unless the
/// project turned it off.
pub fn auto_url(st: &AppState, p: &db::Project, port: Option<u16>) -> Option<String> {
    p.auto_domain.then(|| url_for(st, p, port))
}

/// Resolves a subdomain label to a project and port.
pub fn resolve(st: &AppState, host: &str) -> Option<Target> {
    let label = host.strip_suffix(base_host(st))?.strip_suffix('.')?;
    if label.contains('.') {
        return None;
    }
    let c = st.db.lock().unwrap();
    // "<name>-<port>" if <port> is one of the project's ports, else plain "<name>".
    if let Some((name, port)) = label.rsplit_once('-') {
        if let (Ok(port), Ok(Some(p))) = (port.parse::<u16>(), db::get_project(&c, name)) {
            let found = p.http_ports().find(|m| m.container == port).cloned();
            if let Some(m) = found.filter(|_| p.auto_domain) {
                return Some(Target {
                    project: p,
                    container_port: m.container,
                    host_port: m.host,
                });
            }
        }
    }
    let p = match db::get_project(&c, label).ok()? {
        Some(p) => p,
        // A project of several containers: its entry container.
        None => {
            let stack = db::get_stack(&c, label)?;
            db::stack_entry(&stack, &db::stack_members(&c, label))?
        }
    };
    if !p.auto_domain {
        return None;
    }
    let m = p.first_http()?.clone();
    Some(Target {
        project: p,
        container_port: m.container,
        host_port: m.host,
    })
}

/// Sends a request of a project's entry container to the container one of the project's
/// paths names, if it matches one (rewriting the path when the route takes its prefix off).
fn route_path(st: &AppState, t: Target, req: &mut Request) -> Target {
    let Some(stack) = t.project.stack.clone() else {
        return t;
    };
    let c = st.db.lock().unwrap();
    let Some(s) = db::get_stack(&c, &stack) else {
        return t;
    };
    let members = db::stack_members(&c, &stack);
    if db::stack_entry(&s, &members).is_none_or(|e| e.name != t.project.name) {
        return t;
    }
    let routes = db::routes_of(&c, &stack);
    let Some(r) = db::route_for(&routes, req.uri().path()) else {
        return t;
    };
    let Some(p) = members.into_iter().find(|m| m.name == r.project) else {
        return t;
    };
    let Some(m) = p
        .ports
        .iter()
        .find(|m| m.container == r.port && !m.is_public())
        .cloned()
    else {
        return t;
    };
    let path = db::routed_path(r, req.uri().path());
    let pq = match req.uri().query() {
        Some(q) => format!("{path}?{q}"),
        None => path,
    };
    if let Ok(u) = pq.parse::<axum::http::Uri>() {
        *req.uri_mut() = u;
    }
    Target {
        project: p,
        container_port: m.container,
        host_port: m.host,
    }
}

/// The address of a project of several containers: `<name>.<domain>`, served by its entry
/// container (without a domain, the entry container's own port). None without one.
pub fn stack_url(st: &AppState, stack: &str, entry: Option<&db::Project>) -> Option<String> {
    let e = entry.filter(|e| e.auto_domain && e.first_http().is_some())?;
    if st.cfg.ip_mode || e.name == stack {
        return Some(url_for(st, e, None));
    }
    let scheme = st
        .cfg
        .origin
        .split_once("://")
        .map(|x| x.0)
        .unwrap_or("https");
    Some(format!("{scheme}://{stack}.{}", base_host(st)))
}

/// Custom domain (e.g. app.example.com) → project and port.
pub fn resolve_custom(st: &AppState, host: &str) -> Option<Target> {
    let c = st.db.lock().unwrap();
    let (project, port) = db::domain(&c, &host.to_ascii_lowercase())?;
    let p = db::get_project(&c, &project).ok()??;
    let m = p.http_ports().find(|m| m.container == port)?.clone();
    Some(Target {
        project: p,
        container_port: m.container,
        host_port: m.host,
    })
}

const HANDOFF_PATH: &str = "/__devhub/auth";

/// What a handoff code opens on the project's domain: a session of the same passkey, or of
/// the same profile for a password sign-in, that ends with the DevHub session it came from.
pub struct Handoff {
    host: String,
    expires: i64,
    passkey: Option<i64>,
    profile: Option<i64>,
    parent: String,
}
const HANDOFF_TTL: i64 = 60;

/// Dashboard side of the session handoff for custom domains, which can't see the
/// dashboard's cookie: mints a one-time code bound to the target host and sends the
/// browser there.
pub async fn handoff(
    State(st): State<AppState>,
    jar: CookieJar,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let next = q.get("next").cloned().unwrap_or_default();
    let Some(u) = url::Url::parse(&next).ok() else {
        return (StatusCode::BAD_REQUEST, "next invalide").into_response();
    };
    let host = match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => return (StatusCode::BAD_REQUEST, "next invalide").into_response(),
    };
    let Some(target) = resolve_custom(&st, &host) else {
        return (StatusCode::BAD_REQUEST, "domaine inconnu").into_response();
    };
    // The code travels in the address: never in clear when DevHub itself is on https.
    if st.cfg.origin.starts_with("https") && u.scheme() != "https" {
        return (StatusCode::BAD_REQUEST, "next invalide").into_response();
    }
    let profile = auth::current_profile(&st, &jar);
    if profile
        .as_ref()
        .is_some_and(|p| !p.sees(&target.project.name))
    {
        return error_page(
            &st,
            StatusCode::FORBIDDEN,
            "Accès refusé",
            "Ton profil n'a pas accès à ce projet.",
            None,
            None,
        );
    }
    // The code goes wherever the domain's DNS sends the browser: only to this server. A
    // domain that expired, was mistyped or points elsewhere would hand the code to a stranger.
    if !points_here(&st, &host).await {
        let name = maud::html! { (host.split(':').next().unwrap_or("")) }.into_string();
        return error_page(&st, StatusCode::FORBIDDEN, "Domaine non relié",
            &format!("<b>{name}</b> ne mène pas à ce serveur : DevHub n'y envoie pas de connexion. \
                      Fais pointer son DNS vers ce serveur (enregistrement A, sans proxy), puis recharge la page."), None, None);
    }
    if profile.is_none() && !q.contains_key("again") {
        // Coming from the project's domain is a cross-site navigation: the browser holds back
        // the dashboard's SameSite=Strict cookie, and a signed-in profile looked signed out
        // (sign-in asked again and again). One hop started by this page brings it along.
        let again = url::Url::parse_with_params(
            &format!("{}/auth/handoff", st.cfg.origin),
            [("next", next.as_str()), ("again", "1")],
        )
        .map(|u| u.to_string())
        .unwrap_or_default();
        let page = maud::html! {
            (maud::DOCTYPE)
            html { head { meta charset="utf-8"; meta name="robots" content="noindex"; meta http-equiv="refresh" content={"0;url=" (again)}; title { "DevHub" } } body {} }
        };
        return (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], page).into_response();
    }
    if profile.is_none() {
        let me = format!("{}/auth/handoff", st.cfg.origin);
        let back = url::Url::parse_with_params(&me, [("next", &next)])
            .map(|u| u.to_string())
            .unwrap_or(me);
        let login =
            url::Url::parse_with_params(&format!("{}/login", st.cfg.origin), [("next", back)])
                .map(|u| u.to_string());
        return axum::response::Redirect::to(&login.unwrap_or_default()).into_response();
    }
    let code = crate::random_token(32);
    // The custom-domain session is opened for the same passkey, hence the same profile. A
    // password sign-in (DevHub without a domain name) has none: it carries the profile, as
    // its own session does. Without it the project's domain got a session of nobody, and
    // the private page sent the browser back here endlessly.
    let passkey = auth::current_passkey(&st, &jar).map(|p| p.0);
    let profile_id = if passkey.is_none() {
        profile.map(|p| p.id)
    } else {
        None
    };
    let parent = jar
        .get(auth::COOKIE)
        .map(|c| c.value().to_string())
        .unwrap_or_default();
    let h = Handoff {
        host: host.clone(),
        expires: db::now() + HANDOFF_TTL,
        passkey,
        profile: profile_id,
        parent,
    };
    {
        // Codes last a minute; at most a thousand waiting.
        let mut all = st.handoffs.lock().unwrap();
        all.retain(|_, x| x.expires > db::now());
        if all.len() >= 1000 {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                "trop de connexions en cours : réessaie dans une minute",
            )
                .into_response();
        }
        all.insert(code.clone(), h);
    }
    let path = match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().to_string(),
    };
    let target = url::Url::parse_with_params(
        &format!("{}://{host}{HANDOFF_PATH}", u.scheme()),
        [("code", code.as_str()), ("next", path.as_str())],
    );
    axum::response::Redirect::to(&target.map(|u| u.to_string()).unwrap_or_default()).into_response()
}

/// Addresses `host` ("name" or "name:port") resolves to, its port left out.
async fn addresses(host: &str) -> std::collections::HashSet<std::net::IpAddr> {
    let name = if host.parse::<std::net::IpAddr>().is_ok() {
        host
    } else if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host.rsplit_once(':')
            .filter(|(_, p)| p.parse::<u16>().is_ok())
            .map_or(host, |x| x.0)
    };
    if let Ok(ip) = name.parse::<std::net::IpAddr>() {
        return std::iter::once(ip).collect();
    }
    let look = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::lookup_host((name, 443)),
    )
    .await;
    match look {
        Ok(Ok(it)) => it.map(|a| a.ip()).collect(),
        _ => Default::default(),
    }
}

/// `host` leads to this server: every address its DNS gives is one of DevHub's own (those
/// of its domain, of DEVHUB_PUBLIC_HOST, or its IP without a domain).
pub async fn points_here(st: &AppState, host: &str) -> bool {
    let theirs = addresses(host).await;
    if theirs.is_empty() {
        return false;
    }
    let mut ours = addresses(base_host(st)).await;
    let public = public_host(st);
    if public != st.cfg.domain {
        ours.extend(addresses(&public).await);
    }
    theirs.is_subset(&ours)
}

/// Custom-domain side: trades the code for a session cookie scoped to this host only.
fn handoff_finish(st: &AppState, host: &str, req: &Request) -> Response {
    let q: HashMap<String, String> =
        url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    let code = q.get("code").cloned().unwrap_or_default();
    let who = {
        let mut h = st.handoffs.lock().unwrap();
        h.retain(|_, x| x.expires > db::now());
        h.remove(&code).filter(|x| x.host == host)
    };
    let Some(who) = who else {
        return error_page(
            st,
            StatusCode::FORBIDDEN,
            "Lien expiré",
            "Ce lien de connexion n'est plus valable. Recharge la page du projet.",
            None,
            None,
        );
    };
    let token = crate::random_token(32);
    if db::create_session_from(
        &st.db.lock().unwrap(),
        &token,
        7 * 24 * 3600,
        who.passkey,
        who.profile,
        Some((&who.parent, host)),
    )
    .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let next = q
        .get("next")
        .filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.contains('\\'))
        .cloned()
        .unwrap_or_else(|| "/".into());
    let secure = if st.cfg.origin.starts_with("https") {
        "; Secure"
    } else {
        ""
    };
    // Lax, not Strict: the cookie must survive the redirect chain that started on the dashboard.
    let cookie = format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800{secure}",
        auth::COOKIE
    );
    (
        StatusCode::SEE_OTHER,
        [(header::SET_COOKIE, cookie), (header::LOCATION, next)],
    )
        .into_response()
}

/// Middleware in front of the whole app: project hosts are proxied, everything else continues.
pub async fn middleware(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if host == base_host(&st) {
        return next.run(req).await;
    }
    // Without a domain, on the server's IP: a port of the project range is a project, anything
    // else the dashboard. Another name is a project's own domain.
    let on_ip =
        st.cfg.ip_mode && host.rsplit_once(':').map_or(host.as_str(), |x| x.0) == base_ip(&st);
    let ip_port = on_ip.then(|| {
        host.rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .filter(|p| (st.cfg.port_range.0..=st.cfg.port_range.1).contains(p))
    });
    if ip_port == Some(None) {
        return next.run(req).await;
    }
    let custom = if ip_port.is_some() {
        None
    } else {
        resolve_custom(&st, &host)
    };
    if ip_port.is_none() && custom.is_none() && !host.ends_with(&format!(".{}", base_host(&st))) {
        return next.run(req).await;
    }
    if custom.is_some() && req.uri().path() == HANDOFF_PATH {
        return handoff_finish(&st, &host, &req);
    }
    let found = match ip_port {
        Some(Some(port)) => resolve_port(&st, port),
        _ => custom.or_else(|| resolve(&st, &host)),
    };
    // The entry container of a project of several containers: a path of the project's address
    // may go to another of its containers ("/api" → api:8080), its prefix taken off or not.
    let mut req = req;
    let found = match found {
        Some(t) => Some(route_path(&st, t, &mut req)),
        None => None,
    };
    // The dashboard's sessions, and on a project's own domain the one opened for it only.
    let viewer = CookieJar::from_headers(req.headers())
        .get(auth::COOKIE)
        .and_then(|c| db::session_profile_on(&st.db.lock().unwrap(), c.value(), Some(&host)));
    let Some(t) = found else {
        // Signed out, an address that leads nowhere looks like a private project: no one
        // can tell from outside which projects exist.
        if viewer.is_none() && !matches!(ip_port, Some(Some(_))) {
            return private_page(&st, &req, &host, on_ip, None);
        }
        // The Host header comes from the client: escaped before going into the HTML message.
        let label = match ip_port {
            Some(Some(port)) => format!("port {port}"),
            _ => maud::html! { (host.split('.').next().unwrap_or("")) }.into_string(),
        };
        return error_page(
            &st,
            StatusCode::NOT_FOUND,
            "Introuvable",
            &format!("Aucun projet ne correspond à « {label} »."),
            None,
            None,
        );
    };
    // Private projects: a signed-in profile that may see this project. Others get the private page
    // (whose login link also lets them switch to a profile that can).
    if !t.project.public && !viewer.as_ref().is_some_and(|p| p.sees(&t.project.name)) {
        return private_page(&st, &req, &host, on_ip, Some(&t.project.name));
    }
    let owner = viewer.as_ref().is_some_and(|p| p.sees(&t.project.name));
    let private = !t.project.public;
    let name = t.project.name.clone();
    let stream = match connect(&st, &t).await {
        Ok(s) => s,
        Err(e) => {
            let state = docker::state(&st.docker, &name).await;
            let manage = format!("{}/projects/{name}", st.cfg.origin);
            return if state != "running" {
                error_page(
                    &st,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Projet arrêté",
                    &format!("<b>{name}</b> n'est pas démarré pour le moment."),
                    None,
                    owner.then_some(("Ouvrir dans DevHub", manage.as_str())),
                )
            } else {
                error_page(
                    &st,
                    StatusCode::BAD_GATEWAY,
                    "Le serveur ne répond pas",
                    &format!(
                        "Rien n'écoute sur le port <b>{}</b> dans <b>{name}</b>. \
                              Lance ton serveur en écoutant sur <code>0.0.0.0</code>.",
                        t.container_port
                    ),
                    owner.then(|| e.to_string()).as_deref(),
                    owner.then_some(("Ouvrir dans DevHub", manage.as_str())),
                )
            };
        }
    };
    // A DevHub run as a project names its session cookie like this one: drop only the
    // cookies that are sessions here, so it keeps its own and the admin session stays out.
    let nested = docker::is_devhub_image(&t.project.image);
    let ours = |v: &str| {
        !nested || db::session_profile_on(&st.db.lock().unwrap(), v, Some(&host)).is_some()
    };
    match forward(
        req,
        stream,
        &host,
        st.cfg.origin.starts_with("https"),
        &ours,
    )
    .await
    {
        Ok(mut r) => {
            r.extensions_mut().insert(crate::i18n::Untouched);
            // A project can't set DevHub's session cookie (its domain is a subdomain of the
            // dashboard's, or the same IP): no forced sign-out, no session slipped in.
            if !nested {
                drop_session_cookies(r.headers_mut());
            }
            if private {
                keep_private(&mut r);
            }
            r
        }
        Err(e) => error_page(
            &st,
            StatusCode::BAD_GATEWAY,
            "Erreur de connexion",
            &format!("La connexion à <b>{name}</b> a été interrompue."),
            owner.then(|| e.to_string()).as_deref(),
            None,
        ),
    }
}

/// A private project's answers: its pages are asked of DevHub again each time, which checks
/// the sign-in (without it the browser showed them from its cache after signing out), and no
/// shared cache (a CDN in front) may keep any of them. An app's own caching stays, made private.
fn keep_private(r: &mut Response) {
    let html = r
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/html"));
    let cc = r
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase);
    let value = match cc {
        _ if html => "private, no-cache".to_string(),
        None => "private, no-cache".to_string(),
        Some(c) if c.contains("no-store") || c.contains("private") => return,
        Some(c) => std::iter::once("private")
            .chain(
                c.split(',')
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && *d != "public"),
            )
            .collect::<Vec<_>>()
            .join(", "),
    };
    if let Ok(v) = HeaderValue::from_str(&value) {
        r.headers_mut().insert(header::CACHE_CONTROL, v);
    }
}

/// Connects to the project. If the container name doesn't resolve, DevHub has most likely
/// lost its attachment to the project network (e.g. after being recreated): rejoin and retry once.
async fn connect(st: &AppState, t: &Target) -> anyhow::Result<tokio::net::TcpStream> {
    let Some(me) = &st.cfg.self_container else {
        return Ok(tokio::net::TcpStream::connect(("127.0.0.1", t.host_port)).await?);
    };
    if st.cfg.host_network {
        // The address is remembered; a recreated container has a new one: look again once.
        let (name, cp, hp) = (&t.project.name, t.container_port, t.host_port);
        let addr =
            docker::project_addr(&st.docker, docker::Reach::Address, name, cp, hp, false).await;
        return match tokio::net::TcpStream::connect(&addr).await {
            Ok(s) => Ok(s),
            Err(_) => Ok(tokio::net::TcpStream::connect(
                docker::project_addr(&st.docker, docker::Reach::Address, name, cp, hp, true).await,
            )
            .await?),
        };
    }
    let addr = format!(
        "{}:{}",
        docker::container_name(&t.project.name),
        t.container_port
    );
    match tokio::net::TcpStream::connect(&addr).await {
        Ok(s) => Ok(s),
        Err(_) => {
            docker::join_network(&st.docker, &docker::network_name(&t.project.name), me).await;
            Ok(tokio::net::TcpStream::connect(&addr).await?)
        }
    }
}

fn error_page(
    st: &AppState,
    code: StatusCode,
    title: &str,
    message: &str,
    detail: Option<&str>,
    action: Option<(&str, &str)>,
) -> Response {
    (
        code,
        crate::web::auth::error_page(
            code.as_u16(),
            title,
            message,
            detail,
            action,
            &st.cfg.origin,
            base_host(st),
        ),
    )
        .into_response()
}

async fn forward(
    mut req: Request,
    stream: tokio::net::TcpStream,
    host: &str,
    https: bool,
    ours: &(dyn Fn(&str) -> bool + Sync),
) -> anyhow::Result<Response> {
    let client_upgrade = hyper::upgrade::on(&mut req);

    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    *req.uri_mut() = path.parse()?;
    let h = req.headers_mut();
    strip_session_cookie(h, ours);
    h.insert("x-forwarded-host", HeaderValue::from_str(host)?);
    h.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if https { "https" } else { "http" }),
    );

    let (mut sender, conn) =
        hyper::client::conn::http1::handshake::<_, Body>(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    let mut resp = sender.send_request(req).await?;

    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let server_upgrade = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            if let (Ok(c), Ok(s)) = (client_upgrade.await, server_upgrade.await) {
                let _ =
                    tokio::io::copy_bidirectional(&mut TokioIo::new(c), &mut TokioIo::new(s)).await;
            }
        });
    }
    Ok(resp.map(Body::new))
}

/// Removes the answer's `Set-Cookie` lines that would set DevHub's session cookie.
fn drop_session_cookies(h: &mut axum::http::HeaderMap) {
    let kept: Vec<HeaderValue> = h
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|v| {
            v.to_str().map_or(true, |v| {
                v.split(['=', ';']).next().map(str::trim) != Some(auth::COOKIE)
            })
        })
        .cloned()
        .collect();
    h.remove(header::SET_COOKIE);
    for v in kept {
        h.append(header::SET_COOKIE, v);
    }
}

/// Removes the DevHub session cookies for which `ours(value)` holds.
fn strip_session_cookie(h: &mut axum::http::HeaderMap, ours: &dyn Fn(&str) -> bool) {
    let kept: Vec<String> = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|c| {
            !c.is_empty()
                && !c
                    .strip_prefix(&format!("{}=", auth::COOKIE))
                    .is_some_and(ours)
        })
        .map(String::from)
        .collect();
    h.remove(header::COOKIE);
    if !kept.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&kept.join("; ")) {
            h.insert(header::COOKIE, v);
        }
    }
}

/// The page of a private project, whose sign-in link comes back to this address. It names
/// the address asked for, not the project: the same page for an address that leads nowhere
/// (on the IP, where each project has its port, the project's name).
fn private_page(
    st: &AppState,
    req: &Request,
    host: &str,
    on_ip: bool,
    project: Option<&str>,
) -> Response {
    let sub = host.strip_suffix(&format!(".{}", base_host(st)));
    let name = match (on_ip, project) {
        (true, Some(p)) => p,
        _ => sub.unwrap_or(host),
    };
    // Absolute, on this very host: a path like "//other.site" can't send it elsewhere.
    let scheme = if st.cfg.origin.starts_with("https") {
        "https"
    } else {
        "http"
    };
    let here = format!(
        "{scheme}://{host}{}",
        req.uri()
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
    );
    // Arriving from another site, the browser holds back DevHub's SameSite=Strict cookie
    // (the one of the IP and of the subdomains): a signed-in profile would see the private
    // page. The page reloads itself once, from this site, and the cookie comes along.
    let fetch = |k: &str| {
        req.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    if req.method() == axum::http::Method::GET
        && fetch("sec-fetch-site") == "cross-site"
        && fetch("sec-fetch-dest") == "document"
    {
        let page = maud::html! {
            (maud::DOCTYPE)
            html { head { meta charset="utf-8"; meta name="robots" content="noindex"; meta http-equiv="refresh" content={"0;url=" (here)}; title { "DevHub" } } body {} }
        };
        return (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], page).into_response();
    }
    // Custom domains don't share the dashboard cookie: go through the session handoff.
    let entry = if on_ip || sub.is_some() {
        "login"
    } else {
        "auth/handoff"
    };
    let login =
        url::Url::parse_with_params(&format!("{}/{entry}", st.cfg.origin), [("next", here)])
            .map(|u| u.to_string())
            .unwrap_or_else(|_| format!("{}/login", st.cfg.origin));
    (
        StatusCode::UNAUTHORIZED,
        crate::web::auth::private_project(
            name,
            &login,
            &st.cfg.origin,
            base_host(st),
            auth::password_mode(st),
        ),
    )
        .into_response()
}

/// Caddy on-demand TLS: only issue certificates for subdomains that map to a project.
/// Only Caddy itself asks: a request that came through Caddy (from the Internet, with
/// `X-Forwarded-For`) learns nothing of the projects' addresses.
pub async fn caddy_ask(
    State(st): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> StatusCode {
    if headers.contains_key("x-forwarded-for") {
        return StatusCode::NOT_FOUND;
    }
    let d = q.get("domain").map(String::as_str).unwrap_or("");
    if d == base_host(&st) || resolve(&st, d).is_some() || resolve_custom(&st, d).is_some() {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn addresses_of_an_ip_and_its_port() {
        let one = |s: &str| {
            std::iter::once(s.parse::<std::net::IpAddr>().unwrap())
                .collect::<std::collections::HashSet<_>>()
        };
        assert_eq!(super::addresses("203.0.113.7").await, one("203.0.113.7"));
        assert_eq!(
            super::addresses("203.0.113.7:8443").await,
            one("203.0.113.7")
        );
        assert_eq!(super::addresses("2001:db8::1").await, one("2001:db8::1"));
        assert_eq!(
            super::addresses("[2001:db8::1]:443").await,
            one("2001:db8::1")
        );
        assert!(super::addresses("nothing.invalid").await.is_empty());
    }

    fn cache(ty: &str, cc: Option<&str>) -> Option<String> {
        let mut r = axum::response::Response::new(axum::body::Body::empty());
        r.headers_mut()
            .insert(super::header::CONTENT_TYPE, ty.parse().unwrap());
        if let Some(c) = cc {
            r.headers_mut()
                .insert(super::header::CACHE_CONTROL, c.parse().unwrap());
        }
        super::keep_private(&mut r);
        r.headers()
            .get(super::header::CACHE_CONTROL)
            .map(|v| v.to_str().unwrap().to_string())
    }

    #[test]
    fn private_projects_are_never_shown_from_cache() {
        assert_eq!(
            cache("text/html", None).as_deref(),
            Some("private, no-cache")
        );
        assert_eq!(
            cache("text/html; charset=utf-8", Some("public, max-age=3600")).as_deref(),
            Some("private, no-cache")
        );
        assert_eq!(
            cache("image/png", None).as_deref(),
            Some("private, no-cache")
        );
        assert_eq!(
            cache("text/css", Some("public, max-age=31536000, immutable")).as_deref(),
            Some("private, max-age=31536000, immutable")
        );
        assert_eq!(
            cache("text/css", Some("no-store")).as_deref(),
            Some("no-store")
        );
    }

    use super::strip_session_cookie;
    use axum::http::{header, HeaderMap, HeaderValue};

    #[test]
    fn a_project_cannot_set_the_session_cookie() {
        let mut h = HeaderMap::new();
        h.append(
            header::SET_COOKIE,
            HeaderValue::from_static("devhub_session=x; Domain=example.com; Path=/"),
        );
        h.append(
            header::SET_COOKIE,
            HeaderValue::from_static("theme=dark; Path=/"),
        );
        h.append(
            header::SET_COOKIE,
            HeaderValue::from_static(" devhub_session =y"),
        );
        super::drop_session_cookies(&mut h);
        let left: Vec<_> = h
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect();
        assert_eq!(left, ["theme=dark; Path=/"]);
    }

    #[test]
    fn keeps_a_nested_devhub_session() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("devhub_session=outer; theme=dark; devhub_session=inner"),
        );
        strip_session_cookie(&mut h, &|v| v == "outer");
        assert_eq!(
            h.get(header::COOKIE).unwrap(),
            "theme=dark; devhub_session=inner"
        );
        strip_session_cookie(&mut h, &|_| true);
        assert_eq!(h.get(header::COOKIE).unwrap(), "theme=dark");
    }
}
