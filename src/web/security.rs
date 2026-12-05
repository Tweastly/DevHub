//! "Mon profil": the signed-in profile's passkeys and password, its last sign-ins, and
//! (administrators) whether DevHub signs in by passkey or by password.

use super::*;
use axum::extract::{Query, State};

fn device_icon(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if [
        "iphone",
        "android",
        "phone",
        "pixel",
        "galaxy",
        "mobile",
        "téléphone",
    ]
    .iter()
    .any(|w| n.contains(w))
    {
        "phone"
    } else {
        "laptop"
    }
}

/// "GitHub": the account DevHub uses for private images, repositories and its updates.
fn github_card(st: &AppState) -> Markup {
    let c = crate::github::cred();
    let uses = [
        (
            "layers",
            "Images privées",
            "téléchargement des images ghcr.io",
        ),
        (
            "git",
            "Dépôts privés",
            "clonés dans /workspace à la création",
        ),
        ("refresh", "Mises à jour", "DevHub lit son propre dépôt"),
        ("search", "Tes dépôts", "proposés dans « Nouveau projet »"),
    ];
    html! {
        div.card #github {
            div.card-h {
                h3 { "GitHub" }
                span.sub { @if c.is_some() { "connecté" } @else { "pour que DevHub accède à tes dépôts et images privés" } }
            }
            div.card-b {
                @if let Some(c) = &c {
                    div.gh-acc {
                        span.avatar.lg { (icon("git")) }
                        div.t {
                            b { "@" (c.login) }
                            div.dim.mono style="font-size:12px;margin-top:2px" {
                                @if c.scopes.is_empty() { "jeton fine-grained" } @else { "accès : " (c.scopes) }
                            }
                        }
                        form.inline method="post" action="/github/disconnect" data-confirm="Déconnecter GitHub ?" data-confirm-body="DevHub ne pourra plus télécharger tes images privées ni cloner tes dépôts privés. Les projets déjà créés continuent de tourner." data-tone="warn" data-confirm-ok="Déconnecter" {
                            button.btn.sm { "Déconnecter" }
                        }
                    }
                    @if !c.can_read_packages() {
                        div style="margin-top:14px" { (alert("warn", html! { "Ce jeton n'a pas la permission " code { "read:packages" } " : les images ghcr.io privées ne pourront pas être téléchargées." })) }
                    }
                }
                div.gh-uses {
                    @for (ic, t, d) in uses {
                        div { span.ic { (icon_c(ic, "sm")) } b { (t) } span.dim { (d) } }
                    }
                }
                @if c.is_none() {
                    @if crate::github::oauth_ready() {
                        a.btn.primary href="/github/connect" data-reload { (icon("git")) "Se connecter avec GitHub" }
                        p.help { "GitHub te demande d'autoriser DevHub (accès " code { "repo" } " et " code { "read:packages" } "), puis te ramène ici." }
                    }
                    details.gh-token open[!crate::github::oauth_ready()] {
                        summary { @if crate::github::oauth_ready() { "Ou colle un jeton d'accès" } @else { "Coller un jeton d'accès" } }
                        form method="post" action="/github/token" {
                            div.row style="flex-wrap:nowrap;margin-top:10px" {
                                input.mono-input name="token" type="password" autocomplete="off" spellcheck="false" placeholder="ghp_…" aria-label="Jeton GitHub" style="flex:1";
                                button.btn.primary { "Connecter" }
                            }
                        }
                        p.help {
                            a.link href="https://github.com/settings/tokens/new?scopes=repo,read:packages&description=DevHub" target="_blank" rel="noopener" { "Créer un jeton (classic) ↗" }
                            " avec " code { "repo" } " et " code { "read:packages" } ". Les jetons fine-grained marchent pour les dépôts, pas pour les images ghcr.io."
                        }
                        @if !crate::github::oauth_ready() {
                            p.help {
                                "Pour un bouton « Se connecter avec GitHub » : crée une OAuth App sur GitHub (Settings → Developer settings) avec l'URL de retour "
                                code { (crate::github::callback_url(st)) }
                                ", puis relance l'installateur sur le serveur avec " code { "--env DEVHUB_GITHUB_CLIENT_ID=… --env DEVHUB_GITHUB_CLIENT_SECRET=…" } "."
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The profile's password: the first one, or a new one (the current one first).
fn password_card(st: &AppState, me: &db::Profile) -> Markup {
    let updated = db::password_updated(&st.db.lock().unwrap(), me.id);
    html! {
        div.card #password {
            div.card-h { h3 { "Mot de passe" } @if let Some(t) = updated { span.sub { "changé " (ago(t)) } } }
            form.card-b method="post" action="/auth/password/change" {
                @if updated.is_some() {
                    label.field { span.lbl { "Mot de passe actuel" } input name="current" type="password" autocomplete="current-password" required; }
                }
                div.grid2 style="margin-top:12px" {
                    label.field { span.lbl { "Nouveau mot de passe" } input name="new" type="password" autocomplete="new-password" required minlength=(crate::password::MIN_LEN); }
                    label.field { span.lbl { "Confirmation" } input name="confirm" type="password" autocomplete="new-password" required; }
                }
                p.help { (crate::password::MIN_LEN) " caractères minimum. Les autres appareils connectés par mot de passe seront déconnectés." }
                button.btn.primary style="margin-top:12px" { "Changer le mot de passe" }
            }
        }
    }
}

/// A profile other than an administrator: the AI assistants it authorized, each one
/// revoked from here (administrators see them all on the "Assistants IA" page).
fn assistants_card(st: &AppState, me: &db::Profile) -> Markup {
    let mine: Vec<db::OAuthConnection> = db::oauth_connections(&st.db.lock().unwrap())
        .into_iter()
        .filter(|k| k.profile_id == me.id)
        .collect();
    html! {
        div.card #assistants style="margin-bottom:24px" {
            div.card-h { h3 { "Mes assistants IA" } span.sub { (mine.len()) } }
            @if mine.is_empty() { div.card-b.muted { "Aucun assistant autorisé avec ce profil." } }
            @for k in &mine {
                div.list-row {
                    div.t {
                        b { (k.client) }
                        div.muted style="font-size:12.5px" { "autorisée " (ago(k.created_at)) " · " @if let Some(t) = k.last_used { "utilisée " (ago(t)) } @else { "pas encore utilisée" } }
                    }
                    form.inline method="post" action={"/ia/connections/" (k.id) "/revoke"} data-confirm={"Révoquer " (k.client) " ?"} data-confirm-body="Cette connexion s'arrête tout de suite. Les autres continuent ; celle-ci pourra être réautorisée." data-tone="neutral" data-confirm-ok="Révoquer" { button.btn.sm { "Révoquer" } }
                }
            }
        }
    }
}

/// Administrators, with a domain name: passkey or password at sign-in. Each way needs what
/// it signs in with first (`auth::login_mode_set`).
fn login_mode_card(password_mode: bool, has_password: bool) -> Markup {
    html! {
        div.card #login-mode style="margin-bottom:24px" {
            div.card-h { h3 { "Mode de connexion" } span.sub { @if password_mode { "mot de passe" } @else { "passkey" } } }
            form.card-b method="post" action="/security/login-mode" {
                @if password_mode {
                    p { "On se connecte à DevHub avec son mot de passe. Les passkeys déjà ajoutés restent utilisables en secours." }
                    input type="hidden" name="mode" value="passkey";
                    button.btn style="margin-top:12px" { (icon("key")) "Revenir au passkey" }
                } @else {
                    p { "On se connecte à DevHub avec un passkey. Tu peux passer au mot de passe à la place : tes passkeys resteront utilisables en secours." }
                    @if !has_password { p.help { "Choisis d'abord ton mot de passe ci-dessous." } }
                    input type="hidden" name="mode" value="password";
                    button.btn.primary style="margin-top:12px" disabled[!has_password] { (icon("lock")) "Passer au mot de passe" }
                }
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
    let (keys, logins) = {
        let c = st.db.lock().unwrap();
        let keys: Vec<db::PasskeyRow> = db::passkey_rows(&c)
            .into_iter()
            .filter(|k| k.profile_id == ctx.profile.id)
            .collect();
        let (rows, _) = db::audit_query(&c, &db::AuditFilter::default(), 300, 0);
        // Failed attempts can't be tied to a profile: administrators see them.
        let me = ctx.profile.actor();
        let logins: Vec<db::AuditRow> = rows
            .into_iter()
            .filter(|r| {
                matches!(
                    r.action.as_str(),
                    "login.ok" | "login.fail" | "passkey.add" | "login"
                )
            })
            .filter(|r| r.actor == me || (r.actor == "?" && ctx.profile.admin))
            .take(5)
            .collect();
        (keys, logins)
    };
    let me = ctx.passkey.as_ref().map(|p| p.0);
    let fresh = crate::auth::recent(&st, &jar);
    let password_mode = crate::auth::password_mode(&st);
    let has_password = db::password_updated(&st.db.lock().unwrap(), ctx.profile.id).is_some();
    // Signing in by password, with one set: the last passkey may go too.
    let only_one = keys.len() <= 1 && !(password_mode && has_password);
    let body = html! {
        div.page-head { div { h1 { "Mon profil" } p.lead { "Profil " b { (ctx.profile.name) } " · " (ctx.profile.role()) ". "
            @if st.cfg.ip_mode { "Sans nom de domaine, on entre avec un mot de passe (les passkeys exigent un domaine)." }
            @else if password_mode { "On entre avec un mot de passe. Les passkeys restent utilisables en secours." }
            @else { "DevHub n'a pas de mot de passe : on entre uniquement avec un passkey. Garde-en au moins deux, sur deux appareils différents." } } } }
        @if let Some(n) = q.get("added") { div.flash { (alert("ok", html! { "Passkey « " (n) " » ajouté. Tu peux maintenant te connecter depuis cet appareil." })) } }
        (flash(&q))
        div style="margin-bottom:24px" { (super::profiles::avatar_card(&ctx.profile, "/security")) }
        @if ctx.profile.admin { div style="margin-bottom:24px" { (github_card(&st)) } }
        @if ctx.profile.admin && !st.cfg.ip_mode { (login_mode_card(password_mode, has_password)) }
        @if !ctx.profile.admin { (assistants_card(&st, &ctx.profile)) }
        div.split {
            @if st.cfg.ip_mode { (password_card(&st, &ctx.profile)) } @else {
            div.stack {
            div.card {
                div.card-h { h3 { "Mes passkeys" } span.sub { (keys.len()) " appareil" @if keys.len() > 1 { "s" } } }
                @for k in &keys {
                    div.list-row {
                        span.avatar { (icon(device_icon(&k.name))) }
                        div.t {
                            div.row.tight {
                                b { (k.name) }
                                @if me == Some(k.id) { span.pill.public { "cet appareil" } }
                                @if k.last_used.is_none() && db::now() - k.created_at < 3600 { span.pill.running { "nouveau" } }
                            }
                            div.muted style="font-size:12.5px" {
                                "Ajouté le " (crate::timefmt::date_short(k.created_at)) " · "
                                @if let Some(t) = k.last_used { "utilisé " (ago(t)) } @else { "jamais utilisé" }
                            }
                            @if only_one && keys.len() == 1 { div.dim style="font-size:12px;margin-top:2px" { "Impossible de retirer ton dernier passkey : tu ne pourrais plus te connecter." } }
                        }
                        form.inline method="post" action={"/security/" (k.id) "/delete"} data-confirm={"Retirer le passkey « " (k.name) " » ?"} data-confirm-body="Cet appareil ne pourra plus se connecter. Garde au moins un autre passkey sous la main." data-tone="danger" data-confirm-ok="Retirer le passkey" {
                            button.btn.sm disabled[only_one] { "Retirer" }
                        }
                    }
                }
                div.card-f {
                    span.lbl style="display:block;font-weight:650;font-size:13px;margin-bottom:8px" { "Ajouter un passkey" }
                    @if fresh {
                        div.row style="flex-wrap:nowrap" {
                            input #pkname value="Nouvel appareil" aria-label="Nom de l'appareil" style="flex:1";
                            button.btn.primary type="button" onclick="register(document.getElementById('pkname').value).then(r=>location.href='/security?added='+encodeURIComponent(r.name||''))" { (icon("key")) "Ajouter" }
                        }
                    } @else {
                        p.help style="margin:0 0 10px" { "Ajouter un passkey demande une connexion récente." }
                        a.btn href=(crate::auth::confirm_url(&st, "/security")) { (icon("key")) "Confirmer que c'est moi" }
                    }
                    p #msg.err-text {}
                }
            }
            (password_card(&st, &ctx.profile))
            }
            }
            div.stack {
                div.card {
                    div.card-h { h3 { "Dernières connexions" } }
                    @if logins.is_empty() { div.card-b.muted { "Aucune connexion enregistrée." } }
                    @for r in &logins {
                        @let ok = r.action != "login.fail";
                        div.list-row {
                            span class={"dot " (if ok { "running" } else { "exited" })} {}
                            div.t {
                                div { @if ok { (r.detail.split(" · ").next().filter(|s| !s.is_empty() && *s != "?").unwrap_or("Connexion")) } @else { "Tentative refusée" } }
                                div.mono.dim style="font-size:12px" { (r.action) @if let Some(ip) = r.detail.split(" · ").nth(1) { " · " (ip) } }
                            }
                            span.when { (ago(r.ts)) }
                        }
                    }
                    div.card-f { a.link href="/audit" { "Voir le journal →" } }
                }
                (alert("info", html! { "Un passkey ne peut pas être hameçonné : il ne fonctionne que sur " code { (crate::proxy::base_host(&st)) } ". Les assistants IA n'ont aucun accès à cette page." }))
            }
        }
        script { (PreEscaped(super::auth::WEBAUTHN_JS)) }
    };
    Ok(render(
        &ctx,
        Shell {
            title: "Mon profil",
            nav: Nav::Passkeys,
            crumbs: vec![
                ("DevHub".into(), Some("/".into())),
                ("Paramètres".into(), None),
                ("Mon profil".into(), None),
            ],
            actions: html! {},
        },
        body,
    ))
}
