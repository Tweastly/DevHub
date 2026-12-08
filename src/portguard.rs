//! Private TCP/UDP ports (« Connexion demandée »). HTTP is private behind DevHub's sign-in
//! page; a raw port has no page, so it opens by address instead: Docker doesn't publish the
//! port, DevHub listens on its host port itself (it is on the server's network) and relays
//! to the container the connections of the addresses opened from the access page
//! (`web::access`, table `port_access`). Everyone else gets « connecte-toi sur … » in their
//! app's protocol when DevHub knows it (`reply`), with a link bound to the address they came
//! from: scanned with a phone on another network, it still opens the computer's address.
//! Nothing is installed on the server (no firewall rule): only DevHub's own sockets.

pub mod front_java;
mod gate;
mod qr;
pub mod usage;
pub use gate::udp_port as gate_udp_port;
pub mod reply;

use crate::{db, docker, AppState};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// DevHub can listen on the server's ports: on the server's network (its usual setup) or
/// outside Docker. In a container of its own network it can't.
pub fn supported(st: &AppState) -> bool {
    st.cfg.self_container.is_none() || st.cfg.host_network
}

/// What a private port opens: a project (or a container alone), the unit of access.
pub fn access_unit(p: &db::Project) -> String {
    p.stack.clone().unwrap_or_else(|| p.name.clone())
}

/// The address as access is given: an IPv4 address, or the /64 of an IPv6 one (its last half
/// changes every few hours on most connections).
pub fn ip_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Key {
    port: u16,
    udp: bool,
}

#[derive(Clone, PartialEq, Debug)]
struct Target {
    container: String,
    container_port: u16,
    unit: String,
    mysql: bool,
    /// « Ouvert à tous » on a game server behind the Bedrock gate (`PortMap.everyone`):
    /// every address comes in, the gate still checks the Xbox account.
    everyone: bool,
}

struct Listener {
    target: Arc<Mutex<Target>>,
    task: tokio::task::JoinHandle<()>,
}

static LISTENERS: LazyLock<tokio::sync::Mutex<HashMap<Key, Listener>>> =
    LazyLock::new(Default::default);
/// Ports DevHub couldn't take, warned about once.
static FAILED: LazyLock<Mutex<std::collections::HashSet<Key>>> = LazyLock::new(Default::default);

fn wanted(projects: &[db::Project]) -> HashMap<Key, Target> {
    let mut out = HashMap::new();
    for p in projects {
        for m in p.ports.iter().filter(|m| m.is_public() && m.listened()) {
            let mysql = p.template == "mariadb"
                || p.image.contains("mysql")
                || p.image.contains("mariadb")
                || m.container == 3306;
            out.insert(
                Key {
                    port: m.host,
                    udp: m.udp,
                },
                Target {
                    container: p.name.clone(),
                    container_port: m.container,
                    unit: access_unit(p),
                    mysql,
                    everyone: !m.guarded,
                },
            );
        }
    }
    out
}

/// Listens on exactly the private ports of the projects: lets go of the others (before Docker
/// publishes them again) and takes the new ones (once Docker has let them go).
pub async fn reconcile(st: &AppState) {
    sync(st, true).await
}

/// Only lets go of the ports no longer private, before Docker publishes them again (taking the
/// new ones would fail while Docker still holds them).
pub async fn release(st: &AppState) {
    sync(st, false).await
}

async fn sync(st: &AppState, take: bool) {
    if !supported(st) {
        return;
    }
    let projects = db::list_projects(&st.db.lock().unwrap()).unwrap_or_default();
    let want = wanted(&projects);
    let mut all = LISTENERS.lock().await;
    let gone: Vec<Key> = all
        .keys()
        .filter(|k| !want.contains_key(k))
        .cloned()
        .collect();
    for k in gone {
        if let Some(l) = all.remove(&k) {
            l.task.abort();
            let _ = l.task.await; // the socket is closed once the task is gone
            tracing::info!(
                "port {} {} : rendu à Docker",
                k.port,
                if k.udp { "udp" } else { "tcp" }
            );
        }
    }
    for (k, t) in want {
        if let Some(l) = all.get(&k) {
            *l.target.lock().unwrap() = t;
            continue;
        }
        if !take {
            continue;
        }
        let target = Arc::new(Mutex::new(t));
        let task = if k.udp {
            match bind_udp(k.port).await {
                Ok(s) => tokio::spawn(serve_udp(st.clone(), Arc::new(s), k.port, target.clone())),
                Err(e) => {
                    warn_once(&k, e);
                    continue;
                }
            }
        } else {
            match bind_tcp(k.port).await {
                Ok(l) => tokio::spawn(serve_tcp(st.clone(), l, target.clone())),
                Err(e) => {
                    warn_once(&k, e);
                    continue;
                }
            }
        };
        FAILED.lock().unwrap().remove(&k);
        tracing::info!(
            "port {} {} : gardé par DevHub (connexion demandée)",
            k.port,
            if k.udp { "udp" } else { "tcp" }
        );
        all.insert(k, Listener { target, task });
    }
}

fn warn_once(k: &Key, e: std::io::Error) {
    if FAILED.lock().unwrap().insert(k.clone()) {
        tracing::warn!(
            "port {} {} : DevHub ne peut pas l'écouter ({e}), nouvel essai plus tard",
            k.port,
            if k.udp { "udp" } else { "tcp" }
        );
    }
}

/// IPv6 and IPv4 on one socket (Linux's default), else IPv4 only.
async fn bind_tcp(port: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind(("::", port)).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind(("0.0.0.0", port)).await,
    }
}

async fn bind_udp(port: u16) -> std::io::Result<UdpSocket> {
    match UdpSocket::bind(("::", port)).await {
        Ok(s) => Ok(s),
        Err(_) => UdpSocket::bind(("0.0.0.0", port)).await,
    }
}

/// Keeps the listeners in step with the projects, and forgets old openings and links.
pub fn spawn(st: AppState) {
    let warm = st.clone();
    tokio::spawn(async move { gate::warm(&warm).await });
    usage::spawn();
    tokio::spawn(async move {
        loop {
            reconcile(&st).await;
            db::port_access_prune(&st.db.lock().unwrap());
            prune_codes();
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}

fn allowed(st: &AppState, ip: IpAddr, unit: &str) -> bool {
    // The server itself (DevHub's own port checks).
    ip.to_canonical().is_loopback() || db::port_access_ok(&st.db.lock().unwrap(), &ip_key(ip), unit)
}

/// The server's own public address, in UDP: the Bedrock gate, proxy of a game server that
/// announces that address (`SERVER_UDP_PORTS`), reaches it through DevHub's own port.
fn allowed_udp(st: &AppState, ip: IpAddr, unit: &str) -> bool {
    allowed(st, ip, unit) || gate::own_address(ip)
}

/// The QR code of a link as a picture, 8 pixels per module (the Bedrock gate's card).
pub fn qr_png(text: &str) -> Option<Vec<u8>> {
    qr::Qr::new(text, 2).map(|q| q.png_modules(8))
}

/// A Bedrock player's own text drawn by the gate (`gate::picture`).
pub async fn gate_picture(st: &AppState, kind: &str, text: &str) -> Option<Vec<u8>> {
    gate::picture(st, kind, text).await
}

/// Whether a container's game server is behind the Bedrock gate (`online-mode=false`).
pub async fn behind_gate(st: &AppState, container: &str) -> bool {
    gate::fronts(st, container).await
}

/// Whether an address comes in through a port: opened from the access page, or the port is
/// open to all (behind the Bedrock gate).
fn lets_in(st: &AppState, ip: IpAddr, t: &Target) -> bool {
    t.everyone || allowed(st, ip, &t.unit)
}

/// A connection under way stays while its address may still come in: it's cut once the
/// access expires or is taken back (checked every `RECHECK` seconds).
fn kept(st: &AppState, ip: IpAddr, t: &Target) -> bool {
    lets_in(st, ip, t)
}

const RECHECK: i64 = 10;

/// Resolves once the address's access ends (expired or taken back).
async fn revoked(st: AppState, ip: IpAddr, t: Target) {
    loop {
        tokio::time::sleep(Duration::from_secs(RECHECK as u64)).await;
        if !kept(&st, ip, &t) {
            return;
        }
    }
}

async fn upstream(st: &AppState, t: &Target, fresh: bool) -> Option<SocketAddr> {
    docker::container_address(&st.docker, &t.container, fresh)
        .await
        .map(|ip| SocketAddr::new(ip, t.container_port))
}

/// At most this many refused connections answered at once (port scanners, bots).
static REFUSING: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(64)));

async fn serve_tcp(st: AppState, l: TcpListener, target: Arc<Mutex<Target>>) {
    loop {
        let Ok((s, peer)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let t = target.lock().unwrap().clone();
        let st = st.clone();
        tokio::spawn(async move {
            let ip = peer.ip().to_canonical();
            // A Java game sent back by « Fermer »: « À bientôt ! » at its login.
            if leaving(ip, &t.unit) {
                let (s, first) = first_bytes(s).await;
                if let reply::Proto::MinecraftLogin { .. } = reply::sniff(&first) {
                    let text = LEAVING.lock().unwrap().remove(&(ip, t.unit.clone()));
                    if let Some((text, _)) = text {
                        tracing::info!("porte Java : « À bientôt ! » au retour après « Fermer »");
                        usage::java(reply::java::farewell_login(s, &first, &text)).await;
                        return;
                    }
                }
                // Anything else (the server list): as usual for this address.
                if allowed(&st, ip, &t.unit) {
                    return relay_tcp(st, s, ip, t, first).await;
                }
                let r = refusal(&st, ip, &t);
                answer_after(s, first, &r).await;
                return;
            }
            // A Java server behind the Java gate (offline, reachable only through it):
            // Java logins go through the gate's proxy (account checked, portal, /logout).
            if let Some(forward) = gate::java_front(&st, &t.container).await {
                let (s, first) = first_bytes(s).await;
                let open = allowed(&st, ip, &t.unit);
                if let reply::Proto::MinecraftLogin { .. } = reply::sniff(&first) {
                    if !open {
                        note_refused(&t.unit, ip);
                    }
                    return usage::java(java_proxy(st, s, first, ip, t, forward)).await;
                }
                if open {
                    return relay_tcp(st, s, ip, t, first).await;
                }
                note_refused(&t.unit, ip);
                let Ok(_permit) = REFUSING.clone().try_acquire_owned() else {
                    return;
                };
                let r = refusal(&st, ip, &t);
                answer_after(s, first, &r).await;
                return;
            }
            let fronted = gate::fronts(&st, &t.container).await;
            if lets_in(&st, ip, &t) {
                if !fronted && sent_back(ip, &t.unit) {
                    // A Java game sent back by the menu: its transfer, as a plain login.
                    let (s, first) = first_bytes(s).await;
                    let login = reply::java::as_login(first.clone());
                    tracing::info!(
                        "porte Java : retour après transfert sur le port {} ({} octets lus, {})",
                        t.container_port,
                        first.len(),
                        if login != first {
                            "transfert changé en connexion"
                        } else {
                            "pas un transfert"
                        }
                    );
                    let started = std::time::Instant::now();
                    relay_tcp(st, s, ip, t, login).await;
                    tracing::info!(
                        "porte Java : connexion au serveur terminée après {} s",
                        started.elapsed().as_secs()
                    );
                    return;
                }
                if !fronted {
                    return relay_tcp(st, s, ip, t, Vec::new()).await;
                }
                // A Bedrock server behind the gate: its joins go through the gate (Xbox
                // account checked there), the rest (the server list's GET) to the server.
                let (s, first) = first_bytes(s).await;
                if first.is_empty() || first.starts_with(b"GET ") {
                    return relay_tcp(st, s, ip, t, first).await;
                }
                // With the portal's message: « /logout » brings it back in the same connection.
                let ticket = gate::ticket(ip, &t);
                let r = refusal(&st, ip, &t);
                let message = reply::bedrock_disconnect(&r);
                let age = r.watch.as_ref().map_or(0, |w| w.age);
                gate::relay(&st, s, first, Some(&message), age, Some(&ticket)).await;
            } else {
                note_refused(&t.unit, ip);
                let Ok(_permit) = REFUSING.clone().try_acquire_owned() else {
                    return;
                };
                let r = refusal(&st, ip, &t);
                if let Ok(Ok(Some(h))) =
                    tokio::time::timeout(Duration::from_secs(10), reply::tcp(s, &r)).await
                {
                    if h.java {
                        // The menu, out of the refusal's 10 s (up to `java::WAIT`).
                        drop(_permit);
                        usage::java(reply::java::serve(h.stream, &h.first, &r)).await;
                        return;
                    }
                    // A Bedrock join: the gate lets the player in, then shows the message (and,
                    // for a server behind it, switches them to its world once they're open).
                    let ticket = fronted.then(|| gate::ticket(ip, &t));
                    let message = reply::bedrock_disconnect(&r);
                    let age = r.watch.as_ref().map_or(0, |w| w.age);
                    gate::relay(
                        &st,
                        h.stream,
                        h.first,
                        Some(&message),
                        age,
                        ticket.as_deref(),
                    )
                    .await;
                }
            }
        });
    }
}

/// Answers a refused connection whose first bytes were read: in 10 s at most, but a Java
/// game that gets the menu keeps it until `java::WAIT` (it was cut after 10 s).
async fn answer_after(s: TcpStream, first: Vec<u8>, r: &reply::Refusal) {
    if let Ok(Ok(Some(h))) =
        tokio::time::timeout(Duration::from_secs(10), reply::tcp_after(s, first, r)).await
    {
        if h.java {
            usage::java(reply::java::serve(h.stream, &h.first, r)).await;
        }
    }
}

/// A Java player of a server behind the Java gate: the gate's proxy, with what it needs
/// from DevHub for this address.
async fn java_proxy(
    st: AppState,
    s: TcpStream,
    first: Vec<u8>,
    ip: IpAddr,
    t: Target,
    forward: bool,
) {
    use reply::java::proxy;
    let (st1, t1) = (st.clone(), t.clone());
    let (st2, t2) = (st.clone(), t.clone());
    let (st3, t3) = (st.clone(), t.clone());
    let (st4, t4) = (st.clone(), t.clone());
    let door = proxy::Door {
        ip,
        open: Arc::new(move || allowed(&st1, ip, &t1.unit)),
        refusal: Arc::new(move || refusal(&st2, ip, &t2)),
        logout: Arc::new(move |r: &reply::Refusal| java_logout(&st3, ip, &t3, r)),
        backend: Arc::new(move || {
            let (st, t) = (st4.clone(), t4.clone());
            Box::pin(async move {
                match upstream(&st, &t, false).await {
                    Some(a) => Some(a),
                    None => upstream(&st, &t, true).await,
                }
            })
        }),
        forward,
        session: proxy::MOJANG.to_string(),
        pack: gate::java_pack(&st, &t.container).await,
    };
    tracing::info!(
        "porte Java (proxy) : connexion sur le port {}",
        t.container_port
    );
    proxy::serve(s, &first, door).await;
}

/// « /logout » typed in a Java game behind the gate: the address's access closes, the
/// portal's link stays valid.
fn java_logout(st: &AppState, ip: IpAddr, t: &Target, r: &reply::Refusal) {
    if let Some((_, code)) = r.link.rsplit_once("/a/") {
        renew_code(code, ip, &t.unit);
    }
    let c = st.db.lock().unwrap();
    if db::port_access_close(&c, &ip_key(ip), &t.unit) {
        db::audit(
            &c,
            "joueur (/logout)",
            "port-access-revoke",
            &format!("{} ← {}", t.unit, ip_key(ip)),
        );
    }
}

/// A game's own gate container (`front_java`) asking about an address, on the control
/// channel: the portal's message, a new link, or « /logout ». `words` follow the verb.
#[allow(dead_code)] // wired to the control channel of the gate containers next
fn front_answer(st: &AppState, t: &Target, verb: &str, words: &[&str]) -> Option<String> {
    let ip: IpAddr = words.first()?.parse::<IpAddr>().ok()?.to_canonical();
    match verb {
        "REFUSAL" => {
            let r = refusal(st, ip, t);
            let v = serde_json::json!({
                "link": r.link,
                "qr": r.qr,
                "lang": r.lang.code(),
                "age": r.watch.as_ref().map_or(0, |w| w.age),
            });
            Some(format!("REFUSAL {v}"))
        }
        "RENEW" => {
            let origin = st.cfg.origin.trim_end_matches('/');
            let code = new_code(ip, &t.unit, false)?;
            Some(format!(
                "RENEW {origin}/a/{code} {}",
                qr_text(origin, &code)
            ))
        }
        "LOGOUT" => {
            let code = words.get(1).copied().unwrap_or("-");
            let r = reply::Refusal {
                link: format!("/a/{code}"),
                qr: String::new(),
                mysql: false,
                lang: reply::Lang::default(),
                watch: None,
            };
            java_logout(st, ip, t, &r);
            Some("OK".to_string())
        }
        _ => None,
    }
}

/// What a client sends first (a game's request), read before choosing where it goes.
async fn first_bytes(mut s: TcpStream) -> (TcpStream, Vec<u8>) {
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; 4096];
    let n = match tokio::time::timeout(Duration::from_millis(2500), s.read(&mut buf)).await {
        Ok(Ok(n)) => n,
        _ => 0,
    };
    buf.truncate(n);
    (s, buf)
}

/// Relays a connection to the container; `first` was already read from the client.
async fn relay_tcp(st: AppState, mut s: TcpStream, ip: IpAddr, t: Target, first: Vec<u8>) {
    let mut up = None;
    for fresh in [false, true] {
        if let Some(addr) = upstream(&st, &t, fresh).await {
            if let Ok(Ok(c)) =
                tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await
            {
                up = Some(c);
                break;
            }
        }
    }
    let Some(mut up) = up else { return }; // container stopped: the client sees it closed
    if !first.is_empty()
        && tokio::io::AsyncWriteExt::write_all(&mut up, &first)
            .await
            .is_err()
    {
        return;
    }
    let _ = s.set_nodelay(true);
    let _ = up.set_nodelay(true);
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut s, &mut up) => {}
        _ = revoked(st, ip, t) => {}
    }
}

struct Session {
    up: UdpSocket,
    last: AtomicI64,
}

/// One upstream socket per client address, closed after two minutes without traffic.
async fn serve_udp(st: AppState, sock: Arc<UdpSocket>, port: u16, target: Arc<Mutex<Target>>) {
    let sessions: Arc<Mutex<HashMap<SocketAddr, Arc<Session>>>> = Default::default();
    let mut denied: HashMap<IpAddr, std::time::Instant> = HashMap::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            continue;
        };
        let data = &buf[..n];
        let found = sessions.lock().unwrap().get(&from).cloned();
        if let Some(s) = found {
            s.last.store(db::now(), Ordering::Relaxed);
            let _ = s.up.send(data).await;
            continue;
        }
        let ip = from.ip().to_canonical();
        let t = target.lock().unwrap().clone();
        let refused_lately = denied
            .get(&ip)
            .is_some_and(|at| at.elapsed() < Duration::from_secs(5));
        if !refused_lately
            && sessions.lock().unwrap().len() < 4096
            && (t.everyone || allowed_udp(&st, ip, &t.unit))
        {
            let Some(addr) = upstream(&st, &t, false).await else {
                continue;
            };
            let local: SocketAddr = if addr.is_ipv4() {
                "0.0.0.0:0".parse().unwrap()
            } else {
                "[::]:0".parse().unwrap()
            };
            let Ok(up) = UdpSocket::bind(local).await else {
                continue;
            };
            if up.connect(addr).await.is_err() {
                continue;
            }
            let s = Arc::new(Session {
                up,
                last: AtomicI64::new(db::now()),
            });
            let _ = s.up.send(data).await;
            sessions.lock().unwrap().insert(from, s.clone());
            tokio::spawn(udp_back(
                st.clone(),
                sock.clone(),
                sessions.clone(),
                from,
                s,
                t.clone(),
            ));
            continue;
        }
        if refused_lately {
            continue;
        }
        denied.retain(|_, at| at.elapsed() < Duration::from_secs(60));
        if denied.len() > 50_000 {
            denied.clear();
        }
        denied.insert(ip, std::time::Instant::now());
        note_refused(&t.unit, ip);
        // Bedrock's server list: the message as the server's name, at most every 5 s per
        // address (a forged sender can't turn DevHub into an amplifier). Nothing else is answered.
        if let Some(pong) = reply::raknet_pong(data, &refusal(&st, ip, &t), port) {
            let _ = sock.send_to(&pong, from).await;
        }
    }
}

async fn udp_back(
    st: AppState,
    sock: Arc<UdpSocket>,
    sessions: Arc<Mutex<HashMap<SocketAddr, Arc<Session>>>>,
    client: SocketAddr,
    s: Arc<Session>,
    t: Target,
) {
    let mut buf = vec![0u8; 65536];
    let mut checked = db::now();
    loop {
        match tokio::time::timeout(Duration::from_secs(15), s.up.recv(&mut buf)).await {
            Ok(Ok(n)) => {
                s.last.store(db::now(), Ordering::Relaxed);
                let _ = sock.send_to(&buf[..n], client).await;
            }
            Ok(Err(_)) => {} // ICMP "port unreachable" while the container restarts
            Err(_) => {}
        }
        let now = db::now();
        if now - s.last.load(Ordering::Relaxed) > 120 {
            break;
        }
        if now - checked >= RECHECK {
            checked = now;
            let ip = client.ip().to_canonical();
            if !kept(&st, ip, &t) && !gate::own_address(ip) {
                break;
            }
        }
    }
    sessions.lock().unwrap().remove(&client);
}

// ---------- Links of the refused ----------

/// A link handed to a refused address: who it opens, for a while.
#[derive(Clone, Debug)]
pub struct Code {
    pub ip: String,
    /// The address as it came (the key of an IPv6 one is its /64).
    pub shown: String,
    pub unit: String,
    pub at: i64,
}

const CODE_TTL: i64 = 30 * 60;
static CODES: LazyLock<Mutex<HashMap<String, Code>>> = LazyLock::new(Default::default);

fn prune_codes() {
    let now = db::now();
    CODES.lock().unwrap().retain(|_, c| now - c.at < CODE_TTL);
}

/// The link's code for this address and project: the same for a while (each retry of the
/// game shows the same QR code), a new one after. None when too many are out.
fn code_for(ip: IpAddr, unit: &str) -> Option<String> {
    new_code(ip, unit, true)
}

/// A link's code for this address and project; `reuse`: the one given a while ago if any
/// (else always a new one: the Bedrock gate's QR code that renews itself, `fresh_message`).
fn new_code(ip: IpAddr, unit: &str, reuse: bool) -> Option<String> {
    let key = ip_key(ip);
    let now = db::now();
    let mut codes = CODES.lock().unwrap();
    // The last one given (the Java menu renews its QR code: the newest is the one shown).
    if let Some((c, _)) = codes
        .iter()
        .filter(|(_, c)| reuse && c.ip == key && c.unit == unit && now - c.at < CODE_TTL / 2)
        .max_by_key(|(_, c)| c.at)
    {
        return Some(c.clone());
    }
    if codes.len() >= 10_000 {
        return None;
    }
    use rand::RngExt;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    let code: String = (0..6)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect();
    codes.insert(
        code.clone(),
        Code {
            ip: key,
            shown: ip.to_string(),
            unit: unit.to_string(),
            at: now,
        },
    );
    Some(code)
}

/// Keeps a link valid for a while more, for this address and project (the portal that
/// « /logout » brings back shows the QR code of the player's first entry).
pub fn renew_code(code: &str, ip: IpAddr, unit: &str) {
    let code = code.trim().to_ascii_uppercase();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return;
    }
    let key = ip_key(ip);
    let now = db::now();
    let mut codes = CODES.lock().unwrap();
    let full = codes.len() >= 10_000;
    match codes.get_mut(&code) {
        Some(c) if c.ip == key && c.unit == unit => c.at = now,
        Some(c) if now - c.at < CODE_TTL => {} // someone else's
        _ if !full => {
            codes.insert(
                code,
                Code {
                    ip: key,
                    shown: ip.to_string(),
                    unit: unit.to_string(),
                    at: now,
                },
            );
        }
        _ => {}
    }
}

/// How long ago (seconds) a link was given, while it is valid: a game that comes back
/// shows the same QR code with the time it has left.
pub fn code_age(code: &str) -> Option<u64> {
    lookup(code).map(|c| (db::now() - c.at).max(0) as u64)
}

/// The link's address, and what it opens, while it is valid.
pub fn lookup(code: &str) -> Option<Code> {
    let code = code.trim().to_ascii_uppercase();
    CODES
        .lock()
        .unwrap()
        .get(&code)
        .filter(|c| db::now() - c.at < CODE_TTL)
        .cloned()
}

/// Java games the menu sent back to the server, by address and project, until when.
static SENT_BACK: LazyLock<Mutex<HashMap<(IpAddr, String), i64>>> = LazyLock::new(Default::default);

/// Java games sent back after « Fermer », with the text to show at their login (30 s).
static LEAVING: LazyLock<Mutex<HashMap<(IpAddr, String), (String, i64)>>> =
    LazyLock::new(Default::default);

fn leaving(ip: IpAddr, unit: &str) -> bool {
    let mut all = LEAVING.lock().unwrap();
    all.retain(|_, (_, until)| *until > db::now());
    all.contains_key(&(ip, unit.to_string()))
}

fn sent_back(ip: IpAddr, unit: &str) -> bool {
    let mut all = SENT_BACK.lock().unwrap();
    all.retain(|_, until| *until > db::now());
    all.contains_key(&(ip, unit.to_string()))
}

/// What the Java menu checks while the player waits: whether the address was opened, and
/// it marks the game it sends back (its transfer comes within a minute).
fn watch(st: &AppState, ip: IpAddr, unit: &str) -> reply::Watch {
    let (st, u) = (st.clone(), unit.to_string());
    let unit = unit.to_string();
    let left = unit.clone();
    let fresh = unit.clone();
    let origin = st.cfg.origin.trim_end_matches('/').to_string();
    reply::Watch {
        open: Arc::new(move || allowed(&st, ip, &u)),
        transferring: Arc::new(move || {
            SENT_BACK
                .lock()
                .unwrap()
                .insert((ip, unit.clone()), db::now() + 60);
        }),
        leaving: Arc::new(move |text| {
            LEAVING
                .lock()
                .unwrap()
                .insert((ip, left.clone()), (text, db::now() + 30));
        }),
        renew: Some(Arc::new(move || {
            let code = new_code(ip, &fresh, false)?;
            Some((format!("{origin}/a/{code}"), qr_text(&origin, &code)))
        })),
        age: 0,
    }
}

fn refusal(st: &AppState, ip: IpAddr, t: &Target) -> reply::Refusal {
    refusal_with(st, ip, t, code_for(ip, &t.unit))
}

/// The Bedrock gate's message with a new link and QR code, for a player whose form shows
/// them: the gate renews them while the form is up (the pack counts down to it). The former
/// link stays valid until its own end (a phone may have it open).
fn fresh_message(st: &AppState, ip: IpAddr, t: &Target) -> String {
    reply::bedrock_disconnect(&refusal_with(st, ip, t, new_code(ip, &t.unit, false)))
}

fn refusal_with(st: &AppState, ip: IpAddr, t: &Target, code: Option<String>) -> reply::Refusal {
    let origin = st.cfg.origin.trim_end_matches('/');
    let lang = lang_of(st, &t.unit);
    let mut watch = watch(st, ip, &t.unit);
    watch.age = code.as_deref().and_then(code_age).unwrap_or(0);
    let watch = Some(watch);
    match code {
        Some(code) => reply::Refusal {
            link: format!("{origin}/a/{code}"),
            qr: qr_text(origin, &code),
            mysql: t.mysql,
            lang,
            watch,
        },
        None => {
            let link = format!("{origin}/access?project={}", t.unit);
            reply::Refusal {
                qr: link.clone(),
                link,
                mysql: t.mysql,
                lang,
                watch,
            }
        }
    }
}

/// The setting that keeps a project's language for refusals (`reply::Lang`).
pub fn lang_key(unit: &str) -> String {
    format!("port_lang:{unit}")
}

pub fn lang_of(st: &AppState, unit: &str) -> reply::Lang {
    reply::Lang::of(db::setting(&st.db.lock().unwrap(), &lang_key(unit)).as_deref())
}

/// The link as the QR code writes it: in capitals (a denser mode) and, on a domain name in
/// https, without "https://" (phones open it as a link all the same): a code of 21 modules
/// instead of 25 for an address like "dev.example.com/A/K7F3QZ".
pub fn qr_text(origin: &str, code: &str) -> String {
    let bare = origin.strip_prefix("https://").filter(|h| {
        !h.starts_with('[')
            && h.split(':')
                .next()
                .is_some_and(|h| h.parse::<IpAddr>().is_err())
    });
    match bare {
        Some(host) => format!("{}/A/{code}", host.to_ascii_uppercase()),
        None => format!("{}/A/{code}", origin.to_ascii_uppercase()),
    }
}

// ---------- Recent refusals, shown on the access page ----------

static REFUSED: LazyLock<Mutex<HashMap<String, VecDeque<(i64, String)>>>> =
    LazyLock::new(Default::default);

fn note_refused(unit: &str, ip: IpAddr) {
    let ip = ip.to_string();
    let mut all = REFUSED.lock().unwrap();
    let v = all.entry(unit.to_string()).or_default();
    v.retain(|(_, x)| *x != ip);
    v.push_front((db::now(), ip));
    v.truncate(8);
}

/// The last addresses refused on this project's private ports, newest first.
pub fn refused(unit: &str) -> Vec<(i64, String)> {
    REFUSED
        .lock()
        .unwrap()
        .get(unit)
        .map(|v| {
            v.iter()
                .filter(|(at, _)| db::now() - at < 24 * 3600)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game's gate container asks DevHub: the portal's message, a new link, « /logout ».
    #[test]
    fn a_gate_container_hears_the_portal_and_logs_out() {
        let st = crate::compose::tests::state(":memory:");
        let t = Target {
            container: "jj".into(),
            container_port: 25565,
            unit: "jj".into(),
            mysql: false,
            everyone: false,
        };
        let ip = "198.51.100.23";
        let r = front_answer(&st, &t, "REFUSAL", &[ip]).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(r.strip_prefix("REFUSAL ").unwrap()).unwrap();
        let link = v["link"].as_str().unwrap().to_string();
        assert!(link.starts_with("https://203.0.113.1/a/"), "{link}");
        assert_eq!(v["lang"], "fr");
        let renew = front_answer(&st, &t, "RENEW", &[ip]).unwrap();
        let w: Vec<&str> = renew.split(' ').collect();
        assert_eq!(w.len(), 3);
        assert!(w[1].starts_with("https://203.0.113.1/a/") && w[1] != link);
        {
            let c = st.db.lock().unwrap();
            let who = db::Opener {
                profile_id: 1,
                actor: "test".into(),
                invite: None,
            };
            db::port_access_grant(&c, ip, "jj", &who, db::now() + 3600).unwrap();
            assert!(db::port_access_ok(&c, ip, "jj"));
        }
        let code = link.rsplit_once("/a/").unwrap().1;
        assert_eq!(
            front_answer(&st, &t, "LOGOUT", &[ip, code]).as_deref(),
            Some("OK")
        );
        assert!(!db::port_access_ok(&st.db.lock().unwrap(), ip, "jj"));
        assert_eq!(front_answer(&st, &t, "NOPE", &[ip]), None);
        assert_eq!(front_answer(&st, &t, "REFUSAL", &["not-an-ip"]), None);
    }

    #[test]
    fn addresses_open_as_one_ipv4_or_one_ipv6_network() {
        assert_eq!(ip_key("203.0.113.7".parse().unwrap()), "203.0.113.7");
        assert_eq!(ip_key("::ffff:203.0.113.7".parse().unwrap()), "203.0.113.7");
        assert_eq!(
            ip_key("2001:db8:1:2:aaaa:bbbb:cccc:dddd".parse().unwrap()),
            "2001:db8:1:2::/64"
        );
        assert_eq!(
            ip_key("2001:db8:1:2::9".parse().unwrap()),
            ip_key("2001:db8:1:2:1234::1".parse().unwrap())
        );
    }

    #[test]
    fn the_qr_link_drops_https_on_a_domain_only() {
        assert_eq!(
            qr_text("https://dev.example.com", "K7F3QZ"),
            "DEV.EXAMPLE.COM/A/K7F3QZ"
        );
        assert_eq!(
            qr_text("https://203.0.113.7", "K7F3QZ"),
            "HTTPS://203.0.113.7/A/K7F3QZ"
        );
        assert_eq!(
            qr_text("http://127.0.0.1:8080", "K7F3QZ"),
            "HTTP://127.0.0.1:8080/A/K7F3QZ"
        );
        // 21 modules (version 1) plus the margin.
        assert_eq!(
            qr::Qr::new(&qr_text("https://dev.tweastly.com", "K7F3QZ"), 1)
                .unwrap()
                .width,
            23
        );
    }

    #[test]
    fn a_code_is_kept_for_retries_and_bound_to_its_address() {
        let ip: IpAddr = "198.51.100.20".parse().unwrap();
        let a = code_for(ip, "jeux").unwrap();
        assert_eq!(code_for(ip, "jeux").unwrap(), a);
        assert_ne!(
            code_for("198.51.100.21".parse().unwrap(), "jeux").unwrap(),
            a
        );
        let c = lookup(&a.to_lowercase()).unwrap();
        assert_eq!((c.ip.as_str(), c.unit.as_str()), ("198.51.100.20", "jeux"));
        assert!(lookup("NOPE2345").is_none());
        // The gate's QR code that renews itself: a new code, the former one still valid
        // (a phone may have it open).
        let b = new_code(ip, "jeux", false).unwrap();
        assert_ne!(b, a);
        assert!(lookup(&a).is_some() && lookup(&b).is_some());
    }

    #[test]
    fn an_invitation_opens_until_taken_back() {
        let c = db::open(":memory:").unwrap();
        let owner = db::Profile {
            id: 1,
            name: "owner".into(),
            admin: true,
            ..Default::default()
        };
        db::port_invite_create(&c, "secret-link", "jeux", "Lucas", &owner, db::now() + 3600)
            .unwrap();
        let inv = db::port_invite_by_token(&c, "secret-link").unwrap();
        assert!(db::port_invite_by_token(&c, "other").is_none());
        db::port_access_grant(
            &c,
            "198.51.100.7",
            "jeux",
            &db::Opener::guest(&inv),
            db::now() + 60,
        )
        .unwrap();
        db::port_access_grant(
            &c,
            "198.51.100.8",
            "jeux",
            &db::Opener::profile(&owner),
            db::now() + 60,
        )
        .unwrap();
        assert!(
            db::port_access_ok(&c, "198.51.100.7", "jeux")
                && !db::port_access_ok(&c, "198.51.100.7", "autre")
        );
        db::port_invite_revoke(&c, inv.id);
        assert!(
            !db::port_access_kept(&c, "198.51.100.7", "jeux"),
            "its openings go with it"
        );
        assert!(
            db::port_access_ok(&c, "198.51.100.8", "jeux"),
            "the others stay"
        );
        assert!(db::port_invite_by_token(&c, "secret-link").is_none());
        // Expired: the line stays a while (pruned later), but no longer lets in nor keeps a
        // connection under way (`kept` = `allowed`).
        db::port_access_grant(
            &c,
            "198.51.100.9",
            "jeux",
            &db::Opener::profile(&owner),
            db::now() - 1,
        )
        .unwrap();
        assert!(
            db::port_access_kept(&c, "198.51.100.9", "jeux")
                && !db::port_access_ok(&c, "198.51.100.9", "jeux")
        );
    }

    #[test]
    fn only_guarded_public_ports_are_listened_to() {
        let mut p = crate::compose::tests::row("mc");
        p.image = "itzg/minecraft-server".into();
        p.ports = vec![
            db::PortMap {
                container: 25565,
                host: 25566,
                tcp: true,
                guarded: true,
                ..Default::default()
            },
            db::PortMap {
                container: 19132,
                host: 19132,
                udp: true,
                ..Default::default()
            },
            db::PortMap {
                container: 8080,
                host: 20000,
                guarded: true,
                ..Default::default()
            },
        ];
        p.stack = Some("jeux".into());
        let w = wanted(&[p]);
        assert_eq!(w.len(), 1);
        let t = &w[&Key {
            port: 25566,
            udp: false,
        }];
        assert_eq!(
            (t.container.as_str(), t.container_port, t.unit.as_str()),
            ("mc", 25565, "jeux")
        );
        assert!(
            !t.everyone,
            "a guarded port lets in the addresses opened only"
        );
    }

    /// « Ouvert à tous » on a game server behind the Bedrock gate: DevHub still listens (the
    /// gate checks the Xbox account) and lets every address in.
    #[test]
    fn a_port_open_to_all_behind_the_gate_is_still_listened_to() {
        let mut p = crate::compose::tests::row("bedrock");
        p.ports = vec![db::PortMap {
            container: 19132,
            host: 19132,
            tcp: true,
            everyone: true,
            ..Default::default()
        }];
        let w = wanted(&[p]);
        let t = &w[&Key {
            port: 19132,
            udp: false,
        }];
        assert!(t.everyone);
    }
}
