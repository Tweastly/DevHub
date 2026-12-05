//! Standalone screens (Pocket ID style): login, first setup, private project, proxy errors.

use super::*;

/// Centered card with the logo (or a lock for private projects) and a footer.
fn shell(title: &str, origin: &str, footer: &str, lock: bool, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="fr" {
            head {
                (head_at(title, origin))
                meta name="robots" content="noindex";
                style { (PreEscaped(AUTH_CSS)) }
            }
            body.auth-page {
                main.auth-card {
                    @if lock { span.auth-lock { (icon("lock")) } } @else { div style="display:flex;justify-content:center;margin-bottom:22px" { (logo(46)) } }
                    (body)
                    p.auth-foot {
                        "Protégé par DevHub · " (footer)
                        // On the dashboard's own host only: the choice is remembered there.
                        @if origin.is_empty() { @let (href, label) = crate::i18n::other(); " · " a href=(href) { (label) } }
                    }
                }
            }
        }
    }
}

/// A centered card outside the dashboard, for people without a session (guests of a
/// project's private ports).
pub fn standalone(title: &str, footer: &str, lock: bool, body: Markup) -> Markup {
    shell(title, "", footer, lock, body)
}

const AUTH_CSS: &str = r#"
.auth-page{min-height:100vh;display:grid;place-items:center;padding:24px 16px}
.auth-card{width:100%;max-width:400px;background:var(--card);border:1px solid var(--border);border-radius:var(--r);padding:38px 30px 26px;text-align:center}
.auth-card h1{font-size:22px;font-weight:600;letter-spacing:-.02em;margin-bottom:8px}
.auth-card .sub{color:var(--text-2);margin-bottom:26px}
.auth-card .sub code{font-size:12.5px;background:var(--card-2);border:1px solid var(--border);border-radius:6px;padding:1px 6px;color:var(--text)}
.auth-card .code{font:700 13px var(--mono);color:var(--text-2);letter-spacing:.08em;margin-bottom:10px}
.auth-card .field{text-align:left;margin-bottom:14px}
.auth-card .btn{width:100%;height:44px;font-size:14.5px}
.auth-card .btn+.btn{margin-top:10px}
.auth-card .detail{text-align:left;font:12px/1.5 var(--mono);color:var(--text-2);background:var(--card-2);border:1px solid var(--border);border-radius:10px;padding:10px 12px;margin:-10px 0 22px;white-space:pre-wrap;overflow-wrap:anywhere}
.auth-lock{display:grid;place-items:center;width:46px;height:46px;margin:0 auto 22px;border-radius:var(--r-sm);background:var(--card-2);border:1px solid var(--border);color:var(--warn)}
.auth-lock svg{width:22px;height:22px}
.auth-foot{margin-top:22px;font-size:12px;color:var(--text-3)}
#msg{min-height:18px;margin:12px 0 0;justify-content:center}
"#;

/// `password`: sign-in by password (no domain name, or chosen). `passkeys`: a domain name,
/// where passkeys work too (then a backup under the password).
/// `confirm`: signed in, but for long, before an action that wants a recent sign-in.
pub fn login(
    needs_setup: bool,
    password: bool,
    passkeys: bool,
    next: Option<&str>,
    footer: &str,
    confirm: bool,
) -> Markup {
    // Always rendered on the dashboard's own host: relative assets are fine.
    let next_js = serde_json::to_string(&next.unwrap_or("/"))
        .unwrap()
        .replace("</", "<\\/");
    shell(
        "Connexion · DevHub",
        "",
        footer,
        false,
        html! {
            @if needs_setup {
                h1 { "Bienvenue sur DevHub" }
                p.sub { "Colle le code d'installation affiché dans les journaux du serveur, puis crée ton passkey." }
                label.field { span.lbl { "Code d'installation" } input #setup.mono-input autocomplete="off" placeholder="XXXX-XXXX"; }
                label.field { span.lbl { "Nom de l'appareil" } input #pkname value="Mon appareil"; }
                button.btn.primary onclick="register(pkname.value, setup.value).then(()=>location.href=NEXT)" { (icon("key")) "Créer mon passkey" }
            } @else if confirm {
                h1 { "Confirme que c'est toi" }
                p.sub { "Cette action demande une connexion récente. " @if password { "Entre ton mot de passe pour continuer." } @else { "Utilise ton passkey pour continuer." } }
                @if password {
                    form #pwform {
                        label.field { span.lbl { "Mot de passe" } input #pw type="password" autocomplete="current-password" required autofocus; }
                        button.btn.primary { (icon("key")) "Confirmer" }
                    }
                    @if passkeys { button.btn type="button" style="margin-top:10px" onclick="login()" { (icon("key")) "Confirmer avec un passkey" } }
                } @else {
                    button.btn.primary onclick="login()" autofocus { (icon("key")) "Confirmer avec un passkey" }
                }
                a.link style="display:inline-block;margin-top:14px" href=(next.unwrap_or("/")) { "Annuler" }
            } @else if password {
                h1 { "Se connecter à DevHub" }
                p.sub { "Entre ton mot de passe pour continuer." }
                form #pwform {
                    label.field { span.lbl { "Mot de passe" } input #pw type="password" autocomplete="current-password" required autofocus; }
                    button.btn.primary { (icon("key")) "Se connecter" }
                }
                @if passkeys { button.btn type="button" style="margin-top:10px" onclick="login()" { (icon("key")) "Se connecter avec un passkey" } }
            } @else {
                h1 { "Se connecter à DevHub" }
                p.sub {
                    @if let Some(n) = next.filter(|n| *n != "/") {
                        "pour accéder à " code { (n.split("://").nth(1).unwrap_or(n).split('/').next().unwrap_or("")) }
                    } @else { "Utilise ton passkey pour continuer." }
                }
                button.btn.primary onclick="login()" autofocus { (icon("key")) "Se connecter avec un passkey" }
            }
            p #msg.err-text {}
            script { (PreEscaped(format!("const NEXT={next_js};"))) @if password && !needs_setup { (PreEscaped(PASSWORD_JS)) } @if passkeys || needs_setup { (PreEscaped(WEBAUTHN_JS)) } }
        },
    )
}

/// `password`: sign-in goes through a password (no domain name, or chosen).
pub fn private_project(
    project: &str,
    login_url: &str,
    origin: &str,
    footer: &str,
    password: bool,
) -> Markup {
    shell(
        &format!("{project} · accès privé"),
        origin,
        footer,
        true,
        html! {
            h1 { "Projet privé" }
            p.sub { b style="color:var(--text)" { (project) } " est réservé aux profils autorisés. Connecte-toi pour continuer." }
            a.btn.primary href=(login_url) {
                @if password { (icon("lock")) "Se connecter avec le mot de passe" } @else { (icon("key")) "Se connecter avec un passkey" }
            }
        },
    )
}

/// OAuth consent: an AI assistant (Claude, ChatGPT…) sent the person here to approve the MCP connection.
/// `dest`: the host the approval is sent to (the client's redirect address), `known`: one of
/// the assistants' own (Claude, ChatGPT, an app on this computer).
pub fn oauth_consent(
    client: &str,
    dest: &str,
    known: bool,
    p: &db::Profile,
    enabled: bool,
    fields: &[(&str, String)],
    footer: &str,
) -> Markup {
    shell(
        &format!("Autoriser {client} · DevHub"),
        "",
        footer,
        false,
        html! {
            @if !enabled {
                h1 { "L'accès des assistants IA est coupé" }
                p.sub { "Un administrateur doit l'activer dans DevHub, page " b style="color:var(--text)" { "Assistants IA" } ", avant de connecter " (client) "." }
                form method="post" action="/oauth/authorize" {
                    @for (k, v) in fields { input type="hidden" name=(k) value=(v); }
                    button.btn name="decision" value="deny" { "Retour" }
                }
            } @else {
                h1 { "Autoriser " (client) " ?" }
                p.sub {
                    (client) " pourra agir dans DevHub avec les droits de ton profil "
                    b style="color:var(--text)" { (p.name) } @if p.name != p.role() { " (" (p.role()) ")" }
                    @if !p.admin && !p.all_projects { ", sur " (p.projects.len()) " projet" @if p.projects.len() > 1 { "s" } }
                    ". Chaque action est notée dans le journal, et tu peux révoquer l'accès à tout moment."
                }
                // The name is the client's own choice: where the access goes is what can be trusted.
                p.sub.oauth-dest {
                    "L'accès sera envoyé à " b.mono style="color:var(--text)" { (dest) } "."
                    @if !known {
                        br;
                        span style="color:var(--warn)" { "Cette adresse n'est pas celle d'un assistant connu. Autorise seulement si tu viens de connecter cet outil toi-même." }
                    }
                }
                form method="post" action="/oauth/authorize" {
                    @for (k, v) in fields { input type="hidden" name=(k) value=(v); }
                    button.btn.primary name="decision" value="allow" autofocus[known] { "Autoriser" }
                    button.btn name="decision" value="deny" { "Refuser" }
                }
            }
        },
    )
}

pub fn oauth_error(message: &str, footer: &str) -> Markup {
    shell(
        "Connexion impossible · DevHub",
        "",
        footer,
        false,
        html! {
            h1 { "Connexion impossible" }
            p.sub { (message) }
            a.btn href="/" { "Ouvrir DevHub" }
        },
    )
}

/// Proxy errors. `message` is trusted HTML built by the proxy.
pub fn error_page(
    code: u16,
    title: &str,
    message: &str,
    detail: Option<&str>,
    action: Option<(&str, &str)>,
    origin: &str,
    footer: &str,
) -> Markup {
    shell(
        &format!("{title} · {code}"),
        origin,
        footer,
        false,
        html! {
            p.code { (code) }
            h1 { (title) }
            p.sub { (PreEscaped(message)) }
            @if let Some(d) = detail { pre.detail { (d) } }
            button.btn.primary onclick="location.reload()" { (icon("refresh")) "Réessayer" }
            @if let Some((label, href)) = action { a.btn href=(href) { (label) } }
        },
    )
}

const PASSWORD_JS: &str = r#"
document.getElementById('pwform').addEventListener('submit', async e => {
  e.preventDefault();
  const b = e.target.querySelector('button'), m = document.getElementById('msg');
  b.disabled = true; m.textContent = '';
  try {
    const r = await fetch('/auth/password/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: document.getElementById('pw').value }) });
    if (r.ok) { location.href = NEXT; return; }
    m.textContent = await r.text();
  } catch { m.textContent = 'Connexion perdue : réessaie.'; }
  b.disabled = false; document.getElementById('pw').select();
});
"#;

pub const WEBAUTHN_JS: &str = r#"
const dec=s=>Uint8Array.from(atob(s.replace(/-/g,'+').replace(/_/g,'/')+'='.repeat((4-s.length%4)%4)),c=>c.charCodeAt(0));
const enc=b=>btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
const msg=t=>{const m=document.getElementById('msg');if(m)m.textContent=t};
const nice=e=>e.name==='NotAllowedError'?'opération annulée':e.message;
async function post(u,b){const r=await fetch(u,{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(b)});if(!r.ok)throw new Error(await r.text());return r.json()}
window.register=async function(name,setup_token,invite){try{
  const {id,options}=await post('/auth/register/start',{name,setup_token:setup_token||null,invite:invite||null});
  const pk=options.publicKey;pk.challenge=dec(pk.challenge);pk.user.id=dec(pk.user.id);
  (pk.excludeCredentials||[]).forEach(c=>c.id=dec(c.id));
  const c=await navigator.credentials.create({publicKey:pk});
  return await post('/auth/register/finish',{id,credential:{id:c.id,rawId:enc(c.rawId),type:c.type,extensions:c.getClientExtensionResults(),
    response:{attestationObject:enc(c.response.attestationObject),clientDataJSON:enc(c.response.clientDataJSON)}}});
}catch(e){msg('Erreur : '+nice(e));throw e}};
window.login=async function(){try{
  const {id,options}=await post('/auth/login/start',{});
  const pk=options.publicKey;pk.challenge=dec(pk.challenge);(pk.allowCredentials||[]).forEach(c=>c.id=dec(c.id));
  const c=await navigator.credentials.get({publicKey:pk});const r=c.response;
  await post('/auth/login/finish',{id,credential:{id:c.id,rawId:enc(c.rawId),type:c.type,extensions:c.getClientExtensionResults(),
    response:{authenticatorData:enc(r.authenticatorData),clientDataJSON:enc(r.clientDataJSON),signature:enc(r.signature),userHandle:r.userHandle?enc(r.userHandle):null}}});
  location.href=(typeof NEXT!=='undefined'?NEXT:'/');
}catch(e){msg('Erreur : '+nice(e))}};
"#;
