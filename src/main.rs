mod archive;
mod auth;
mod caddy;
mod cloudflare;
mod compose;
mod db;
mod deploy;
mod docker;
mod files;
mod followed;
mod github;
mod gitwatch;
mod host;
mod i18n;
mod imagebuild;
mod install;
mod lan;
mod live;
mod mcp;
mod mcp_admin;
mod mcp_ui;
mod oauth;
mod ops;
mod password;
mod portguard;
mod proxy;
mod stacks;
mod takeover;
mod terminal;
mod timefmt;
mod tls;
mod updater;
mod web;

use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use axum_extra::extract::CookieJar;
use rand::RngExt;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use webauthn_rs::prelude::{PasskeyAuthentication, Url};
use webauthn_rs::{Webauthn, WebauthnBuilder};

pub struct Config {
    pub domain: String,
    pub origin: String,
    pub port_range: (u16, u16),
    pub memory_bytes: i64,
    pub nano_cpus: i64,
    pub bind_ip: String,
    pub self_container: Option<String>,
    /// Parent domain for custom project subdomains (dev.example.com → example.com).
    pub apps_domain: Option<String>,
    /// No domain name: DEVHUB_DOMAIN is the server's IP address. Sign-in by password
    /// (passkeys need a domain) and each web project on its own port.
    pub ip_mode: bool,
    /// DevHub's container is on the server's network (docker-compose.yml, Caddy inside):
    /// projects are reached at their container's address, without joining their networks.
    pub host_network: bool,
}

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<rusqlite::Connection>>,
    pub docker: bollard::Docker,
    pub webauthn: Arc<Webauthn>,
    pub cfg: Arc<Config>,
    pub setup_token: Arc<Mutex<Option<String>>>,
    /// WebAuthn ceremonies under way, with when they started (`auth::remember`).
    pub reg_states: Arc<Mutex<HashMap<String, (i64, auth::PendingRegistration)>>>,
    pub auth_states: Arc<Mutex<HashMap<String, (i64, PasskeyAuthentication)>>>,
    pub update: Arc<Mutex<updater::Info>>,
    /// CPU/memory per project, refreshed in the background so pages never wait on `docker stats`.
    pub stats: Arc<Mutex<HashMap<String, docker::Status>>>,
    /// One-time codes of the session handoff to a project's own domain (proxy.rs).
    pub handoffs: Arc<Mutex<HashMap<String, proxy::Handoff>>>,
    /// The VPS itself (CPU, RAM, disk), refreshed by the collector.
    pub host: Arc<Mutex<host::Host>>,
    /// Background builds (image download + container creation) in progress or failed, by project.
    pub builds: Arc<Mutex<HashMap<String, ops::Build>>>,
    pub data_dir: Arc<String>,
    /// Image downloads started from the Images page: reference → step, or "erreur : …".
    pub pulls: Arc<Mutex<HashMap<String, String>>>,
    /// Docker images for the Images page, refreshed in the background.
    pub images: Arc<Mutex<Option<Vec<web::images::Local>>>>,
}

/// Settings of the Ressources page. Project defaults fall back to DEVHUB_MEMORY_MB / DEVHUB_CPUS.
pub const DEFAULT_MB: &str = "default_memory_mb";
pub const DEFAULT_CPUS: &str = "default_cpus";
pub const DEVHUB_MB: &str = "devhub_memory_mb";
pub const DEVHUB_CPUS: &str = "devhub_cpus";

impl AppState {
    fn limits(&self) -> docker::Limits {
        docker::Limits {
            memory_bytes: self.default_mb() * 1024 * 1024,
            nano_cpus: (self.default_cpus() * 1e9) as i64,
            bind_ip: self.cfg.bind_ip.clone(),
            self_container: self.cfg.self_container.clone(),
            origin: self.cfg.origin.clone(),
            port_range: self.cfg.port_range,
            // Without DevHub in Docker, the proxy reaches projects through these host ports.
            publish_web: !self.cfg.ip_mode || self.cfg.self_container.is_none(),
            host_network: self.cfg.host_network,
            guard: portguard::supported(self),
        }
    }
    /// How this DevHub reaches its projects' ports.
    pub fn reach(&self) -> docker::Reach {
        match (&self.cfg.self_container, self.cfg.host_network) {
            (None, _) => docker::Reach::Published,
            (Some(_), false) => docker::Reach::Name,
            (Some(_), true) => docker::Reach::Address,
        }
    }
    fn num_setting<T: std::str::FromStr>(&self, key: &str) -> Option<T> {
        db::setting(&self.db.lock().unwrap(), key).and_then(|v| v.parse().ok())
    }
    /// RAM (MB) and CPUs of a project without its own limits.
    pub fn default_mb(&self) -> i64 {
        self.num_setting(DEFAULT_MB)
            .unwrap_or(self.cfg.memory_bytes / 1_048_576)
    }
    pub fn default_cpus(&self) -> f64 {
        self.num_setting(DEFAULT_CPUS)
            .unwrap_or(self.cfg.nano_cpus as f64 / 1e9)
    }
    /// Limits chosen for DevHub's own container (None = no limit).
    pub fn devhub_limits(&self) -> (Option<i64>, Option<f64>) {
        (self.num_setting(DEVHUB_MB), self.num_setting(DEVHUB_CPUS))
    }
}

pub struct AppError(anyhow::Error);
impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        AppError(e.into())
    }
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!("{:#}", self.0);
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Erreur : {:#}", self.0),
        )
            .into_response()
    }
}

pub fn random_token(bytes: usize) -> String {
    let b: Vec<u8> = (0..bytes).map(|_| rand::rng().random()).collect();
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b)
}

fn env(k: &str, default: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    // `devhub deploy …`: create or replace DevHub's own container (installer, updates).
    // `devhub install …`, or the bare image run with the Docker socket: the installer.
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    // The image's entrypoint is `devhub`; older versions still start helpers as `devhub deploy`.
    if argv.first().map(String::as_str) == Some("devhub") {
        argv.remove(0);
    }
    let installing = match argv.first().map(String::as_str) {
        Some("deploy") => {
            let a = deploy::parse(&argv[1..]).map_err(anyhow::Error::msg)?;
            return deploy::run(a).await;
        }
        // Asked inside DevHub's container by an update: the panel answers (deploy.rs).
        Some("health") => return deploy::health().await,
        // The gate in a game's project (`portguard::front`), in its own container.
        Some("gate-front") => {
            let a = portguard::front::parse(&argv[1..]).map_err(anyhow::Error::msg)?;
            return portguard::front::run(a).await;
        }
        Some("install") => Some(&argv[1..]),
        _ if install::bare_container() => {
            // The long command (`--name devhub`, server's network, volumes) is the panel
            // itself; any other bare run of the image installs it.
            let me = match bollard::Docker::connect_with_local_defaults() {
                Ok(d) => install::own_container(&d).await,
                Err(_) => None,
            };
            match me {
                Some((name, _, network)) if name == "devhub" && argv.is_empty() => {
                    install::panel_defaults(&network).await;
                    None
                }
                _ => Some(&argv[..]),
            }
        }
        _ => None,
    };
    if let Some(args) = installing {
        if let Err(e) = install::run(args).await {
            use std::io::Write;
            let _ = std::io::stdout().flush();
            eprintln!("  ✗ {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let domain = env("DEVHUB_DOMAIN", "localhost");
    let origin = env("DEVHUB_ORIGIN", &format!("https://{domain}"));
    let ip_mode = domain.parse::<std::net::IpAddr>().is_ok();
    // Without a domain, Caddy listens on each of these ports: a hundred by default.
    let range = env("DEVHUB_PORT_RANGE", "");
    let range = if !range.is_empty() {
        range
    } else if ip_mode {
        "20000-20099".into()
    } else {
        "20000-20999".into()
    };
    let (lo, hi) = range
        .split_once('-')
        .map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap()))
        .expect("DEVHUB_PORT_RANGE=lo-hi");
    let docker = bollard::Docker::connect_with_local_defaults()?;
    let self_container = std::env::var("DEVHUB_SELF_CONTAINER")
        .ok()
        .filter(|s| !s.is_empty());
    let host_network = match &self_container {
        Some(me) => {
            docker
                .inspect_container(me, None)
                .await
                .ok()
                .and_then(|c| c.host_config)
                .and_then(|h| h.network_mode)
                .as_deref()
                == Some("host")
        }
        None => false,
    };
    let cfg = Config {
        ip_mode,
        host_network,
        domain: domain.clone(),
        origin: origin.clone(),
        port_range: (lo, hi),
        memory_bytes: env("DEVHUB_MEMORY_MB", "4096").parse::<i64>()? * 1024 * 1024,
        nano_cpus: (env("DEVHUB_CPUS", "2").parse::<f64>()? * 1e9) as i64,
        bind_ip: env("DEVHUB_BIND_IP", "0.0.0.0"),
        self_container,
        apps_domain: std::env::var("DEVHUB_APPS_DOMAIN")
            .ok()
            .filter(|s| !s.is_empty() && !ip_mode)
            .or_else(|| {
                if ip_mode {
                    return None;
                }
                // Drop the first label when the dashboard lives on a subdomain.
                let parts: Vec<&str> = domain.split('.').collect();
                (parts.len() >= 3).then(|| parts[1..].join("."))
            }),
    };

    let data_dir = env("DEVHUB_DATA", "./data");
    std::fs::create_dir_all(&data_dir)?;
    let conn = db::open(&format!("{data_dir}/devhub.sqlite"))?;
    github::load(&conn);
    // Until the owner can sign in: a password without a domain, a passkey with one, or a
    // password there too when chosen (moving to a domain without either asks for the
    // owner's passkey with a new installation code).
    let needs_setup = !auth::owner_ready(&conn, ip_mode);

    // An IP address can't be a passkey "relying party": WebAuthn is set up on a placeholder
    // and its routes refuse, sign-in goes through the password.
    let webauthn = if ip_mode {
        WebauthnBuilder::new("localhost", &Url::parse("http://localhost")?)?
            .rp_name("DevHub")
            .build()?
    } else {
        WebauthnBuilder::new(&domain, &Url::parse(&origin)?)?
            .rp_name("DevHub")
            .build()?
    };
    let st = AppState {
        db: Arc::new(Mutex::new(conn)),
        docker,
        webauthn: Arc::new(webauthn),
        cfg: Arc::new(cfg),
        setup_token: Arc::new(Mutex::new(None)),
        reg_states: Default::default(),
        auth_states: Default::default(),
        update: Default::default(),
        stats: Default::default(),
        handoffs: Default::default(),
        host: Default::default(),
        builds: Default::default(),
        pulls: Default::default(),
        images: Default::default(),
        data_dir: Arc::new(data_dir.clone()),
    };
    if let Some(me) = &st.cfg.self_container {
        if !st.cfg.host_network {
            let projects = db::list_projects(&st.db.lock().unwrap())?;
            docker::join_all(&st.docker, &projects, me).await;
        }
        // An update recreates the container without limits: put them back.
        let (mem, cpus) = st.devhub_limits();
        if mem.is_some() || cpus.is_some() {
            if let Err(e) = docker::limit_container(&st.docker, me, mem, cpus).await {
                tracing::warn!("limites de DevHub non appliquées : {e:#}");
            }
        }
    }
    updater::spawn_periodic(st.clone());
    // Containers built from GitHub follow their branch (webhook, and polling in case).
    gitwatch::spawn_watch(st.clone());
    // Installed with docker compose by an older version: into Docker volumes, once.
    tokio::spawn(updater::migrate_once(st.clone()));
    spawn_stats_collector(st.clone());
    // Private TCP/UDP ports: DevHub listens on them itself (see portguard.rs).
    portguard::spawn(st.clone());
    web::images::spawn_refresh(st.clone());
    // Inside another DevHub's project, the server's images are that DevHub's business.
    if !docker::nested() {
        let d = st.docker.clone();
        tokio::spawn(async move { docker::prune_template_tags(&d).await });
    }
    // Installed before the guide could be ended: an owner with projects is past it.
    if !needs_setup && db::setting(&st.db.lock().unwrap(), web::setup::SETUP_DONE).is_none() {
        let c = st.db.lock().unwrap();
        if db::list_projects(&c)
            .map(|p| !p.is_empty())
            .unwrap_or(false)
        {
            let _ = db::set_setting(&c, web::setup::SETUP_DONE, Some(&db::now().to_string()));
        }
    }
    if needs_setup {
        // Kept until used: moving to a domain restarts DevHub in the middle of the guide.
        let saved = db::setting(&st.db.lock().unwrap(), auth::SETUP_CODE);
        let code = saved.unwrap_or_else(auth::new_setup_code);
        let _ = db::set_setting(&st.db.lock().unwrap(), auth::SETUP_CODE, Some(&code));
        println!(
            "{}",
            auth::setup_banner(
                &code,
                &origin,
                "Bienvenue ! DevHub est installé, il ne manque plus que toi."
            )
        );
        *st.setup_token.lock().unwrap() = Some(code);
    }

    let front = st.clone();
    let app = Router::new()
        .route("/", get(web::overview::page))
        .route("/assets/{file}", get(web::asset))
        .route("/assets/fonts/{file}", get(web::font))
        .route("/assets/xterm/{file}", get(web::xterm))
        .route("/menu", get(web::menu))
        .route("/lang/{code}", get(i18n::switch))
        .route("/login", get(login_page))
        .route("/auth/password/login", post(auth::password_login))
        .route("/auth/password/setup", post(auth::password_setup))
        .route("/auth/password/change", post(auth::password_change))
        .route("/security/login-mode", post(auth::login_mode_set))
        .route("/address", get(web::address::page))
        .route("/address/ip", post(web::address::to_ip))
        .route("/setup", get(web::setup::page))
        .route("/setup/later", get(web::setup::later))
        .route("/setup/{step}", post(web::setup::save))
        .route("/logout", post(auth::logout))
        .route("/auth/register/start", post(auth::register_start))
        .route("/auth/register/finish", post(auth::register_finish))
        .route("/auth/login/start", post(auth::login_start))
        .route("/auth/login/finish", post(auth::login_finish))
        .route("/auth/handoff", get(proxy::handoff))
        .route("/security", get(web::security::page))
        .route("/github/connect", get(github::connect))
        .route("/github/callback", get(github::callback))
        .route("/github/token", post(github::set_token))
        .route("/github/disconnect", post(github::disconnect))
        .route("/github/repos", get(github::repos))
        .route("/security/{id}/delete", post(delete_passkey))
        .route(
            "/profiles/{id}/avatar",
            get(web::profiles::avatar_get)
                .post(web::profiles::avatar_set)
                .layer(axum::extract::DefaultBodyLimit::max(3 * 1024 * 1024)),
        )
        .route(
            "/profiles/{id}/avatar/remove",
            post(web::profiles::avatar_remove),
        )
        .route("/audit", get(web::audit::page))
        .route("/audit.csv", get(web::audit::csv))
        .route("/images", get(web::images::page))
        .route("/images/pull", post(web::images::pull))
        .route("/images/catalog", post(web::images::catalog_add))
        .route("/images/catalog/remove", post(web::images::catalog_remove))
        .route("/images/remove", post(web::images::remove))
        .route("/images/prune", post(web::images::prune))
        .route("/volumes", get(web::volumes::page))
        .route("/network", get(web::network::page))
        .route("/network/domain", post(web::network::add_domain))
        .route("/network/link", post(web::network::link))
        .route("/network/port", post(web::network::add_port))
        .route("/network/join", post(web::network::join))
        .route("/network/shared", post(web::network::shared_create))
        .route(
            "/network/shared/{name}/delete",
            post(web::network::shared_delete),
        )
        .route(
            "/network/shared/{name}/join",
            post(web::network::shared_join),
        )
        .route(
            "/network/shared/{name}/leave",
            post(web::network::shared_leave),
        )
        .route("/network/preset", post(web::network::preset_save))
        .route("/network/preset/delete", post(web::network::preset_delete))
        .route("/network/preset/apply", post(web::network::preset_apply))
        .route("/volumes/sizes", get(web::volumes::sizes))
        .route("/volumes/prune", post(web::volumes::prune))
        .route("/volumes/mount", post(web::volmap::mount))
        .route("/volumes/unmount", post(web::volmap::unmount))
        .route("/volumes/{volume}/delete", post(web::volumes::delete))
        .route("/resources", get(web::resources::page))
        .route("/resources/{which}", post(web::resources::save))
        .route("/update", get(web::update::page))
        .route("/update/check", post(updater::check_now))
        .route("/update/apply", post(updater::apply))
        .route("/update/auto", post(updater::set_auto))
        .route("/update/migrate", post(updater::migrate_now))
        .route("/update/former-dir", post(updater::forget_former_dir))
        .route("/update/stream", get(updater::stream))
        .route("/update/pill", get(web::update_pill_part))
        .route("/ia", get(web::claude::page))
        .route("/ia/admin/{action}", post(mcp_admin::admin_action))
        .route("/projects", get(web::projects::list).post(create_project))
        .route("/projects/new", get(web::projects::new_form))
        .route("/projects/port-check", get(web::projects::port_check))
        .route(
            "/projects/import",
            get(web::projects::import_page).post(web::projects::import_post),
        )
        .route("/projects/bulk", post(bulk_action))
        .route("/projects/{name}", get(web::project::overview))
        .route("/projects/{name}/network", get(web::project::network))
        .route("/projects/{name}/settings", get(web::project::settings))
        .route(
            "/projects/{name}/volumes",
            get(web::project::volumes).post(volumes_action),
        )
        .route(
            "/projects/{name}/workspace-size",
            get(web::project::workspace_size),
        )
        .route("/projects/{name}/terminal", get(web::project::terminal))
        .route("/projects/{name}/terminal/ws", get(terminal::ws))
        .route("/projects/{name}/logs", get(web::project::logs))
        .route("/projects/{name}/console", post(web::project::console_run))
        .route("/projects/{name}/logs/stream", get(live::logs))
        .route("/containers-visibility", post(web::containers::visibility))
        .route("/containers/{name}", get(web::containers::page))
        .route("/containers/{name}/logs/stream", get(live::container_logs))
        .route(
            "/containers/{name}/terminal/ws",
            get(terminal::ws_container),
        )
        .route("/containers/{name}/{action}", post(web::containers::action))
        .route(
            "/projects/{name}/logs/download",
            get(web::project::logs_download),
        )
        .route("/projects/{name}/files", get(web::files::browse))
        .route("/projects/{name}/files/download", get(files::download))
        .route("/projects/{name}/files/save", post(files::save))
        .route(
            "/projects/{name}/files/upload",
            post(files::upload).layer(axum::extract::DefaultBodyLimit::max(files::UPLOAD_MAX)),
        )
        .route("/projects/{name}/files/new", post(files::create))
        .route("/projects/{name}/files/rename", post(files::rename))
        .route("/projects/{name}/files/delete", post(files::delete))
        .route(
            "/projects/{name}/logo",
            get(web::profiles::logo_get)
                .post(web::profiles::logo_set)
                .layer(axum::extract::DefaultBodyLimit::max(3 * 1024 * 1024)),
        )
        .route(
            "/projects/{name}/logo/remove",
            post(web::profiles::logo_remove),
        )
        .route("/projects/{name}/{action}", post(project_action))
        .route("/stacks", post(web::stacks::create))
        .route("/stacks/new", get(web::stack::new_form))
        .route("/stacks/{name}", get(web::stack::overview))
        .route("/stacks/{name}/network", get(web::stack::network))
        .route("/stacks/{name}/logs", get(web::stack::logs))
        .route("/stacks/{name}/settings", get(web::stack::settings))
        .route("/stacks/{name}/files", get(web::stack::files))
        .route("/stacks/{name}/volumes", get(web::stack::volumes))
        .route("/stacks/{name}/terminal", get(web::stack::terminal))
        .route("/stacks/{name}/{action}", post(web::stacks::action))
        .route(
            "/stacks/{name}/add",
            get(web::stack_add::page).post(web::stack_add::add),
        )
        .route(
            "/projects/{name}/add-container",
            get(web::stack_add::page_from),
        )
        .route("/live/stats", get(live::stats))
        .route("/live/events", get(live::events))
        .route("/a/{code}", get(web::access::short))
        .route("/a/{code}/pack.zip", get(web::access::java_pack))
        .route("/a/{code}/b/{name}", get(web::access::bedrock_picture))
        .route("/A/{code}", get(web::access::short))
        .route(
            "/access",
            get(web::access::mine).post(web::access::open_mine),
        )
        .route(
            "/access/{code}",
            get(web::access::by_code).post(web::access::open_code),
        )
        .route("/access/revoke/{id}", post(web::access::revoke))
        .route("/access/invite", post(web::access::invite_create))
        .route("/access/lang", post(web::access::set_lang))
        .route(
            "/access/invite/revoke/{id}",
            post(web::access::invite_revoke),
        )
        .route(
            "/g/{token}",
            get(web::access::invite_page).post(web::access::invite_open),
        )
        .route("/_caddy/ask", get(proxy::caddy_ask))
        .route("/hooks/github/{name}", post(gitwatch::webhook))
        .route("/_health", get(updater::health))
        .route("/mcp/{token}", post(mcp::handle).get(mcp::get_not_allowed))
        .route("/mcp", post(mcp_admin::handle).get(mcp::get_not_allowed))
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::authorization_server),
        )
        .route("/oauth/register", post(oauth::register))
        .route(
            "/oauth/authorize",
            get(oauth::authorize).post(oauth::authorize_post),
        )
        .route("/oauth/token", post(oauth::token))
        .route("/ia/connections/{id}/revoke", post(oauth::revoke))
        .fallback(|State(st): State<AppState>, jar: CookieJar| async move {
            web::Oops::page().response(&st, &jar)
        })
        // After an action of the panel, the next page lists the server's containers again.
        .layer(axum::middleware::from_fn(forget_listing_after_action))
        // Inner layer: only dashboard requests reach it, project hosts are proxied before.
        .layer(axum::middleware::from_fn_with_state(
            st.clone(),
            auth::guard,
        ))
        .layer(axum::middleware::from_fn_with_state(
            st.clone(),
            proxy::middleware,
        ))
        // Outermost: English pages when asked (the proxy marks project answers untouched).
        .layer(axum::middleware::from_fn(i18n::layer))
        // The symbols of the icons each page uses (web::icon_c).
        .layer(axum::middleware::from_fn(web::icons_layer))
        .with_state(st);

    let addr = env("DEVHUB_LISTEN", "0.0.0.0:8080");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on {addr}");
    if front.cfg.host_network
        && !addr.starts_with("127.")
        && !addr.starts_with("[::1]")
        && !addr.starts_with("localhost")
    {
        tracing::warn!("DEVHUB_LISTEN={addr} sur le réseau du serveur : DevHub est joignable sans passer par Caddy");
    }
    // Caddy once DevHub's port is open: it never proxies to a closed port.
    if caddy::enabled() {
        caddy::spawn(front, addr.clone());
    }
    axum::serve(listener, app).await?;
    Ok(())
}

/// Key of DevHub's own container in `stats` (project names can't start with "_").
pub const SELF_STATS: &str = "_devhub";

/// Pause between two rounds of the stats collector. Each round asks Docker once for every
/// running container: every second kept dockerd and containerd busy (~15 % of a core).
const STATS_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Live stats for every project and the server, plus one history sample per minute.
fn spawn_stats_collector(st: AppState) {
    tokio::spawn(async move {
        let mut sampler = host::Sampler::default();
        let mut last_sample = 0;
        loop {
            let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.name)
                .collect();
            // The server's other containers too (shown to administrators in the projects list).
            let others = docker::others(&st.docker, &names, st.cfg.self_container.as_deref()).await;
            // Followed containers back on their project's network (made again by compose…).
            followed::reconcile(&st, &others).await;
            let others: Vec<docker::Other> = others
                .into_iter()
                .filter(|o| o.kind != docker::OtherKind::DevHub)
                .collect();
            let (all, me, other_stats) = tokio::join!(
                futures_util::future::join_all(names.iter().map(|n| docker::status(&st.docker, n))),
                async {
                    match &st.cfg.self_container {
                        Some(c) => Some(docker::container_status(&st.docker, c).await),
                        None => None,
                    }
                },
                futures_util::future::join_all(others.iter().map(|o| async {
                    if o.state == "running" {
                        docker::container_status(&st.docker, &o.id).await
                    } else {
                        docker::Status {
                            state: o.state.clone(),
                            ..Default::default()
                        }
                    }
                })),
            );
            let mut h = st.host.lock().unwrap().clone();
            sampler.sample(&st.docker, &st.data_dir, &mut h).await;
            *st.host.lock().unwrap() = h.clone();

            let minute = db::now() / 60 * 60;
            if minute != last_sample {
                last_sample = minute;
                let mut rows = vec![(String::new(), h.cpu_pct, h.mem_used_mb)];
                for (n, s) in names.iter().zip(&all) {
                    if s.state == "running" {
                        rows.push((n.clone(), s.cpu_pct, (s.mem_used / 1_048_576) as i64));
                    }
                }
                db::metrics_insert(&st.db.lock().unwrap(), minute, &rows);
            }
            let mut stats: HashMap<String, docker::Status> = names.into_iter().zip(all).collect();
            for (o, s) in others.iter().zip(other_stats) {
                stats.insert(docker::other_key(&o.name), s);
            }
            if let Some(me) = me {
                if let Some(c) = &st.cfg.self_container {
                    stats.insert(docker::other_key(c), me.clone());
                }
                stats.insert(SELF_STATS.into(), me);
            }
            *st.stats.lock().unwrap() = stats;
            tokio::time::sleep(STATS_EVERY).await;
        }
    });
}

/// Live state (fast inspect) combined with the latest cached CPU/memory.
pub async fn current_status(st: &AppState, name: &str) -> docker::Status {
    let state = docker::state(&st.docker, name).await;
    let mut s = if state == "running" {
        st.stats
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or_default()
    } else {
        Default::default()
    };
    s.state = state;
    s
}

async fn login_page(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let next = q.get("next").and_then(|n| proxy::safe_next(&st, n));
    // An action that wants a recent sign-in sent the profile here: sign in again first.
    let confirm =
        q.contains_key("confirm") && auth::is_logged_in(&st, &jar) && !auth::recent(&st, &jar);
    if auth::is_logged_in(&st, &jar) && !confirm {
        return Redirect::to(next.as_deref().unwrap_or("/")).into_response();
    }
    let needs_setup = st.setup_token.lock().unwrap().is_some();
    // No owner yet: the installation guide creates it.
    if needs_setup {
        return Redirect::to("/setup").into_response();
    }
    web::auth::login(
        needs_setup,
        auth::password_mode(&st),
        !st.cfg.ip_mode,
        next.as_deref(),
        proxy::base_host(&st),
        confirm,
    )
    .into_response()
}

/// Your own passkeys (never the last one, unless you sign in by password), or, for an administrator, those of another profile.
/// The owner always keeps at least one.
async fn delete_passkey(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> Result<Redirect, Response> {
    let Some(me) = auth::current_profile(&st, &jar) else {
        return Err(Redirect::to("/login").into_response());
    };
    let password_mode = auth::password_mode(&st);
    let c = st.db.lock().unwrap();
    let keys = db::passkey_rows(&c);
    let Some(k) = keys.iter().find(|k| k.id == id) else {
        return Ok(Redirect::to("/security"));
    };
    // Signing in by password, with one set: the last passkey may go too.
    let spare = usize::from(password_mode && db::password_updated(&c, k.profile_id).is_some());
    let left = keys.iter().filter(|x| x.profile_id == k.profile_id).count() + spare;
    let mine = k.profile_id == me.id;
    let allowed = if mine || k.profile_id == db::OWNER {
        (mine || me.admin) && left > 1
    } else {
        me.admin
    };
    if allowed {
        let _ = db::delete_passkey(&c, id);
        db::audit(&c, &me.actor(), "passkey.delete", &k.name);
    }
    Ok(Redirect::to("/security"))
}

#[derive(Deserialize)]
struct NewProject {
    name: String,
    template: String,
    image: Option<String>,
    git_url: Option<String>,
    ports: Option<String>,
    service: Option<String>,
    volumes: Option<String>,
    web_port: Option<String>,
    /// "link:<project>" boxes checked: the projects to link it to.
    #[serde(flatten)]
    rest: HashMap<String, String>,
}

/// The containers listed before an action (start, stop, follow, take over…) may have
/// changed: the page it leads to lists them again (`docker::others`).
async fn forget_listing_after_action(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let action = !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    let res = next.run(req).await;
    if action {
        docker::forget_listing();
    }
    res
}

fn bad(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, msg.into()).into_response()
}

async fn create_project(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(f): Form<NewProject>,
) -> Result<Response, Response> {
    let who = auth::require_admin(&st, &jar)?;
    let back = |e: String| {
        let q = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("err", &e)
            .append_pair("name", &f.name)
            .append_pair("template", &f.template)
            .append_pair("image", f.image.as_deref().unwrap_or(""))
            .append_pair("git_url", f.git_url.as_deref().unwrap_or(""))
            .append_pair("ports", f.ports.as_deref().unwrap_or(""))
            .append_pair("service", if f.service.is_some() { "1" } else { "" })
            .append_pair("volumes", f.volumes.as_deref().unwrap_or(""))
            .append_pair("web_port", f.web_port.as_deref().unwrap_or(""))
            .finish();
        Redirect::to(&format!("/projects/new?{q}")).into_response()
    };
    let ports = ops::parse_ports(f.ports.as_deref().unwrap_or("")).map_err(back)?;
    let web_port = opt_num::<u16>(f.web_port.as_deref().unwrap_or("")).map_err(back)?;
    let (id, title) = ops::project_ident(&st, &f.name).map_err(back)?;
    let np = ops::NewProject {
        name: id.clone(),
        title: ops::title_for(&id, &title),
        template: f.template.clone(),
        image: f.image.clone(),
        git_url: f.git_url.clone(),
        ports,
        service: f.service.is_some(),
        volumes: f.volumes.clone().unwrap_or_default(),
        web_port,
        links: f
            .rest
            .keys()
            .filter_map(|k| k.strip_prefix("link:").map(String::from))
            .collect(),
        alias: None,
        command: Vec::new(),
        entrypoint: Vec::new(),
        batch: Vec::new(),
        env: Default::default(),
        build: None,
        stack: None,
    };
    let p = ops::create(&st, np, &who.actor()).await.map_err(back)?;
    Ok(Redirect::to(&format!("/projects/{}", p.name)).into_response())
}

/// Where a form action returns: its `back` field if it's a local path, else the project.
fn back_to(form: &HashMap<String, String>, name: &str) -> String {
    form.get("back")
        // "/\\evil.example" is read as "//evil.example" by browsers.
        .filter(|b| b.starts_with('/') && !b.starts_with("//") && !b.contains('\\'))
        .cloned()
        .unwrap_or_else(|| format!("/projects/{name}"))
}

/// Appends `?err=…` (or `&err=…`) before any `#fragment`.
pub(crate) fn with_param(url: &str, key: &str, value: &str) -> String {
    let (path, frag) = url
        .split_once('#')
        .map(|(p, f)| (p, format!("#{f}")))
        .unwrap_or((url, String::new()));
    let sep = if path.contains('?') { '&' } else { '?' };
    let v: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    format!("{path}{sep}{key}={v}{frag}")
}

/// Empty field = None (use the default), otherwise it must parse.
pub(crate) fn opt_num<T: std::str::FromStr>(s: &str) -> Result<Option<T>, String> {
    let s = s.trim();
    if s.is_empty() {
        Ok(None)
    } else {
        s.parse()
            .map(Some)
            .map_err(|_| format!("valeur invalide : {s}"))
    }
}

/// One action on several projects from the projects page. Same rights as one by one:
/// "manage" for each project, administrator to delete.
async fn bulk_action(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Redirect, Response> {
    let Some(who) = auth::current_profile(&st, &jar) else {
        return Err(Redirect::to("/login").into_response());
    };
    let get = |k: &str| {
        form.iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    let back = Some(get("back"))
        .filter(|b| b.starts_with("/projects") && !b.starts_with("//"))
        .unwrap_or("/projects")
        .to_string();
    let names: Vec<String> = form
        .iter()
        .filter(|(k, _)| k == "names")
        .map(|(_, v)| v.clone())
        .collect();
    let action = get("action").to_string();
    let keep_data = !get("keep_data").is_empty();
    // « Regrouper »: the form that makes a project of the selected containers.
    if action == "regroup" {
        let q = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(names.iter().map(|n| ("names", n)))
            .finish();
        return Ok(Redirect::to(&format!("/stacks/new?{q}")));
    }
    // A project of several containers selected: its own actions, for all its containers.
    let (stack_names, names): (Vec<String>, Vec<String>) = {
        let c = st.db.lock().unwrap();
        names
            .into_iter()
            .partition(|n| db::get_stack(&c, n).is_some())
    };
    let mut stack_errors = Vec::new();
    let mut stack_ok = 0;
    for s in &stack_names {
        let res = if !who.manages(s) {
            Err("pas le droit".to_string())
        } else {
            match action.as_str() {
                "start" => stacks::action(&st, s, stacks::Action::Start, &who.actor()).await,
                "stop" => stacks::action(&st, s, stacks::Action::Stop, &who.actor()).await,
                "restart" => stacks::action(&st, s, stacks::Action::Restart, &who.actor()).await,
                "delete" if who.admin => stacks::delete(&st, s, keep_data, &who.actor()).await,
                "delete" => Err("pas le droit".to_string()),
                _ => Err("action impossible sur un projet de plusieurs conteneurs : fais-la depuis chaque conteneur".to_string()),
            }
        };
        match res {
            Ok(()) => stack_ok += 1,
            Err(e) => stack_errors.push(format!("{s} : {e}")),
        }
    }
    let label = match action.as_str() {
        "start" => "démarré",
        "stop" => "arrêté",
        "restart" => "redémarré",
        "rebuild" => "recréé",
        "delete" if who.admin => "supprimé",
        "delete" => {
            return Ok(Redirect::to(&with_param(
                &back,
                "err",
                "Seul un administrateur peut supprimer des projets.",
            )))
        }
        _ => return Ok(Redirect::to(&with_param(&back, "err", "Action inconnue."))),
    };
    if names.is_empty() && stack_names.is_empty() {
        return Ok(Redirect::to(&with_param(
            &back,
            "err",
            "Aucun projet sélectionné.",
        )));
    }
    let change = |a: &str| match a {
        "start" => ops::Change::Start,
        "stop" => ops::Change::Stop,
        "restart" => ops::Change::Restart,
        "rebuild" => ops::Change::Rebuild,
        _ => ops::Change::Delete { keep_data },
    };
    let actor = who.actor();
    let results = futures_util::future::join_all(names.iter().map(|n| {
        let (st, who, actor, c) = (&st, &who, &actor, change(&action));
        async move {
            if !who.manages(n) {
                return Err(format!("{n} : pas le droit"));
            }
            ops::apply(st, n, c, actor)
                .await
                .map_err(|e| format!("{n} : {e}"))
        }
    }))
    .await;
    let mut errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    let ok = names.len() - errors.len() + stack_ok;
    errors.extend(stack_errors);
    let mut url = back;
    if ok > 0 {
        url = with_param(
            &url,
            "ok",
            &format!(
                "{ok} projet{s} {label}{s}.",
                s = if ok > 1 { "s" } else { "" }
            ),
        );
    }
    if !errors.is_empty() {
        url = with_param(&url, "err", &errors.join(" · "));
    }
    Ok(Redirect::to(&url))
}

/// POST on the Volumes tab's own URL: the "volumes" action.
async fn volumes_action(
    st: State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    form: Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    project_action(st, jar, Path((name, "volumes".to_string())), form).await
}

async fn project_action(
    State(st): State<AppState>,
    jar: CookieJar,
    Path((name, action)): Path<(String, String)>,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    // Deleting is for administrators; everything else changes the project and needs "manage".
    let need = if action == "delete" {
        None
    } else {
        Some(auth::Need::Manage)
    };
    let who = match need {
        Some(n) => auth::require_project(&st, &jar, &name, n)?,
        None => {
            auth::require_project(&st, &jar, &name, auth::Need::See)?;
            auth::require_admin(&st, &jar)?
        }
    };
    let back = back_to(&form, &name);
    let field = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    let fail = |e: String| Redirect::to(&with_param(&back, "err", &e));
    // The game server's own gate container (`portguard::front`): administrators.
    if action == "gate-front" {
        if !who.admin {
            return Ok(fail("Réservé aux administrateurs.".into()));
        }
        let on = field("on") == "1";
        let kind = if on {
            match portguard::front::guess(&st, &name).await {
                Some(k) => Some(k),
                None => {
                    return Ok(fail(
                        "Ce serveur n'est pas derrière la porte : mets online-mode=false dans son server.properties.".into(),
                    ))
                }
            }
        } else {
            None
        };
        {
            let c = st.db.lock().unwrap();
            if let Err(e) = portguard::front::set(&c, &name, kind) {
                return Ok(fail(format!("{e:#}")));
            }
            db::audit(
                &c,
                &who.actor(),
                if on {
                    "gate-front-on"
                } else {
                    "gate-front-off"
                },
                &name,
            );
        }
        portguard::reconcile(&st).await;
        let done = if on {
            "Porte dans le projet activée."
        } else {
            "Porte dans le projet retirée."
        };
        return Ok(Redirect::to(&with_param(&back, "ok", done)));
    }
    // Updates from GitHub (`gitwatch`): who manages the container.
    if let Some(what) = action.strip_prefix("git-") {
        let p = ops::load(&st, &name).map_err(|e| fail(e).into_response())?;
        if gitwatch::origin(&p).is_none() {
            return Ok(fail("Ce conteneur ne vient pas d'un dépôt Git.".into()));
        }
        let done = match what {
            "auto" => {
                let on = field("on") == "1";
                if let Err(e) = gitwatch::set_auto(&st.db.lock().unwrap(), &name, on) {
                    return Ok(fail(e.to_string()));
                }
                if on {
                    gitwatch::learn(&st, &p).await;
                }
                if on {
                    "Mise à jour automatique activée : DevHub suit la branche."
                } else {
                    "Mise à jour automatique désactivée."
                }
            }
            "secret" => {
                if let Err(e) = gitwatch::new_secret(&st.db.lock().unwrap(), &name) {
                    return Ok(fail(e.to_string()));
                }
                "Nouveau secret : remplace-le dans le webhook sur GitHub."
            }
            "update" | "rollback" => {
                let why = if what == "update" {
                    gitwatch::Why::Manual
                } else {
                    gitwatch::Why::Rollback
                };
                if let Err(e) = gitwatch::spawn(&st, p, why) {
                    return Ok(fail(e));
                }
                if what == "update" {
                    "Mise à jour lancée : l'ancienne version tourne jusqu'à ce que la nouvelle soit prête."
                } else {
                    "Retour à la version précédente lancé."
                }
            }
            _ => return Ok(fail("action inconnue".into())),
        };
        db::audit(
            &st.db.lock().unwrap(),
            &who.actor(),
            &format!("project.git-{what}"),
            &name,
        );
        return Ok(Redirect::to(&with_param(&back, "ok", done)));
    }
    let change = match action.as_str() {
        "start" => ops::Change::Start,
        "stop" => ops::Change::Stop,
        "restart" => ops::Change::Restart,
        "rebuild" => ops::Change::Rebuild,
        "rotate-token" => ops::Change::RotateToken,
        "public" => ops::Change::SetPublic(true),
        "private" => ops::Change::SetPublic(false),
        "toggle-public" => {
            let p = ops::load(&st, &name).map_err(|e| fail(e).into_response())?;
            ops::Change::SetPublic(!p.public)
        }
        "pin" => ops::Change::Pin(true),
        "rename" => ops::Change::Rename(field("name").trim().to_ascii_lowercase()),
        "describe" => ops::Change::Describe(field("description").to_string()),
        "title" => ops::Change::Title(field("title").to_string()),
        "color" => ops::Change::Color(
            field("hue")
                .trim()
                .parse()
                .map_err(|_| fail("couleur invalide".into()).into_response())?,
        ),
        "icon" => ops::Change::Icon(
            Some(field("icon").trim())
                .filter(|i| !i.is_empty())
                .map(String::from),
        ),
        "autostart" => ops::Change::Autostart(field("on") == "1"),
        "auto-domain" => ops::Change::AutoDomain(field("on") == "1"),
        // Mounting the server's Docker gives the project the whole server: the owner only.
        "docker-access" if !who.is_owner() => {
            return Ok(fail(
                "Seul le propriétaire peut donner accès à Docker du serveur.".into(),
            ))
        }
        // Giving it, a recent sign-in first (taking it back, never).
        "docker-access" if field("on") == "1" && !auth::recent(&st, &jar) => {
            return Ok(Redirect::to(&auth::confirm_url(&st, &back)))
        }
        "docker-access" => ops::Change::DockerAccess(field("on") == "1"),
        "launch" => ops::Change::Launch {
            service: field("mode") == "service",
        },
        // Linking gives this project access to the other one's ports: it must be one the
        // profile sees.
        "link" => {
            let target = field("target").trim().to_string();
            if !who.sees(&target) {
                return Ok(fail("projet introuvable".into()));
            }
            ops::Change::Link {
                target,
                env: field("env") == "1",
            }
        }
        "unlink" => ops::Change::Unlink(field("target").trim().to_string()),
        "unpin" => ops::Change::Pin(false),
        "ports" => ops::Change::Ports(
            ops::parse_ports(field("ports")).map_err(|e| fail(e).into_response())?,
        ),
        // One port at a time from the Réseau tab: added to / removed from the current list.
        "port-add" | "port-remove" => {
            let current: Vec<String> = ops::load(&st, &name)
                .map_err(|e| fail(e).into_response())?
                .ports
                .iter()
                .map(|m| m.spec())
                .collect();
            let wanted = if action == "port-add" {
                let n = field("port").trim();
                let spec = match field("kind") {
                    "tcp" => format!("{n}/tcp"),
                    "udp" => format!("{n}/udp"),
                    _ => n.to_string(),
                };
                let mut v = current;
                v.push(spec);
                v
            } else {
                current.into_iter().filter(|s| s != field("spec")).collect()
            };
            match ops::parse_ports(&wanted.join(",")) {
                Ok(v) => ops::Change::Ports(v),
                Err(e) => {
                    return Ok(Redirect::to(&with_param(
                        &with_param(&back, "err", &e),
                        "port",
                        field("port"),
                    )))
                }
            }
        }
        "port-guard" => ops::Change::PortGuard {
            spec: field("spec").to_string(),
            on: field("on") == "1",
        },
        "env" => ops::Change::Env(ops::parse_env(field("env"))),
        "volumes" => ops::Change::Volumes(field("volumes").to_string()),
        // From the Fichiers tab: one more kept folder.
        "keep" => {
            let p = ops::load(&st, &name).map_err(|e| fail(e).into_response())?;
            let path = field("path").trim().trim_end_matches('/');
            ops::Change::Volumes(format!("{}\n{path}", ops::volumes_text(&p)))
        }
        // One variable at a time (the table's add / edit / delete); the same key replaces.
        "env-set" | "env-remove" => {
            let key = field("key").trim().to_string();
            if !ops::valid_env_key(&key) {
                return Ok(fail("Nom de variable invalide : lettres, chiffres et _ (sans commencer par un chiffre).".into()));
            }
            let mut env = ops::load(&st, &name)
                .map_err(|e| fail(e).into_response())?
                .env;
            if action == "env-set" {
                env.insert(key, field("value").to_string());
            } else {
                env.remove(&key);
            }
            ops::Change::Env(env)
        }
        "delete" => {
            if field("confirm") != name {
                return Ok(fail(format!(
                    "Tape exactement « {name} » pour confirmer la suppression."
                )));
            }
            ops::Change::Delete {
                keep_data: form.contains_key("keep_data"),
            }
        }
        "domain-add" => ops::Change::AddDomain {
            host: field("host").to_string(),
            port: field("port").parse().ok(),
        },
        "domain-remove" => ops::Change::RemoveDomain(field("host").to_string()),
        "resources" => ops::Change::Resources {
            memory_mb: opt_num(field("memory_mb")).map_err(|e| fail(e).into_response())?,
            cpus: opt_num(&field("cpus").replace(',', ".")).map_err(|e| fail(e).into_response())?,
        },
        _ => return Err(bad("action inconnue")),
    };
    if let ops::Change::Volumes(text) = &change {
        if let Err(e) = ops::volumes_allowed(&st, &who, &name, text) {
            return Ok(fail(e));
        }
    }
    let is_domain = action == "domain-add";
    let renamed = (action == "rename").then(|| field("name").trim().to_ascii_lowercase());
    // « Relever le plafond et appliquer »: a container of a project gets more than the
    // project's ceilings leave; they are raised just enough first (by who manages the
    // project), and put back if the container refuses its new limits.
    let mut raised = None;
    if let ops::Change::Resources { memory_mb, cpus } = &change {
        let stack = ops::load(&st, &name).ok().and_then(|p| p.stack);
        if let Some(s) = stack.filter(|_| field("raise") == "1") {
            if auth::require_project(&st, &jar, &s, auth::Need::Manage).is_err() {
                return Ok(fail(
                    "Seul qui gère le projet peut relever son plafond.".into(),
                ));
            }
            match stacks::raise_caps(&st, &s, &name, *memory_mb, *cpus, &who.actor()) {
                Ok(r) => raised = r.map(|r| (s, r)),
                Err(e) => return Ok(fail(e)),
            }
        }
    }
    let res = ops::apply(&st, &name, change, &who.actor()).await;
    if let (Err(_), Some((s, (before, _)))) = (&res, &raised) {
        let _ = stacks::set_caps(&st, s, before.0, before.1, &who.actor());
    }
    match res {
        Ok(()) => {
            // Shown as a toast by the page (actions are sent in the background).
            let done = match action.as_str() {
                "start" => format!("{name} démarré."),
                "stop" => format!("{name} arrêté."),
                "restart" => format!("{name} redémarré."),
                "rebuild" if ops::load(&st, &name).is_ok_and(|p| p.build.is_some()) => format!("{name} : reconstruction de l'image lancée."),
                "rebuild" => format!("{name} recréé."),
                "public" => format!("{name} est public."),
                "private" => format!("{name} est privé."),
                "delete" => format!("{name} supprimé."),
                "pin" => format!("{name} épinglé."),
                "unpin" => format!("{name} retiré des épinglés."),
                "resources" => match &raised {
                    Some((_, (_, after))) => format!(
                        "Ressources appliquées. Plafond du projet relevé à {}.",
                        web::stack_add::caps_text(*after)
                    ),
                    None => "Ressources appliquées.".into(),
                },
                "env" | "env-set" | "env-remove" => "Variables enregistrées, conteneur recréé.".into(),
                "volumes" => "Dossiers gardés enregistrés, conteneur redémarré.".into(),
                "keep" => format!("{} est maintenant gardé.", field("path").trim().trim_end_matches('/')),
                "ports" | "port-add" | "port-remove" => "Ports enregistrés, conteneur recréé.".into(),
                "port-guard" if field("on") == "1" => "Port privé : il faut une adresse ouverte depuis la page d'accès. Conteneur recréé.".into(),
                "port-guard" => "Port ouvert à tous, conteneur recréé.".into(),
                "domain-add" => "Sous-domaine ajouté.".into(),
                "domain-remove" => "Sous-domaine retiré.".into(),
                "launch" => "Mode de lancement changé, conteneur recréé.".into(),
                "rotate-token" => "Nouvelle URL MCP générée.".into(),
                "rename" => format!("Identifiant changé : {}.", renamed.as_deref().unwrap_or("")),
                "title" => "Nom enregistré.".into(),
                "describe" => "Description enregistrée.".into(),
                "color" => "Couleur enregistrée.".into(),
                "icon" => "Icône enregistrée.".into(),
                "autostart" if field("on") == "1" => "Démarrage automatique activé.".into(),
                "autostart" => "Démarrage automatique désactivé.".into(),
                "auto-domain" if field("on") == "1" => "Adresse automatique réactivée.".into(),
                "auto-domain" => "Adresse automatique désactivée.".into(),
                _ => String::new(),
            };
            // A renamed project lives at a new address: follow it.
            let back = match &renamed {
                Some(new) if *new != name => {
                    let old = format!("/projects/{name}");
                    match back.strip_prefix(&old) {
                        Some(rest) if rest.is_empty() || rest.starts_with(['/', '?', '#']) => {
                            format!("/projects/{new}{rest}")
                        }
                        _ => back,
                    }
                }
                _ => back,
            };
            Ok(Redirect::to(&if done.is_empty() {
                back
            } else {
                with_param(&back, "ok", &done)
            }))
        }
        // Keep what was typed so the field isn't emptied by the error.
        Err(e) if is_domain => Ok(Redirect::to(&with_param(
            &with_param(&back, "err", &e),
            "host",
            field("host"),
        ))),
        Err(e) => Ok(fail(e)),
    }
}
