//! The gate in the game's own project (« front »): a container of DevHub's image, on the game
//! server's network, that Docker publishes the game's public ports on. Every player comes in
//! through it; it asks DevHub whether their address is open (`CHECK`, on the control port
//! `CONTROL_PORT`), relays the open ones to the game server and sends the others to DevHub's
//! portal. DevHub's portal only authenticates: the game itself never goes through DevHub, and
//! if DevHub is down, the addresses already open still come in until their access ends
//! (choice of Mathéo), from the front's own memory of the answers (`Control`).
//!
//! Turned on per game container by the setting `gate_front:<container>` (`bedrock`, `java` or
//! `plain`, `enabled`); the fronts follow the projects every 15 s (`reconcile`, with the
//! private ports' listeners). In the container, `devhub gate-front --kind <kind> --upstream
//! <host:port> --listen <port>` (`run`): Bedrock is the gate's program (`devhub-bedrock-gate
//! -front`), Java and `plain` a relay by address in DevHub itself.
//!
//! Control lines, one per connection, from a private address only, each starting with the
//! front's own secret (`DEVHUB_GATE_SECRET`, kept in the setting `gate_secret:<front>`):
//! `<secret> CHECK <ip>` → `OPEN <end, unix>` or `CLOSED <portal host:port>`;
//! `<secret> LOGOUT <ip>` → `OK` (the address's access closes).

use crate::{db, docker, AppState};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// DevHub's control port for the fronts, on every interface of the server (the fronts reach
/// it by the Docker host's address); only private addresses with a front's secret get an
/// answer.
pub const CONTROL_PORT: u16 = 47134;
/// Where a front finds DevHub: its Docker host (`host-gateway`).
const HOST_ALIAS: &str = "host.docker.internal";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Bedrock,
    Java,
    /// Any TCP protocol: the open addresses are relayed, the others cut.
    Plain,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s.trim() {
            "bedrock" => Some(Kind::Bedrock),
            "java" => Some(Kind::Java),
            "plain" => Some(Kind::Plain),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bedrock => "bedrock",
            Kind::Java => "java",
            Kind::Plain => "plain",
        }
    }
}

/// The front of a game container: `devhub-<project>_gate` (an underscore, which no project
/// name has, so that no project's container can take that name).
pub fn front_name(container: &str) -> String {
    format!("{}_gate", docker::container_name(container))
}

fn kind_key(container: &str) -> String {
    format!("gate_front:{container}")
}

fn secret_key(front: &str) -> String {
    format!("gate_secret:{front}")
}

/// The kind of front a game container has, if it has one.
pub fn enabled(c: &rusqlite::Connection, container: &str) -> Option<Kind> {
    db::setting(c, &kind_key(container)).and_then(|v| Kind::parse(&v))
}

/// The kind of front a game container would get: Bedrock or Java behind the gate (its only
/// setting, `online-mode=false`), else none.
pub async fn guess(st: &AppState, container: &str) -> Option<Kind> {
    if super::gate::fronts(st, container).await {
        Some(Kind::Bedrock)
    } else if super::gate::java_front(st, container).await.is_some() {
        Some(Kind::Java)
    } else {
        None
    }
}

/// Turns a game container's front on (with its kind) or off; `portguard::reconcile` then
/// gives its ports to the front, or back to DevHub.
pub fn set(c: &rusqlite::Connection, container: &str, kind: Option<Kind>) -> anyhow::Result<()> {
    db::set_setting(c, &kind_key(container), kind.map(Kind::as_str))
}

/// Port of DevHub's portal for refused players of a kind (`CLOSED <host:port>`).
pub fn portal_port(kind: Kind) -> u16 {
    let (var, default) = match kind {
        Kind::Bedrock => ("DEVHUB_BEDROCK_PORTAL_PORT", 19141),
        Kind::Java | Kind::Plain => ("DEVHUB_JAVA_PORTAL_PORT", 25560),
    };
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// What a front is made of: its container is made again when this changes.
#[derive(Clone, PartialEq, Debug)]
pub struct Spec {
    pub container: String,
    pub unit: String,
    pub kind: Kind,
    /// The game server's port on its network (the first listened port).
    pub upstream: u16,
    /// Published on the front, as they were on the game server: (host, container, udp).
    pub ports: Vec<(u16, u16, bool)>,
}

impl Spec {
    fn listen(&self) -> u16 {
        self.ports.first().map_or(self.upstream, |p| p.1)
    }
    /// A short print of what the front runs, in a label: compared at each pass.
    fn print(&self, image: &str) -> String {
        let ports: Vec<String> = self
            .ports
            .iter()
            .map(|(h, c, u)| format!("{h}:{c}/{}", if *u { "udp" } else { "tcp" }))
            .collect();
        format!(
            "{}|{}|{}|{}|{}",
            image,
            self.kind.as_str(),
            self.upstream,
            self.unit,
            ports.join(",")
        )
    }
}

/// The fronts the projects want: the game containers with a front turned on and listened
/// ports (« Connexion demandée », or open to all behind the gate).
pub fn specs(c: &rusqlite::Connection, projects: &[db::Project]) -> Vec<Spec> {
    projects
        .iter()
        .filter_map(|p| {
            let kind = enabled(c, &p.name)?;
            let ports: Vec<(u16, u16, bool)> = p
                .ports
                .iter()
                .filter(|m| m.is_public() && m.listened())
                .map(|m| (m.host, m.container, m.udp))
                .collect();
            let upstream = ports.first()?.1;
            Some(Spec {
                container: p.name.clone(),
                unit: super::access_unit(p),
                kind,
                upstream,
                ports,
            })
        })
        .collect()
}

/// The game containers whose ports their front holds: DevHub doesn't listen on them.
pub fn fronted(
    c: &rusqlite::Connection,
    projects: &[db::Project],
) -> std::collections::HashSet<String> {
    specs(c, projects)
        .into_iter()
        .map(|s| s.container)
        .collect()
}

/// The secret of a front, made once and kept (a front made again keeps its secret).
fn secret_for(st: &AppState, front: &str) -> String {
    let c = st.db.lock().unwrap();
    if let Some(s) = db::setting(&c, &secret_key(front)) {
        return s;
    }
    let s = crate::random_token(24);
    let _ = db::set_setting(&c, &secret_key(front), Some(&s));
    s
}

/// The fronts DevHub made, by name, with their print.
async fn existing(st: &AppState) -> HashMap<String, String> {
    let Ok(list) = st
        .docker
        .list_containers(Some(bollard::query_parameters::ListContainersOptions {
            all: true,
            filters: Some(HashMap::from([(
                "label".to_string(),
                vec!["devhub.role=gate-front".to_string()],
            )])),
            ..Default::default()
        }))
        .await
    else {
        return HashMap::new();
    };
    list.into_iter()
        .filter_map(|c| {
            let name = c.names?.first()?.trim_start_matches('/').to_string();
            let print = c
                .labels
                .and_then(|l| l.get("devhub.gate-print").cloned())
                .unwrap_or_default();
            Some((name, print))
        })
        .collect()
}

/// Keeps one front per game container that wants one, made from DevHub's own image, and
/// removes the others. Called with the private ports' listeners (`portguard::reconcile`),
/// after they let go of the ports the fronts take.
pub async fn reconcile(st: &AppState) {
    let wanted = {
        let c = st.db.lock().unwrap();
        specs(&c, &db::list_projects(&c).unwrap_or_default())
    };
    let have = existing(st).await;
    if wanted.is_empty() && have.is_empty() {
        return;
    }
    let image = match crate::updater::own_image(st).await {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!("porte dans le projet : image de DevHub introuvable ({e:#})");
            return;
        }
    };
    let names: Vec<String> = wanted.iter().map(|s| front_name(&s.container)).collect();
    for (name, _) in have.iter().filter(|(n, _)| !names.contains(n)) {
        remove(st, name).await;
        tracing::info!("porte dans le projet : {name} retirée");
    }
    for spec in &wanted {
        let name = front_name(&spec.container);
        let print = spec.print(&image);
        if have.get(&name) == Some(&print) {
            let _ = st.docker.start_container(&name, None).await;
            continue;
        }
        let secret = secret_for(st, &name);
        match create(st, spec, &image, &print, &secret).await {
            Ok(()) => tracing::info!("porte dans le projet : {name} lancée"),
            Err(e) => tracing::warn!("porte dans le projet : {name} impossible ({e:#})"),
        }
    }
}

async fn remove(st: &AppState, name: &str) {
    let _ = st
        .docker
        .remove_container(
            name,
            Some(bollard::query_parameters::RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
}

/// The command a front runs, as `run` reads it.
pub fn command(spec: &Spec) -> Vec<String> {
    vec![
        "gate-front".into(),
        "--kind".into(),
        spec.kind.as_str().into(),
        "--upstream".into(),
        format!("{}:{}", spec.container, spec.upstream),
        "--listen".into(),
        spec.listen().to_string(),
    ]
}

async fn create(
    st: &AppState,
    spec: &Spec,
    image: &str,
    print: &str,
    secret: &str,
) -> anyhow::Result<()> {
    use bollard::models::{
        ContainerCreateBody, HostConfig, PortBinding, RestartPolicy, RestartPolicyNameEnum,
    };
    let name = front_name(&spec.container);
    remove(st, &name).await;
    let net = docker::network_name(&spec.container);
    docker::ensure_network(&st.docker, &net).await?;
    let mut exposed = Vec::new();
    let mut bindings = HashMap::new();
    for (host, port, udp) in &spec.ports {
        let key = format!("{port}/{}", if *udp { "udp" } else { "tcp" });
        exposed.push(key.clone());
        bindings.insert(
            key,
            Some(vec![PortBinding {
                host_ip: Some("0.0.0.0".into()),
                host_port: Some(host.to_string()),
            }]),
        );
    }
    let labels = HashMap::from([
        ("devhub.role".to_string(), "gate-front".to_string()),
        ("devhub.gate-for".to_string(), spec.container.clone()),
        ("devhub.gate-print".to_string(), print.to_string()),
    ]);
    let mut env = vec![
        format!("DEVHUB_GATE_SECRET={secret}"),
        format!("DEVHUB_CONTROL={HOST_ALIAS}:{CONTROL_PORT}"),
        format!("DEVHUB_GATE_UNIT={}", spec.unit),
        // Not the panel: no installer, no setup (`install::bare_container`).
        "DEVHUB_ROLE=gate-front".to_string(),
        format!("DEVHUB_ORIGIN={}", st.cfg.origin),
    ];
    if spec.kind == Kind::Bedrock {
        // Announced to the players (WebRTC), the gate's own identity, the QR codes' width.
        let ip = super::gate::public_ip(st)
            .await
            .ok_or_else(|| anyhow::anyhow!("adresse IPv4 publique inconnue"))?;
        let key = super::gate::key_pem(st)
            .ok_or_else(|| anyhow::anyhow!("clé de la porte Bedrock pas encore faite"))?;
        env.push(format!("DEVHUB_PUBLIC_IP={ip}"));
        env.push(format!("DEVHUB_GATE_KEY={key}"));
        env.push(format!("DEVHUB_GATE_QR={}", super::gate::qr_width(st)));
    }
    if spec.kind == Kind::Java {
        // What the Java proxy needs to know of the server (read here: the front can't).
        let forward = super::gate::java_front(st, &spec.container).await == Some(true);
        env.push(format!("DEVHUB_JAVA_FORWARD={}", u8::from(forward)));
        if let Some(p) = super::gate::java_pack(st, &spec.container).await {
            env.push(format!("DEVHUB_JAVA_PACK={}", p.properties()));
        }
    }
    let cfg = ContainerCreateBody {
        image: Some(image.to_string()),
        cmd: Some(command(spec)),
        env: Some(env),
        labels: Some(labels),
        exposed_ports: Some(exposed),
        host_config: Some(HostConfig {
            network_mode: Some(net),
            port_bindings: Some(bindings),
            extra_hosts: Some(vec![format!("{HOST_ALIAS}:host-gateway")]),
            memory: Some(256 * 1024 * 1024),
            nano_cpus: Some(1_000_000_000),
            pids_limit: Some(512),
            init: Some(true),
            security_opt: Some(vec!["no-new-privileges".into()]),
            cap_drop: Some(vec!["ALL".into()]),
            restart_policy: Some(RestartPolicy {
                name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    st.docker
        .create_container(
            Some(bollard::query_parameters::CreateContainerOptions {
                name: Some(name.clone()),
                ..Default::default()
            }),
            cfg,
        )
        .await?;
    st.docker.start_container(&name, None).await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// DevHub's side of the control port.

/// Fronts by secret, refreshed from the settings when a secret isn't known yet.
static SECRETS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// The front's game container for a secret.
fn front_of(st: &AppState, secret: &str) -> Option<String> {
    if secret.len() < 16 {
        return None;
    }
    if let Some(c) = SECRETS.lock().unwrap().get(secret) {
        return Some(c.clone());
    }
    let c = st.db.lock().unwrap();
    let projects = db::list_projects(&c).unwrap_or_default();
    let found = specs(&c, &projects).into_iter().find_map(|s| {
        let known = db::setting(&c, &secret_key(&front_name(&s.container)))?;
        (known == secret).then_some(s.container)
    })?;
    SECRETS
        .lock()
        .unwrap()
        .insert(secret.to_string(), found.clone());
    Some(found)
}

/// Whether a control connection may come from there: the fronts are on Docker's private
/// networks (or the server itself), never on a public address.
pub fn private_peer(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// The answer to a front's control line (see the module's doc). Other verbs are added here.
pub fn answer(st: &AppState, line: &str) -> String {
    let mut words = line.split_whitespace();
    let (Some(secret), Some(verb)) = (words.next(), words.next()) else {
        return "ERR".into();
    };
    let Some(container) = front_of(st, secret) else {
        return "ERR".into();
    };
    let Some(ip) = words.next().and_then(|w| w.parse::<IpAddr>().ok()) else {
        return "ERR".into();
    };
    let ip = ip.to_canonical();
    let (t, kind) = {
        let c = st.db.lock().unwrap();
        let Some(p) = db::get_project(&c, &container).ok().flatten() else {
            return "ERR".into();
        };
        let Some(spec) = specs(&c, std::slice::from_ref(&p)).pop() else {
            return "ERR".into();
        };
        let t = super::Target {
            container: p.name.clone(),
            container_port: spec.upstream,
            unit: spec.unit.clone(),
            mysql: false,
            // « Ouvert à tous »: every address comes in (the gate still checks the account).
            everyone: p
                .ports
                .iter()
                .any(|m| m.is_public() && m.everyone && !m.guarded),
        };
        (t, spec.kind)
    };
    let key = super::ip_key(ip);
    match verb {
        "CHECK" => {
            let until = db::port_access_until(&st.db.lock().unwrap(), &key, &t.unit)
                .or_else(|| t.everyone.then(|| db::now() + 24 * 3600));
            match until {
                Some(end) => format!("OPEN {end}"),
                None => {
                    let host = st.cfg.domain.trim();
                    format!("CLOSED {host}:{}", portal_port(kind))
                }
            }
        }
        // "LOGOUT <ip> [code]": the address's access closes, the portal's link stays valid.
        "LOGOUT" => {
            if let Some(code) = words.next() {
                super::renew_code(code, ip, &t.unit);
            }
            let c = st.db.lock().unwrap();
            if db::port_access_close(&c, &key, &t.unit) {
                db::audit(
                    &c,
                    "joueur (/logout)",
                    "port-access-revoke",
                    &format!("{} ← {key}", t.unit),
                );
            }
            "OK".into()
        }
        // Bedrock's form: the message with the portal's link and QR code, and its age (the
        // same code for a game that comes back), or a new one (FRESH).
        "MESSAGE" | "FRESH" => {
            let (message, age) = if verb == "FRESH" {
                (super::fresh_message(st, ip, &t), 0)
            } else {
                if !super::lets_in(st, ip, &t) {
                    super::note_refused(&t.unit, ip);
                }
                let r = super::refusal(st, ip, &t);
                let age = r.watch.as_ref().map_or(0, |w| w.age);
                (super::reply::bedrock_disconnect(&r), age)
            };
            format!(
                "MESSAGE {age} {}",
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, message)
            )
        }
        // The Java front's portal (`front_java`).
        "REFUSAL" | "RENEW" => {
            super::front_answer(st, &t.unit, verb, ip).unwrap_or_else(|| "ERR".into())
        }
        _ => "ERR".into(),
    }
}

/// Listens for the fronts (once, with the private ports: DevHub on the server's network).
pub async fn listen(st: AppState) {
    let l = match TcpListener::bind(("0.0.0.0", CONTROL_PORT)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(
                "porte dans le projet : port de contrôle {CONTROL_PORT} indisponible ({e})"
            );
            return;
        }
    };
    loop {
        let Ok((s, peer)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if !private_peer(peer.ip()) {
            continue;
        }
        let st = st.clone();
        tokio::spawn(async move {
            let (r, mut w) = s.into_split();
            let mut line = String::new();
            let mut r = tokio::io::BufReader::new(r.take(512));
            if tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut line))
                .await
                .is_ok_and(|n| n.is_ok_and(|n| n > 0))
            {
                let reply = answer(&st, &line);
                let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
            }
        });
    }
}

// ---------------------------------------------------------------------------------------
// The front's side (in its container).

/// DevHub's verdict on an address.
#[derive(Clone, PartialEq, Debug)]
pub enum Verdict {
    /// Open until then (unix seconds).
    Open(i64),
    /// Closed: the portal to send the player to, when DevHub said it.
    Closed(Option<String>),
}

/// How a front asks DevHub, with the open addresses kept in memory: if DevHub doesn't
/// answer, an address already open still comes in until its access ends; no other does.
pub struct Control {
    addr: String,
    secret: String,
    open: Mutex<HashMap<IpAddr, i64>>,
}

impl Control {
    pub fn new(addr: impl Into<String>, secret: impl Into<String>) -> Control {
        Control {
            addr: addr.into(),
            secret: secret.into(),
            open: Mutex::new(HashMap::new()),
        }
    }

    /// From the front's variables (`DEVHUB_CONTROL`, `DEVHUB_GATE_SECRET`).
    pub fn from_env() -> anyhow::Result<Control> {
        let addr = std::env::var("DEVHUB_CONTROL")
            .unwrap_or_else(|_| format!("{HOST_ALIAS}:{CONTROL_PORT}"));
        let secret = std::env::var("DEVHUB_GATE_SECRET")
            .map_err(|_| anyhow::anyhow!("DEVHUB_GATE_SECRET manque"))?;
        Ok(Control::new(addr, secret))
    }

    /// One line to DevHub, its one-line answer (3 s at most).
    pub async fn ask(&self, verb: &str, rest: &str) -> Option<String> {
        let go = async {
            let mut s = TcpStream::connect(&self.addr).await.ok()?;
            let line = format!("{} {verb} {rest}\n", self.secret);
            s.write_all(line.as_bytes()).await.ok()?;
            let mut r = tokio::io::BufReader::new(s.take(64 * 1024));
            let mut out = String::new();
            r.read_line(&mut out).await.ok()?;
            let out = out.trim().to_string();
            (!out.is_empty() && out != "ERR").then_some(out)
        };
        tokio::time::timeout(Duration::from_secs(3), go)
            .await
            .ok()
            .flatten()
    }

    /// Whether an address comes in, from DevHub, else from the last answers.
    pub async fn check(&self, ip: IpAddr) -> Verdict {
        let answer = self.ask("CHECK", &ip.to_string()).await;
        self.verdict(ip, answer.as_deref(), now())
    }

    fn verdict(&self, ip: IpAddr, answer: Option<&str>, now: i64) -> Verdict {
        let mut open = self.open.lock().unwrap();
        open.retain(|_, end| *end > now);
        match answer {
            Some(a) if a.starts_with("OPEN") => {
                let end = a[4..].trim().parse().unwrap_or(now + 60);
                open.insert(ip, end);
                Verdict::Open(end)
            }
            Some(a) => {
                open.remove(&ip);
                let portal = a
                    .strip_prefix("CLOSED")
                    .map(str::trim)
                    .filter(|p| !p.is_empty());
                Verdict::Closed(portal.map(str::to_string))
            }
            // DevHub doesn't answer: the addresses open before stay open until their end.
            None => match open.get(&ip) {
                Some(end) => Verdict::Open(*end),
                None => Verdict::Closed(None),
            },
        }
    }

    /// Closes the address's access (« /logout »); forgotten here too.
    #[allow(dead_code)] // the Java and Bedrock fronts
    pub async fn logout(&self, ip: IpAddr) -> bool {
        self.open.lock().unwrap().remove(&ip);
        self.ask("LOGOUT", &ip.to_string()).await.as_deref() == Some("OK")
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `devhub gate-front --kind <kind> --upstream <host:port> --listen <port>`.
#[derive(Debug, PartialEq)]
pub struct Args {
    pub kind: Kind,
    pub upstream: String,
    pub listen: u16,
}

pub fn parse(argv: &[String]) -> Result<Args, String> {
    let mut kind = None;
    let mut upstream = None;
    let mut listen = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or_else(|| format!("{a} : valeur manquante"))?;
        match a.as_str() {
            "--kind" => kind = Some(Kind::parse(v).ok_or_else(|| format!("sorte inconnue : {v}"))?),
            "--upstream" => upstream = Some(v.clone()),
            "--listen" => listen = Some(v.parse().map_err(|_| format!("port invalide : {v}"))?),
            _ => return Err(format!("option inconnue : {a}")),
        }
    }
    Ok(Args {
        kind: kind.ok_or("--kind manque")?,
        upstream: upstream.ok_or("--upstream manque")?,
        listen: listen.ok_or("--listen manque")?,
    })
}

/// The front itself, in its container.
pub async fn run(a: Args) -> anyhow::Result<()> {
    let control = std::sync::Arc::new(Control::from_env()?);
    match a.kind {
        Kind::Bedrock => {
            // The gate's program, in front mode (`bedrock-gate/`).
            let err = exec(
                "devhub-bedrock-gate",
                &[
                    "-front".into(),
                    "-upstream".into(),
                    a.upstream.clone(),
                    "-listen".into(),
                    a.listen.to_string(),
                ],
            );
            anyhow::bail!("porte Bedrock introuvable ({err})")
        }
        Kind::Java => java(a).await,
        Kind::Plain => relay(a, control).await,
    }
}

/// The Java front: the gate's proxy (`front_java`), with what DevHub read of the server
/// when it made the container (`DEVHUB_JAVA_FORWARD`, `DEVHUB_JAVA_PACK`).
async fn java(a: Args) -> anyhow::Result<()> {
    use super::front_java::{self, Front};
    use super::reply::java::proxy;
    let control = front_java::Control::from_env()
        .ok_or_else(|| anyhow::anyhow!("DEVHUB_GATE_SECRET manque"))?;
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let front = Front {
        upstream: a.upstream.clone(),
        forward: env("DEVHUB_JAVA_FORWARD") == "1",
        pack: proxy::ServerPack::from_properties(&env("DEVHUB_JAVA_PACK")),
        control: std::sync::Arc::new(control),
        session: proxy::MOJANG.to_string(),
    };
    let l = match TcpListener::bind(("::", a.listen)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("0.0.0.0", a.listen)).await?,
    };
    front_java::run(l, std::sync::Arc::new(front)).await;
    Ok(())
}

#[cfg(unix)]
fn exec(program: &str, args: &[String]) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(program).args(args).exec()
}

#[cfg(not(unix))]
fn exec(_: &str, _: &[String]) -> std::io::Error {
    std::io::Error::other("unix seulement")
}

/// A TCP relay by address: open, the connection goes to the game server, and is cut when
/// the access ends (checked every 10 s); closed, it is cut at once.
async fn relay(a: Args, control: std::sync::Arc<Control>) -> anyhow::Result<()> {
    let l = match TcpListener::bind(("::", a.listen)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("0.0.0.0", a.listen)).await?,
    };
    tracing::info!("porte dans le projet : {} → {}", a.listen, a.upstream);
    let upstream = std::sync::Arc::new(a.upstream);
    loop {
        let (mut s, peer) = match l.accept().await {
            Ok(x) => x,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let control = control.clone();
        let upstream = upstream.clone();
        tokio::spawn(async move {
            let ip = peer.ip().to_canonical();
            if !matches!(control.check(ip).await, Verdict::Open(_)) {
                return;
            }
            let Ok(mut up) = TcpStream::connect(upstream.as_str()).await else {
                return;
            };
            let copy = tokio::io::copy_bidirectional(&mut s, &mut up);
            let watch = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    if !matches!(control.check(ip).await, Verdict::Open(_)) {
                        return;
                    }
                }
            };
            tokio::select! {
                _ = copy => {}
                _ = watch => {}
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_front_is_turned_on_and_off_by_its_setting() {
        let st = crate::compose::tests::state(":memory:");
        let c = st.db.lock().unwrap();
        assert_eq!(enabled(&c, "jj"), None);
        set(&c, "jj", Some(Kind::Java)).unwrap();
        assert_eq!(enabled(&c, "jj"), Some(Kind::Java));
        assert_eq!(enabled(&c, "other"), None);
        set(&c, "jj", None).unwrap();
        assert_eq!(enabled(&c, "jj"), None);
    }

    #[test]
    fn the_command_is_read_back() {
        let spec = Spec {
            container: "mc".into(),
            unit: "mc".into(),
            kind: Kind::Java,
            upstream: 25565,
            ports: vec![(25570, 25565, false)],
        };
        let a = parse(&command(&spec)[1..]).unwrap();
        assert_eq!(
            a,
            Args {
                kind: Kind::Java,
                upstream: "mc:25565".into(),
                listen: 25565
            }
        );
        assert!(parse(&["--kind".into(), "nope".into()]).is_err());
    }

    #[test]
    fn a_front_is_named_apart_from_every_project() {
        // A project can't have an underscore in its name: no container takes a front's.
        assert!(front_name("mc").ends_with("-mc_gate"));
        assert_ne!(front_name("mc"), docker::container_name("mc-gate"));
    }

    #[test]
    fn only_private_peers_reach_the_control_port() {
        assert!(private_peer("172.18.0.5".parse().unwrap()));
        assert!(private_peer("127.0.0.1".parse().unwrap()));
        assert!(private_peer("fd00::5".parse().unwrap()));
        assert!(!private_peer("203.0.113.9".parse().unwrap()));
        assert!(!private_peer("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn open_addresses_still_come_in_while_devhub_is_down() {
        let c = Control::new("127.0.0.1:1", "s");
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let other: IpAddr = "203.0.113.10".parse().unwrap();
        assert_eq!(c.verdict(ip, Some("OPEN 2000"), 1000), Verdict::Open(2000));
        // DevHub down: the open address stays open until its end, no other comes in.
        assert_eq!(c.verdict(ip, None, 1500), Verdict::Open(2000));
        assert_eq!(c.verdict(other, None, 1500), Verdict::Closed(None));
        assert_eq!(c.verdict(ip, None, 2000), Verdict::Closed(None));
        // Closed by DevHub: forgotten at once.
        assert_eq!(c.verdict(ip, Some("OPEN 3000"), 2000), Verdict::Open(3000));
        assert_eq!(
            c.verdict(ip, Some("CLOSED dev.example.com:25560"), 2100),
            Verdict::Closed(Some("dev.example.com:25560".into()))
        );
        assert_eq!(c.verdict(ip, None, 2200), Verdict::Closed(None));
    }

    #[test]
    fn a_port_open_to_all_stays_open_behind_its_front() {
        let st = crate::compose::tests::state(":memory:");
        let c = st.db.lock().unwrap();
        let mut p = crate::compose::tests::row("bedrock");
        p.ports = vec![db::PortMap {
            container: 19132,
            host: 19132,
            tcp: true,
            everyone: true,
            ..Default::default()
        }];
        db::save_project(&c, &p).unwrap();
        db::set_setting(&c, &kind_key("bedrock"), Some("bedrock")).unwrap();
        drop(c);
        let secret = secret_for(&st, &front_name("bedrock"));
        assert!(answer(&st, &format!("{secret} CHECK 203.0.113.9")).starts_with("OPEN "));
    }

    #[test]
    fn devhub_answers_a_front_by_its_secret_only() {
        let st = crate::compose::tests::state(":memory:");
        {
            let c = st.db.lock().unwrap();
            let mut p = crate::compose::tests::row("mc");
            p.ports = vec![db::PortMap {
                container: 25565,
                host: 25566,
                tcp: true,
                guarded: true,
                ..Default::default()
            }];
            db::save_project(&c, &p).unwrap();
            db::set_setting(&c, &kind_key("mc"), Some("java")).unwrap();
            assert!(fronted(&c, &[p]).contains("mc"));
        }
        let secret = secret_for(&st, &front_name("mc"));
        let ip = "203.0.113.9";
        assert_eq!(
            answer(&st, &format!("nope-nope-nope-nope CHECK {ip}")),
            "ERR"
        );
        assert!(answer(&st, &format!("{secret} CHECK {ip}")).starts_with("CLOSED "));
        let end = db::now() + 3600;
        let owner = db::Profile {
            id: 1,
            name: "owner".into(),
            admin: true,
            ..Default::default()
        };
        db::port_access_grant(
            &st.db.lock().unwrap(),
            ip,
            "mc",
            &db::Opener::profile(&owner),
            end,
        )
        .unwrap();
        assert_eq!(
            answer(&st, &format!("{secret} CHECK {ip}")),
            format!("OPEN {end}")
        );
        assert_eq!(answer(&st, &format!("{secret} LOGOUT {ip}")), "OK");
        assert!(answer(&st, &format!("{secret} CHECK {ip}")).starts_with("CLOSED "));
        // Bedrock's form: the message, then a new one, with their link.
        let m = answer(&st, &format!("{secret} MESSAGE {ip}"));
        let mut w = m.split(' ');
        assert_eq!(w.next(), Some("MESSAGE"));
        assert!(w.next().unwrap().parse::<u64>().is_ok());
        let text = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            w.next().unwrap(),
        )
        .unwrap();
        assert!(String::from_utf8(text).unwrap().contains("/a/"));
        assert!(answer(&st, &format!("{secret} FRESH {ip}")).starts_with("MESSAGE 0 "));
        assert_eq!(answer(&st, &format!("{secret} CHECK not-an-ip")), "ERR");
    }
}
