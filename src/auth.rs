//! Passkey-only authentication (WebAuthn), one or more profiles.
//! The very first passkey (the owner's) requires the installation code printed in the logs at
//! startup; other profiles get theirs through an invitation link.

use crate::{db, random_token, AppError, AppState};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::Deserialize;
use serde_json::{json, Value};
use webauthn_rs::prelude::*;

pub const COOKIE: &str = "devhub_session";
const SESSION_TTL: i64 = 7 * 24 * 3600;
/// WebAuthn user handle of profile `id` (the owner's, id 1, is the one used before profiles existed).
fn user_id(profile: i64) -> Uuid {
    Uuid::from_u128(0x6465_7668_7562_0000_0000_0000_0000_0000 + profile as u128)
}

/// Letters and digits that can't be confused with each other (no I, L, O, 0, 1).
const CODE_CHARS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// Wrong installation codes before a new one replaces it (printed in the logs again).
const CODE_TRIES: u32 = 20;
static CODE_FAILS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Setting that keeps the installation code across restarts until the owner exists.
pub const SETUP_CODE: &str = "setup_code";

/// The owner exists: the installation code is spent.
fn clear_setup(st: &AppState) {
    *st.setup_token.lock().unwrap() = None;
    let _ = db::set_setting(&st.db.lock().unwrap(), SETUP_CODE, None);
}

/// "7KQ2-XF9M": the installation code, short enough to type from a terminal.
pub fn new_setup_code() -> String {
    use rand::RngExt;
    let mut r = rand::rng();
    let c: String = (0..8)
        .map(|_| CODE_CHARS[r.random_range(0..CODE_CHARS.len())] as char)
        .collect();
    format!("{}-{}", &c[..4], &c[4..])
}

const LOGO: &str = r#"
        ____            __  __      __
       / __ \___ _   __/ / / /_  __/ /_
      / / / / _ \ | / / /_/ / / / / __ \
     / /_/ /  __/ |/ / __  / /_/ / /_/ /
    /_____/\___/|___/_/ /_/\__,_/_.___/
"#;

/// What the logs show while DevHub waits for its owner: the logo, a framed code that is
/// hard to miss, and one plain line for `grep CODE` (and install.sh).
pub fn setup_banner(code: &str, origin: &str, intro: &str) -> String {
    let spaced = code.chars().map(String::from).collect::<Vec<_>>().join(" ");
    let rows = [
        String::new(),
        format!("Code d'installation    {spaced}"),
        String::new(),
        format!("Ouvre    {origin}/setup"),
        "et tape ce code pour créer ton compte.".to_string(),
        String::new(),
    ];
    let inner = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0) + 6;
    let mut out = format!("\n{LOGO}\n    {intro}\n\n");
    out += &format!("    ╭{}╮\n", "─".repeat(inner));
    for r in &rows {
        out += &format!(
            "    │   {r}{}│\n",
            " ".repeat(inner - 3 - r.chars().count())
        );
    }
    out += &format!("    ╰{}╯\n\n", "─".repeat(inner));
    out += &format!("    CODE D'INSTALLATION : {code}   (une seule fois · perdu ? docker logs devhub | grep CODE)\n");
    out
}

fn code_key(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Checks the installation code, ignoring case, spaces and dashes. Too many wrong tries
/// replace it with a new one, printed in the logs.
pub fn setup_code_ok(st: &AppState, typed: &str) -> bool {
    let mut code = st.setup_token.lock().unwrap();
    let Some(c) = code.as_deref() else {
        return false;
    };
    if !typed.is_empty() && code_key(c) == code_key(typed) {
        return true;
    }
    if CODE_FAILS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 >= CODE_TRIES {
        CODE_FAILS.store(0, std::sync::atomic::Ordering::Relaxed);
        let new = new_setup_code();
        println!(
            "{}",
            setup_banner(
                &new,
                &st.cfg.origin,
                "Trop d'essais faux : l'ancien code ne marche plus, voici le nouveau."
            )
        );
        let _ = db::set_setting(&st.db.lock().unwrap(), SETUP_CODE, Some(&new));
        *code = Some(new);
    }
    false
}

pub struct PendingRegistration {
    name: String,
    profile_id: i64,
    invite: Option<String>,
    state: PasskeyRegistration,
}

pub fn is_logged_in(st: &AppState, jar: &CookieJar) -> bool {
    jar.get(COOKIE)
        .map(|c| db::session_valid(&st.db.lock().unwrap(), c.value()))
        .unwrap_or(false)
}

/// How long a sign-in counts as recent: giving the whole server away (Docker access, the
/// assistants' access) or adding a way in (a passkey, the sign-in mode) asks for one, so a
/// stolen or forgotten session alone can't.
pub const RECENT: i64 = 15 * 60;

/// The current session was opened less than `RECENT` ago.
pub fn recent(st: &AppState, jar: &CookieJar) -> bool {
    jar.get(COOKIE)
        .and_then(|c| db::session_created(&st.db.lock().unwrap(), c.value()))
        .is_some_and(|t| db::now() - t < RECENT)
}

/// Where to sign in again before such an action, then come back to `next` (a path of DevHub).
pub fn confirm_url(st: &AppState, next: &str) -> String {
    let next = format!("{}/{}", st.cfg.origin, next.trim_start_matches('/'));
    format!(
        "/login?{}",
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("confirm", "1")
            .append_pair("next", &next)
            .finish()
    )
}

/// Profile behind the current session.
pub fn current_profile(st: &AppState, jar: &CookieJar) -> Option<db::Profile> {
    jar.get(COOKIE)
        .and_then(|c| db::session_profile(&st.db.lock().unwrap(), c.value()))
}

pub fn forbidden(st: &AppState, jar: &CookieJar) -> Response {
    crate::web::Oops::forbidden().response(st, jar)
}

/// Dashboard requests: refuses state-changing requests sent by another site with the
/// session cookie, and adds the security headers. Project pages live on subdomains of
/// the same site, so the SameSite cookie alone doesn't stop one of them from posting a
/// form to the dashboard while its owner is signed in.
pub async fn guard(
    State(st): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    use axum::http::{header, HeaderValue, Method};
    let changes = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let has_session = CookieJar::from_headers(req.headers()).get(COOKIE).is_some();
    if changes && has_session && !same_origin(&st, req.headers()) {
        db::audit(
            &st.db.lock().unwrap(),
            "?",
            "csrf.blocked",
            req.uri().path(),
        );
        return (
            StatusCode::FORBIDDEN,
            "requête refusée : elle ne vient pas de DevHub",
        )
            .into_response();
    }
    // The guide and the address page watch for DevHub answering on its new address.
    let moving = req.uri().path().starts_with("/setup") || req.uri().path().starts_with("/address");
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    // Nothing embeds the dashboard: no clickjacking from a project page.
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(if moving {
            CSP_MOVING
        } else {
            CSP
        }));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    res
}

/// What the dashboard's pages may load: only DevHub itself (scripts, styles, fonts, the
/// terminal), never another site, and forms post only to DevHub (or, through the OAuth
/// consent's redirect, to the assistant). Inline scripts stay allowed: the pages have some.
pub const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self' https: http://localhost:* http://127.0.0.1:*";
/// The same, where the page checks that DevHub answers on its new address (https).
const CSP_MOVING: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self' https:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self' https: http://localhost:* http://127.0.0.1:*";

/// The browser says the request comes from the dashboard itself (Sec-Fetch-Site, or Origin
/// for older browsers). Without either header it isn't a browser's cross-site request.
fn same_origin(st: &AppState, h: &HeaderMap) -> bool {
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok());
    match (get("sec-fetch-site"), get("origin")) {
        (Some(site), _) => matches!(site, "same-origin" | "none"),
        (None, Some(origin)) => origin == st.cfg.origin,
        (None, None) => true,
    }
}

/// Guard for administrator pages and actions.
pub fn require_admin(st: &AppState, jar: &CookieJar) -> Result<db::Profile, Response> {
    match current_profile(st, jar) {
        None => Err(Redirect::to("/login").into_response()),
        Some(p) if p.admin => Ok(p),
        Some(_) => Err(forbidden(st, jar)),
    }
}

/// What a project route needs from the profile.
#[derive(Clone, Copy, PartialEq)]
pub enum Need {
    See,
    Manage,
    Shell,
}

/// Guard for project routes. A project the profile cannot see answers 404, as if it did not exist.
pub fn require_project(
    st: &AppState,
    jar: &CookieJar,
    project: &str,
    need: Need,
) -> Result<db::Profile, Response> {
    let Some(p) = current_profile(st, jar) else {
        return Err(Redirect::to("/login").into_response());
    };
    if !p.sees(project) {
        return Err(crate::web::Oops::project(project).response(st, jar));
    }
    let ok = match need {
        Need::See => true,
        Need::Manage => p.manages(project),
        Need::Shell => p.shell(project),
    };
    // A project with the server's Docker is the whole server: only the owner, who gave it
    // that access, changes it or works in it.
    let host_wide = need != Need::See
        && !p.is_owner()
        && db::get_project(&st.db.lock().unwrap(), project)
            .ok()
            .flatten()
            .is_some_and(|x| x.docker_access);
    if ok && !host_wide {
        Ok(p)
    } else {
        Err(forbidden(st, jar))
    }
}

/// Passkey (id, name) behind the current session.
pub fn current_passkey(st: &AppState, jar: &CookieJar) -> Option<(i64, String)> {
    jar.get(COOKIE)
        .and_then(|c| db::session_passkey(&st.db.lock().unwrap(), c.value()))
}

/// Client IP with the last two IPv4 octets hidden ("90.12.x.x"), from Caddy's X-Forwarded-For.
pub fn masked_ip(h: &HeaderMap) -> String {
    let ip = h
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .unwrap_or("");
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() == 4 {
        format!("{}.{}.x.x", parts[0], parts[1])
    } else if ip.contains(':') {
        format!("{}:…", ip.split(':').take(2).collect::<Vec<_>>().join(":"))
    } else {
        "ip inconnue".into()
    }
}

/// The client's address as Caddy saw it (first X-Forwarded-For entry).
pub fn client_ip(h: &HeaderMap) -> String {
    h.get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// Setting: "password" = sign in with a password even with a domain name. Passkeys
/// already registered keep working, as a backup.
pub const LOGIN_MODE: &str = "login_mode";

/// Sign-in by password: always without a domain name, or when an administrator chose it.
pub fn password_mode_in(c: &rusqlite::Connection, ip_mode: bool) -> bool {
    ip_mode || db::setting(c, LOGIN_MODE).as_deref() == Some("password")
}

pub fn password_mode(st: &AppState) -> bool {
    password_mode_in(&st.db.lock().unwrap(), st.cfg.ip_mode)
}

/// The owner can sign in: a passkey (with a domain name) or a password (when sign-in goes
/// through it). Until then DevHub is in first-setup mode (installation code in the logs).
pub fn owner_ready(c: &rusqlite::Connection, ip_mode: bool) -> bool {
    let passkey = !ip_mode
        && db::passkey_rows(c)
            .iter()
            .any(|k| k.profile_id == db::OWNER);
    passkey || (password_mode_in(c, ip_mode) && db::password_updated(c, db::OWNER).is_some())
}

fn owner_can_sign_in(st: &AppState) -> bool {
    owner_ready(&st.db.lock().unwrap(), st.cfg.ip_mode)
}

/// Mon profil, administrators: sign in with a password instead of a passkey, or back. Each
/// way needs what it signs in with first, so nobody locks themselves out.
pub async fn login_mode_set(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<std::collections::HashMap<String, String>>,
) -> Result<Response, Response> {
    let me = require_admin(&st, &jar)?;
    let back = |kind: &str, msg: &str| {
        Redirect::to(&crate::with_param("/security#login-mode", kind, msg)).into_response()
    };
    if st.cfg.ip_mode {
        return Ok(back(
            "err",
            "sans nom de domaine, la connexion se fait toujours par mot de passe",
        ));
    }
    if !recent(&st, &jar) {
        return Ok(Redirect::to(&confirm_url(&st, "/security#login-mode")).into_response());
    }
    let password = f.get("mode").map(String::as_str) == Some("password");
    let c = st.db.lock().unwrap();
    if password && db::password_updated(&c, me.id).is_none() {
        return Ok(back(
            "err",
            "choisis d'abord ton mot de passe, juste en dessous",
        ));
    }
    if !password && !db::passkey_rows(&c).iter().any(|k| k.profile_id == me.id) {
        return Ok(back("err", "ajoute d'abord un passkey sur cet appareil"));
    }
    db::set_setting(&c, LOGIN_MODE, password.then_some("password"))
        .map_err(|e| AppError(e).into_response())?;
    db::audit(
        &c,
        &me.actor(),
        "login.mode",
        if password { "mot de passe" } else { "passkey" },
    );
    Ok(back(
        "ok",
        if password {
            "Connexion par mot de passe activée. Tes passkeys restent utilisables en secours."
        } else {
            "Connexion par passkey rétablie."
        },
    ))
}

const NO_PASSKEYS: &str = "pas de passkey sans nom de domaine : connecte-toi avec le mot de passe";

// ---------- Passwords (servers without a domain name, or by choice) ----------

fn hash_blocking(password: String) -> impl std::future::Future<Output = anyhow::Result<String>> {
    async move { tokio::task::spawn_blocking(move || crate::password::hash(&password)).await? }
}

#[derive(Deserialize)]
pub struct PasswordLogin {
    password: String,
}

/// Sign-in by password: tries the profiles that have one (usually just the owner).
pub async fn password_login(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(b): Json<PasswordLogin>,
) -> Result<Response, AppError> {
    if !password_mode(&st) {
        return Ok((
            StatusCode::NOT_FOUND,
            "connexion par mot de passe désactivée : utilise ton passkey",
        )
            .into_response());
    }
    let (ip, shown) = (client_ip(&headers), masked_ip(&headers));
    let now = db::now();
    let wait = crate::password::wait_for(&ip, now);
    if wait > 0 {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            format!("trop d'essais : réessaie dans {} min", wait / 60 + 1),
        )
            .into_response());
    }
    let stored = db::passwords(&st.db.lock().unwrap());
    let typed = b.password;
    let _turn = crate::password::CHECKS.acquire().await?;
    let found = tokio::task::spawn_blocking(move || {
        stored
            .into_iter()
            .find(|(_, h)| crate::password::verify(&typed, h))
            .map(|(id, _)| id)
    })
    .await?;
    let Some(profile_id) = found else {
        crate::password::failed(&ip, now);
        db::audit(
            &st.db.lock().unwrap(),
            "?",
            "login.fail",
            &format!("mot de passe · {shown}"),
        );
        return Ok((StatusCode::UNAUTHORIZED, "mot de passe incorrect").into_response());
    };
    crate::password::succeeded(&ip);
    {
        let c = st.db.lock().unwrap();
        let who = db::profile(&c, profile_id)
            .map(|p| p.actor())
            .unwrap_or_else(|| "?".into());
        db::audit(&c, &who, "login.ok", &format!("mot de passe · {shown}"));
    }
    Ok((
        new_session(&st, jar, None, Some(profile_id))?,
        Json(json!({"ok": true})),
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct PasswordSetup {
    code: String,
    name: String,
    password: String,
}

/// First setup without a domain: the installation code, then the owner's name and password.
pub async fn password_setup(
    State(st): State<AppState>,
    jar: CookieJar,
    Json(b): Json<PasswordSetup>,
) -> Result<Response, AppError> {
    if !st.cfg.ip_mode || st.setup_token.lock().unwrap().is_none() {
        return Ok((StatusCode::CONFLICT, "déjà installé").into_response());
    }
    if let Err(e) = crate::password::check_new(&b.password) {
        return Ok((StatusCode::BAD_REQUEST, e).into_response());
    }
    if !setup_code_ok(&st, &b.code) {
        return Ok((StatusCode::FORBIDDEN, "code d'installation invalide").into_response());
    }
    let hash = hash_blocking(b.password).await?;
    {
        let c = st.db.lock().unwrap();
        if let Some(mut p) = db::profile(&c, db::OWNER) {
            let name: String = b.name.trim().chars().take(40).collect();
            if !name.is_empty() {
                p.name = name;
                db::save_profile(&c, &p)?;
            }
        }
        db::set_password(&c, db::OWNER, &hash)?;
        db::audit(&c, "owner", "password.set", "installation");
    }
    clear_setup(&st);
    Ok((
        new_session(&st, jar, None, Some(db::OWNER))?,
        Json(json!({"ok": true})),
    )
        .into_response())
}

/// Mon profil: a new password (the current one first, if there is one). Other password
/// sessions of the profile are signed out.
pub async fn password_change(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<std::collections::HashMap<String, String>>,
) -> Result<Response, Response> {
    let Some(me) = current_profile(&st, &jar) else {
        return Err(Redirect::to("/login").into_response());
    };
    let back = |kind: &str, msg: &str| {
        Redirect::to(&crate::with_param("/security#password", kind, msg)).into_response()
    };
    let get = |k: &str| f.get(k).cloned().unwrap_or_default();
    let (current, new) = (get("current"), get("new"));
    if let Err(e) = crate::password::check_new(&new) {
        return Ok(back("err", &e));
    }
    if new != get("confirm") {
        return Ok(back(
            "err",
            "les deux nouveaux mots de passe ne sont pas identiques",
        ));
    }
    let stored = db::passwords(&st.db.lock().unwrap())
        .into_iter()
        .find(|(id, _)| *id == me.id)
        .map(|(_, h)| h);
    if let Some(h) = stored {
        let ok = tokio::task::spawn_blocking(move || crate::password::verify(&current, &h))
            .await
            .unwrap_or(false);
        if !ok {
            return Ok(back("err", "mot de passe actuel incorrect"));
        }
    }
    let hash = hash_blocking(new)
        .await
        .map_err(|e| AppError(e).into_response())?;
    let c = st.db.lock().unwrap();
    db::set_password(&c, me.id, &hash).map_err(|e| AppError(e).into_response())?;
    if let Some(token) = jar.get(COOKIE) {
        let _ = db::drop_password_sessions(&c, me.id, token.value());
    }
    db::audit(&c, &me.actor(), "password.set", "");
    Ok(back(
        "ok",
        "Mot de passe changé. Les autres appareils connectés par mot de passe sont déconnectés.",
    ))
}

fn stored_passkeys(st: &AppState) -> anyhow::Result<Vec<(i64, Passkey)>> {
    let c = st.db.lock().unwrap();
    Ok(db::passkeys(&c)?
        .into_iter()
        .filter_map(|(id, _, data)| serde_json::from_str(&data).ok().map(|pk| (id, pk)))
        .collect())
}

#[derive(Deserialize)]
pub struct RegStart {
    name: String,
    setup_token: Option<String>,
    invite: Option<String>,
}

/// Who the new passkey is for: the owner on first setup, the invited profile, or the signed-in one.
pub async fn register_start(
    State(st): State<AppState>,
    jar: CookieJar,
    Json(b): Json<RegStart>,
) -> Result<Response, AppError> {
    if st.cfg.ip_mode {
        return Ok((StatusCode::BAD_REQUEST, NO_PASSKEYS).into_response());
    }
    let existing = stored_passkeys(&st)?;
    let (profile_id, invite) = if let Some(t) = b.invite.filter(|t| !t.is_empty()) {
        match db::invite_profile(&st.db.lock().unwrap(), &t) {
            Some((pid, _)) => (pid, Some(t)),
            None => {
                return Ok(
                    (StatusCode::FORBIDDEN, "invitation expirée ou déjà utilisée").into_response(),
                )
            }
        }
    } else if !owner_can_sign_in(&st) {
        if !setup_code_ok(&st, b.setup_token.as_deref().unwrap_or("")) {
            return Ok((StatusCode::FORBIDDEN, "code d'installation invalide").into_response());
        }
        (db::OWNER, None)
    } else if let Some(p) = current_profile(&st, &jar) {
        if !recent(&st, &jar) {
            return Ok((StatusCode::FORBIDDEN, "reconnecte-toi d'abord : ajouter un passkey demande une connexion de moins de 15 minutes").into_response());
        }
        (p.id, None)
    } else {
        return Ok((StatusCode::UNAUTHORIZED, "connecte-toi d'abord").into_response());
    };
    let profile = db::profile(&st.db.lock().unwrap(), profile_id)
        .ok_or_else(|| anyhow::anyhow!("profil introuvable"))?;
    let exclude: Vec<CredentialID> = existing.iter().map(|(_, p)| p.cred_id().clone()).collect();
    let (opts, state) = st.webauthn.start_passkey_registration(
        user_id(profile_id),
        &profile.name,
        &format!("DevHub · {}", profile.name),
        Some(exclude),
    )?;
    let id = random_token(16);
    if !remember(
        &mut st.reg_states.lock().unwrap(),
        id.clone(),
        PendingRegistration {
            name: b.name,
            profile_id,
            invite,
            state,
        },
    ) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, BUSY).into_response());
    }
    Ok(Json(json!({ "id": id, "options": opts })).into_response())
}

#[derive(Deserialize)]
pub struct Finish {
    id: String,
    credential: Value,
}

pub async fn register_finish(
    State(st): State<AppState>,
    jar: CookieJar,
    Json(b): Json<Finish>,
) -> Result<Response, AppError> {
    let Some((
        _,
        PendingRegistration {
            name,
            profile_id,
            invite,
            state,
        },
    )) = st.reg_states.lock().unwrap().remove(&b.id)
    else {
        return Ok((StatusCode::BAD_REQUEST, "cérémonie inconnue").into_response());
    };
    let cred: RegisterPublicKeyCredential = serde_json::from_value(b.credential)?;
    let pk = st.webauthn.finish_passkey_registration(&cred, &state)?;
    let first = profile_id == db::OWNER && !owner_can_sign_in(&st);
    let id = {
        let c = st.db.lock().unwrap();
        if let Some(t) = &invite {
            // Single use: checked again in case it expired or was revoked during the ceremony.
            if db::invite_profile(&c, t).is_none() {
                return Ok(
                    (StatusCode::FORBIDDEN, "invitation expirée ou révoquée").into_response()
                );
            }
            db::delete_invite(&c, t);
        }
        let id = db::add_passkey(&c, &name, &serde_json::to_string(&pk)?, profile_id)?;
        let who = db::profile(&c, profile_id)
            .map(|p| p.actor())
            .unwrap_or_else(|| "owner".into());
        db::audit(&c, &who, "passkey.add", &name);
        id
    };
    if first {
        clear_setup(&st);
    }
    // First registration and invitations log you straight in.
    if first || invite.is_some() {
        db::passkey_used(&st.db.lock().unwrap(), id);
        Ok((
            new_session(&st, jar, Some(id), None)?,
            Json(json!({"ok": true, "name": name})),
        )
            .into_response())
    } else {
        Ok(Json(json!({"ok": true, "name": name})).into_response())
    }
}

/// A WebAuthn ceremony lasts a few minutes at most; anyone may start one without signing
/// in, so they are kept for 5 minutes and at most 1000 at a time.
const CEREMONY_TTL: i64 = 300;
const CEREMONIES: usize = 1000;
const BUSY: &str = "trop de connexions en cours : réessaie dans quelques minutes";

/// Keeps a ceremony's state; false when too many are under way.
pub fn remember<T>(
    map: &mut std::collections::HashMap<String, (i64, T)>,
    id: String,
    state: T,
) -> bool {
    let now = db::now();
    map.retain(|_, (since, _)| now - *since < CEREMONY_TTL);
    if map.len() >= CEREMONIES {
        return false;
    }
    map.insert(id, (now, state));
    true
}

pub async fn login_start(State(st): State<AppState>) -> Result<Response, AppError> {
    if st.cfg.ip_mode {
        return Ok((StatusCode::BAD_REQUEST, NO_PASSKEYS).into_response());
    }
    let pks: Vec<Passkey> = stored_passkeys(&st)?.into_iter().map(|(_, p)| p).collect();
    if pks.is_empty() {
        return Ok((StatusCode::CONFLICT, "aucun passkey enregistré").into_response());
    }
    let (opts, state) = st.webauthn.start_passkey_authentication(&pks)?;
    let id = random_token(16);
    if !remember(&mut st.auth_states.lock().unwrap(), id.clone(), state) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, BUSY).into_response());
    }
    Ok(Json(json!({ "id": id, "options": opts })).into_response())
}

pub async fn login_finish(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(b): Json<Finish>,
) -> Result<Response, AppError> {
    let ip = masked_ip(&headers);
    let Some((_, state)) = st.auth_states.lock().unwrap().remove(&b.id) else {
        return Ok((StatusCode::BAD_REQUEST, "cérémonie inconnue").into_response());
    };
    let cred: PublicKeyCredential = serde_json::from_value(b.credential)?;
    let res = match st.webauthn.finish_passkey_authentication(&cred, &state) {
        Ok(r) => r,
        Err(e) => {
            db::audit(
                &st.db.lock().unwrap(),
                "?",
                "login.fail",
                &format!("{e} · {ip}"),
            );
            return Ok((StatusCode::UNAUTHORIZED, "échec").into_response());
        }
    };
    // Persist updated signature counter / backup state, and remember which passkey was used.
    let mut used = None;
    for (id, mut pk) in stored_passkeys(&st)? {
        if pk.cred_id() == res.cred_id() {
            used = Some((
                id,
                db::passkeys(&st.db.lock().unwrap())?
                    .into_iter()
                    .find(|k| k.0 == id)
                    .map(|k| k.1)
                    .unwrap_or_default(),
            ));
        }
        if pk.update_credential(&res) == Some(true) {
            db::update_passkey(&st.db.lock().unwrap(), id, &serde_json::to_string(&pk)?)?;
        }
    }
    {
        let c = st.db.lock().unwrap();
        if let Some((id, _)) = &used {
            db::passkey_used(&c, *id);
        }
        let device = used.as_ref().map(|u| u.1.as_str()).unwrap_or("?");
        let who = used
            .as_ref()
            .and_then(|u| db::passkey_rows(&c).into_iter().find(|k| k.id == u.0))
            .and_then(|k| db::profile(&c, k.profile_id))
            .map(|p| p.actor())
            .unwrap_or_else(|| "owner".into());
        db::audit(&c, &who, "login.ok", &format!("{device} · {ip}"));
    }
    // The passkey was deleted during the ceremony: no session (it would have no profile).
    let Some((id, _)) = used else {
        return Ok((StatusCode::UNAUTHORIZED, "passkey supprimé").into_response());
    };
    Ok((
        new_session(&st, jar, Some(id), None)?,
        Json(json!({"ok": true})),
    )
        .into_response())
}

fn new_session(
    st: &AppState,
    jar: CookieJar,
    passkey_id: Option<i64>,
    profile_id: Option<i64>,
) -> anyhow::Result<CookieJar> {
    let token = random_token(32);
    db::create_session(
        &st.db.lock().unwrap(),
        &token,
        SESSION_TTL,
        passkey_id,
        profile_id,
    )?;
    let c = Cookie::build((COOKIE, token))
        .http_only(true)
        .secure(st.cfg.origin.starts_with("https"))
        .same_site(SameSite::Strict)
        .path("/")
        .max_age(time_dur(SESSION_TTL));
    // Share the cookie with project subdomains (the proxy strips it before forwarding).
    // Not possible on bare "localhost", so private projects need a real domain. With an IP
    // address the cookie stays on it, and reaches the projects on its other ports.
    let c = if !st.cfg.ip_mode && st.cfg.domain.contains('.') {
        c.domain(st.cfg.domain.clone())
    } else {
        c
    };
    Ok(jar.add(c.build()))
}

fn time_dur(secs: i64) -> cookie::time::Duration {
    cookie::time::Duration::seconds(secs)
}

pub async fn logout(State(st): State<AppState>, jar: CookieJar) -> impl IntoResponse {
    if let Some(c) = jar.get(COOKIE) {
        db::delete_session(&st.db.lock().unwrap(), c.value());
    }
    let mut c = Cookie::from(COOKIE);
    c.set_path("/");
    if !st.cfg.ip_mode && st.cfg.domain.contains('.') {
        c.set_domain(st.cfg.domain.clone());
    }
    (jar.remove(c), Redirect::to("/login"))
}

#[cfg(test)]
mod tests {
    use super::{code_key, new_setup_code, CODE_CHARS};

    #[test]
    fn installation_code() {
        let c = new_setup_code();
        assert_eq!(c.len(), 9);
        assert_eq!(&c[4..5], "-");
        assert!(c
            .chars()
            .filter(|&x| x != '-')
            .all(|x| CODE_CHARS.contains(&(x as u8))));
        assert_eq!(code_key("7kq2 xf9m"), code_key("7KQ2-XF9M"));
        assert_ne!(code_key("7KQ2-XF9N"), code_key("7KQ2-XF9M"));
    }

    #[test]
    fn owner_ready_by_passkey_or_password() {
        use crate::db;
        let c = db::open(":memory:").unwrap();
        // Nothing yet: first setup, whatever the address.
        assert!(!super::owner_ready(&c, false) && !super::owner_ready(&c, true));
        // A password alone: enough without a domain, not with one until password sign-in is chosen.
        db::set_password(&c, db::OWNER, "h").unwrap();
        assert!(super::owner_ready(&c, true));
        assert!(!super::password_mode_in(&c, false) && !super::owner_ready(&c, false));
        db::set_setting(&c, super::LOGIN_MODE, Some("password")).unwrap();
        assert!(super::password_mode_in(&c, false) && super::owner_ready(&c, false));
        // Back to passkeys: a passkey is needed again.
        db::set_setting(&c, super::LOGIN_MODE, None).unwrap();
        assert!(!super::owner_ready(&c, false));
        db::add_passkey(&c, "Portable", "{}", db::OWNER).unwrap();
        assert!(super::owner_ready(&c, false));
        // Without a domain a passkey doesn't count, the password does.
        c.execute("DELETE FROM passwords", []).unwrap();
        assert!(!super::owner_ready(&c, true));
    }

    #[test]
    fn ceremonies_are_bounded() {
        let mut m = std::collections::HashMap::new();
        for i in 0..super::CEREMONIES {
            assert!(super::remember(&mut m, i.to_string(), ()));
        }
        assert!(!super::remember(&mut m, "one more".into(), ()));
        // Old ones go: room again.
        m.values_mut()
            .for_each(|(since, _)| *since -= super::CEREMONY_TTL);
        assert!(super::remember(&mut m, "later".into(), ()) && m.len() == 1);
    }

    #[test]
    fn banner() {
        let b = super::setup_banner("7KQ2-XF9M", "https://dev.example.com", "Bienvenue !");
        // install.sh and the guide's hint read this line.
        assert!(b.lines().any(|l| l
            .trim_start()
            .starts_with("CODE D'INSTALLATION : 7KQ2-XF9M ")));
        assert!(b.contains("7 K Q 2 - X F 9 M") && b.contains("https://dev.example.com/setup"));
        // Every line of the frame has the same width.
        let widths: Vec<usize> = b
            .lines()
            .filter(|l| l.trim_start().starts_with(['╭', '│', '╰']))
            .map(|l| l.chars().count())
            .collect();
        assert!(widths.len() > 2 && widths.iter().all(|w| *w == widths[0]));
    }

    /// Passkeys are stored as JSON (`passkeys` table): one saved by an older webauthn-rs
    /// (credential id in base64url, test vector of webauthn-rs) must still load after an upgrade.
    #[test]
    fn stored_passkey_still_loads() {
        let cred = r#"{"cred_id":"uZcVDBVS68E_MtAgeQpElJxldF_6cY9sSvbWqx_qRh8wiu42lyRBRmh5yFeD_r9k130dMbFHBHI9RTFgdJQIzQ","cred":{"type_":"ES256","key":{"EC_EC2":{"curve":"SECP256R1","x":[194,126,127,109,252,23,131,21,252,6,223,99,44,254,140,27,230,17,94,5,133,28,104,41,144,69,171,149,161,26,200,243],"y":[143,123,183,156,24,178,21,248,117,159,162,69,171,52,188,252,26,59,6,47,103,92,19,58,117,103,249,0,219,8,95,196]}}},"counter":2,"user_verified":false,"backup_eligible":false,"backup_state":false,"registration_policy":"preferred","extensions":{"cred_protect":"NotRequested","hmac_create_secret":"NotRequested"},"attestation":{"data":{"Basic":["MIICvTCCAaWgAwIBAgIEK_F8eDANBgkqhkiG9w0BAQsFADAuMSwwKgYDVQQDEyNZdWJpY28gVTJGIFJvb3QgQ0EgU2VyaWFsIDQ1NzIwMDYzMTAgFw0xNDA4MDEwMDAwMDBaGA8yMDUwMDkwNDAwMDAwMFowbjELMAkGA1UEBhMCU0UxEjAQBgNVBAoMCVl1YmljbyBBQjEiMCAGA1UECwwZQXV0aGVudGljYXRvciBBdHRlc3RhdGlvbjEnMCUGA1UEAwweWXViaWNvIFUyRiBFRSBTZXJpYWwgNzM3MjQ2MzI4MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEdMLHhCPIcS6bSPJZWGb8cECuTN8H13fVha8Ek5nt-pI8vrSflxb59Vp4bDQlH8jzXj3oW1ZwUDjHC6EnGWB5i6NsMGowIgYJKwYBBAGCxAoCBBUxLjMuNi4xLjQuMS40MTQ4Mi4xLjcwEwYLKwYBBAGC5RwCAQEEBAMCAiQwIQYLKwYBBAGC5RwBAQQEEgQQxe9V_62aS5-1gK3rr-Am0DAMBgNVHRMBAf8EAjAAMA0GCSqGSIb3DQEBCwUAA4IBAQCLbpN2nXhNbunZANJxAn_Cd-S4JuZsObnUiLnLLS0FPWa01TY8F7oJ8bE-aFa4kTe6NQQfi8-yiZrQ8N-JL4f7gNdQPSrH-r3iFd4SvroDe1jaJO4J9LeiFjmRdcVa-5cqNF4G1fPCofvw9W4lKnObuPakr0x_icdVq1MXhYdUtQk6Zr5mBnc4FhN9qi7DXqLHD5G7ZFUmGwfIcD2-0m1f1mwQS8yRD5-_aDCf3vutwddoi3crtivzyromwbKklR4qHunJ75LGZLZA8pJ_mXnUQ6TTsgRqPvPXgQPbSyGMf2z_DIPbQqCD_Bmc4dj9o6LozheBdDtcZCAjSPTAd_ui"]},"metadata":"None"},"attestation_format":"Packed"}"#;
        let pk: webauthn_rs::prelude::Passkey =
            serde_json::from_str(&format!("{{\"cred\":{cred}}}")).unwrap();
        assert_eq!(pk.cred_id().len(), 64);
    }
}
