//! The door for refused Minecraft Bedrock players (1.26.60+, NetherNet): `devhub-bedrock-gate`
//! (Go, `bedrock-gate/`, in DevHub's image) lets them connect, then sends them away with the
//! link on the game's disconnect screen. DevHub starts it at the first refused join and keeps
//! it running (restarted if it stops), like Caddy: nothing outside DevHub's container.
//!
//! The join's signaling (`POST /v1/join/<id>` on the private TCP port) is relayed to the gate
//! on loopback, with the message in an `X-DevHub-Message` header written first (the gate takes
//! the first one: a header the player wrote can't replace it). The WebRTC traffic then goes
//! straight to the gate's own UDP port (`DEVHUB_BEDROCK_GATE_PORT`, 19140 by default), which
//! it announces with the server's public address.
//!
//! A Bedrock server in offline mode (`online-mode=false` in its `server.properties`, the only
//! thing set on it) is behind the gate (`fronts`): every join goes to the gate, refused or
//! not, with a ticket (`X-DevHub-Check`). The gate checks the player's Xbox account, asks
//! DevHub about the ticket on loopback (`CONTROL`: "CHECK <ticket>", answered "OPEN
//! <host:port>", "CLOSED <host:port>" or "CLOSED" ; "RENEW <ticket>", answered "MESSAGE
//! <base64>": a new link and QR code for the form), and logs in to the game server for the
//! player: straight in when open, or from its own world to the game server's in the same
//! connection once they open their access (no transfer: no loading screen of the game). The
//! game server is reached by no one else: its joins all come through DevHub.

use super::Target;
use crate::{db, docker, AppState};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const BINARY: &str = "devhub-bedrock-gate";
/// The gate's signaling, on loopback only.
pub(super) const SIGNAL: &str = "127.0.0.1:47132";
/// Where the gate asks DevHub about a ticket, on loopback only.
const CONTROL: &str = "127.0.0.1:47133";

/// The gate's public UDP port: DevHub keeps it from projects (`ops::map_ports`).
pub fn udp_port() -> u16 {
    std::env::var("DEVHUB_BEDROCK_GATE_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(19140)
}

/// Starts the gate with DevHub, so that the first join after an update or a restart doesn't
/// wait for it (nothing happens without the gate's program, in tests).
pub async fn warm(st: &AppState) {
    if ready(st).await.is_some() {
        tracing::info!("porte Bedrock prête");
    }
}

/// A player's own text (`kind`: "link" or "addr") drawn by the gate as its pack expects it
/// (`bedrock-gate/textimg.go`, `picture`), for the game to download (`/a/<code>/b/…`).
pub async fn picture(st: &AppState, kind: &str, text: &str) -> Option<Vec<u8>> {
    let addr = ready(st).await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let res = client
        .get(format!("http://{addr}/devhub/picture.png"))
        .query(&[("kind", kind), ("t", text)])
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.bytes().await.ok().map(|b| b.to_vec())
}

/// Started once (then supervised): None if it can't run here (no binary, no public IPv4).
static STARTED: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
static PUBLIC_IP: OnceLock<IpAddr> = OnceLock::new();

pub(super) async fn public_ip(st: &AppState) -> Option<IpAddr> {
    if let Some(ip) = PUBLIC_IP.get() {
        return Some(*ip);
    }
    let ip = match st.cfg.domain.parse::<IpAddr>() {
        Ok(ip) if ip.is_ipv4() => Some(ip),
        _ => crate::install::public_ip().await,
    }?;
    Some(*PUBLIC_IP.get_or_init(|| ip))
}

/// The gate's signaling address, once it answers.
async fn ready(st: &AppState) -> Option<SocketAddr> {
    let started = *STARTED
        .get_or_init(|| async {
            let Some(ip) = public_ip(st).await else {
                tracing::warn!("Bedrock : adresse IPv4 publique inconnue, les joueurs refusés ne verront pas le message");
                return false;
            };
            if which(BINARY).is_none() {
                return false; // a build without the gate (cargo run): the plain refusal
            }
            let key = format!("{}/bedrock-gate.pem", st.data_dir);
            match TcpListener::bind(CONTROL).await {
                Ok(l) => {
                    tokio::spawn(control(st.clone(), l));
                }
                Err(e) => tracing::warn!("porte Bedrock : {CONTROL} indisponible ({e})"),
            }
            // The width of DevHub's QR codes (quiet zone included): the gate's pack draws
            // that size only (`bedrock-gate/drawn.go`). Every code has the same length.
            let qr = super::qr::Qr::new(&super::qr_text(st.cfg.origin.trim_end_matches('/'), "K7F3QZ"), 2)
                .map_or(0, |q| q.width);
            tokio::spawn(supervise(ip, key, qr));
            true
        })
        .await;
    if !started {
        return None;
    }
    let addr: SocketAddr = SIGNAL.parse().ok()?;
    // The gate opens its signaling once it can take players (after fetching the Xbox keys):
    // a join waits for it rather than reaching a gate still starting (« Door » in the game).
    for _ in 0..200 {
        if TcpStream::connect(addr).await.is_ok() {
            return Some(addr);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

/// The width of DevHub's QR codes (quiet zone included): the gate's pack draws that size only
/// (`bedrock-gate/drawn.go`). Every code has the same length.
pub(super) fn qr_width(st: &AppState) -> usize {
    super::qr::Qr::new(
        &super::qr_text(st.cfg.origin.trim_end_matches('/'), "K7F3QZ"),
        2,
    )
    .map_or(0, |q| q.width)
}

/// The gate's identity key (made by the gate at its first start), for the fronts: the same
/// identity and the same player IDs (saved data) in every container.
pub(super) fn key_pem(st: &AppState) -> Option<String> {
    std::fs::read_to_string(format!("{}/bedrock-gate.pem", st.data_dir))
        .ok()
        .filter(|k| k.contains("PRIVATE KEY"))
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(name))
            .find(|f| f.is_file())
    })
}

async fn supervise(ip: IpAddr, key: String, qr: usize) {
    let mut wait = 1;
    loop {
        let started = std::time::Instant::now();
        let child = tokio::process::Command::new(BINARY)
            .args([
                "-signal",
                SIGNAL,
                "-udp",
                &format!("0.0.0.0:{}", udp_port()),
                "-public-ip",
                &ip.to_string(),
                "-key",
                &key,
                "-devhub",
                CONTROL,
                "-qr",
                &qr.to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut c) => {
                super::usage::gate_started(c.id());
                if let Some(e) = c.stderr.take() {
                    tokio::spawn(async move {
                        let mut lines = tokio::io::BufReader::new(e);
                        let mut line = String::new();
                        while tokio::io::AsyncBufReadExt::read_line(&mut lines, &mut line)
                            .await
                            .is_ok_and(|n| n > 0)
                        {
                            tracing::warn!("porte Bedrock : {}", line.trim_end());
                            line.clear();
                        }
                    });
                }
                let end = c.wait().await;
                super::usage::gate_stopped();
                match end {
                    Ok(s) => tracing::warn!("porte Bedrock arrêtée ({s}) : redémarrage"),
                    Err(e) => tracing::warn!("porte Bedrock : {e}"),
                }
            }
            Err(e) => tracing::warn!("porte Bedrock : ne démarre pas ({e})"),
        }
        wait = if started.elapsed() > Duration::from_secs(60) {
            1
        } else {
            (wait * 2).min(60)
        };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// The first request with DevHub's headers put right after its request line: the message to
/// show, how old its link is (seconds: a game that comes back shows the same QR code with the
/// time it has left, `X-DevHub-Age`), and the ticket of a server behind the gate.
pub fn with_message(
    first: &[u8],
    message: Option<&str>,
    age: u64,
    ticket: Option<&str>,
) -> Option<Vec<u8>> {
    let end = first.windows(2).position(|w| w == b"\r\n")? + 2;
    let mut out = Vec::with_capacity(first.len() + 256);
    out.extend_from_slice(&first[..end]);
    if let Some(message) = message {
        let b64 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            message.as_bytes(),
        );
        out.extend_from_slice(format!("X-DevHub-Message: {b64}\r\n").as_bytes());
        // Always written: put first, it is the one the gate reads, never the game's own.
        out.extend_from_slice(format!("X-DevHub-Age: {age}\r\n").as_bytes());
    }
    if let Some(ticket) = ticket {
        out.extend_from_slice(format!("X-DevHub-Check: {ticket}\r\n").as_bytes());
    }
    // One request per connection: a game keeps its signaling connection open and sends its
    // next join (after « J'ai ouvert l'accès », say) on it, which would reach the gate with
    // no message and without DevHub looking at the address again.
    out.extend_from_slice(b"Connection: close\r\n");
    out.extend_from_slice(&first[end..]);
    Some(out)
}

/// Hands a player's join to the gate; false if it can't (the caller answers instead).
pub async fn relay(
    st: &AppState,
    mut s: TcpStream,
    mut first: Vec<u8>,
    message: Option<&str>,
    age: u64,
    ticket: Option<&str>,
) -> bool {
    // The request line must be whole to add the header after it.
    while !first.windows(2).any(|w| w == b"\r\n") && first.len() < 8192 {
        let mut buf = [0u8; 2048];
        match tokio::time::timeout(Duration::from_secs(3), s.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => first.extend_from_slice(&buf[..n]),
            _ => return false,
        }
    }
    let Some(head) = with_message(&first, message, age, ticket) else {
        return false;
    };
    let Some(addr) = ready(st).await else {
        return false;
    };
    let Ok(mut up) = TcpStream::connect(addr).await else {
        return false;
    };
    if up.write_all(&head).await.is_err() {
        return false;
    }
    let _ = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::io::copy_bidirectional(&mut s, &mut up),
    )
    .await;
    true
}

// ---------- Game servers behind the gate ----------

/// Whether a container's game server is behind the gate (Bedrock, `online-mode=false`), read
/// from its `server.properties` and kept 30 s.
static OFFLINE: LazyLock<Mutex<HashMap<String, (bool, Instant)>>> = LazyLock::new(Default::default);

pub async fn fronts(st: &AppState, container: &str) -> bool {
    if let Some((v, at)) = OFFLINE.lock().unwrap().get(container) {
        if at.elapsed() < Duration::from_secs(30) {
            return *v;
        }
    }
    let props = tokio::time::timeout(
        Duration::from_secs(3),
        docker::read_file(&st.docker, container, "/data/server.properties"),
    )
    .await;
    let v = matches!(props, Ok(Ok(b)) if offline_mode(&String::from_utf8_lossy(&b)));
    let mut all = OFFLINE.lock().unwrap();
    if all.len() > 1000 {
        all.clear();
    }
    all.insert(container.to_string(), (v, Instant::now()));
    v
}

/// What a Java server behind the Java gate is: `None` when it isn't behind it (online, or
/// not a Java server), else whether it takes BungeeCord's forwarding (`bungeecord: true` in
/// its `spigot.yml`: real UUID, skin and address). A Java server in `online-mode=false`
/// (`/data/server.properties`, without Bedrock's `server-portv6`), or a Velocity or
/// BungeeCord proxy in offline mode (`/server/velocity.toml`, `/server/config.yml`).
pub async fn java_front(st: &AppState, container: &str) -> Option<bool> {
    static JAVA: LazyLock<Mutex<HashMap<String, (Option<bool>, Instant)>>> =
        LazyLock::new(Default::default);
    if let Some((v, at)) = JAVA.lock().unwrap().get(container) {
        if at.elapsed() < Duration::from_secs(30) {
            return *v;
        }
    }
    let read = |path: &'static str| async move {
        match tokio::time::timeout(
            Duration::from_secs(3),
            docker::read_file(&st.docker, container, path),
        )
        .await
        {
            Ok(Ok(b)) => Some(String::from_utf8_lossy(&b).into_owned()),
            _ => None,
        }
    };
    let v = match read("/data/server.properties").await {
        Some(props) if offline_mode(&props) && !props.contains("server-portv6") => Some(
            read("/data/spigot.yml")
                .await
                .is_some_and(|y| bungeecord_forwarding(&y)),
        ),
        Some(_) => None,
        None => match read("/server/velocity.toml").await {
            Some(t) => velocity_offline(&t).then_some(false),
            None => read("/server/config.yml")
                .await
                .filter(|y| {
                    y.lines()
                        .any(|l| l.trim().replace(' ', "") == "online_mode:false")
                })
                .map(|_| false),
        },
    };
    let mut all = JAVA.lock().unwrap();
    if all.len() > 1000 {
        all.clear();
    }
    all.insert(container.to_string(), (v, Instant::now()));
    v
}

/// The pack a Java server behind the gate declares in its `server.properties`, which the
/// portal offers with its own (one reload in the game, Mathéo).
pub async fn java_pack(
    st: &AppState,
    container: &str,
) -> Option<crate::portguard::reply::java::proxy::ServerPack> {
    let b = tokio::time::timeout(
        Duration::from_secs(3),
        docker::read_file(&st.docker, container, "/data/server.properties"),
    )
    .await
    .ok()?
    .ok()?;
    crate::portguard::reply::java::proxy::ServerPack::from_properties(&String::from_utf8_lossy(&b))
}

/// `bungeecord: true` under `settings:` of a `spigot.yml`.
pub fn bungeecord_forwarding(yml: &str) -> bool {
    yml.lines().any(|l| {
        l.trim()
            .replace(' ', "")
            .eq_ignore_ascii_case("bungeecord:true")
    })
}

/// `online-mode = false` in a `velocity.toml`.
pub fn velocity_offline(toml: &str) -> bool {
    toml.lines().any(|l| {
        l.split_once('=').is_some_and(|(k, v)| {
            k.trim() == "online-mode" && v.trim().eq_ignore_ascii_case("false")
        })
    })
}

/// `online-mode=false` in a `server.properties`.
pub fn offline_mode(props: &str) -> bool {
    props.lines().any(|l| {
        l.split_once('=').is_some_and(|(k, v)| {
            k.trim() == "online-mode" && v.trim().eq_ignore_ascii_case("false")
        })
    })
}

/// Whether an address is the server's own public one (the gate's own traffic).
pub fn own_address(ip: IpAddr) -> bool {
    PUBLIC_IP.get().is_some_and(|own| *own == ip)
}

/// What DevHub knows a join by, for the gate to ask about: the address and the game server.
struct Ticket {
    ip: IpAddr,
    target: Target,
    used: Instant,
}

/// Kept while the gate asks about them (every 10 s for a player in game), 30 min otherwise.
static TICKETS: LazyLock<Mutex<HashMap<String, Ticket>>> = LazyLock::new(Default::default);
const TICKET_IDLE: Duration = Duration::from_secs(30 * 60);

pub fn ticket(ip: IpAddr, t: &Target) -> String {
    let id = crate::random_token(18);
    let mut all = TICKETS.lock().unwrap();
    all.retain(|_, k| k.used.elapsed() < TICKET_IDLE);
    if all.len() < 20_000 {
        all.insert(
            id.clone(),
            Ticket {
                ip,
                target: t.clone(),
                used: Instant::now(),
            },
        );
    }
    id
}

/// The answer to the gate's "CHECK <ticket>", or to "LOGOUT <ticket>" (the player typed
/// « /logout » in game: their address's access closes, then the answer is the CHECK's).
async fn answer(st: &AppState, line: &str) -> String {
    let line = line.trim();
    // "RENEW <ticket>": the message again with a new link and QR code ("MESSAGE <base64>"),
    // for the form the player sees (its pack counts down to it).
    if let Some(id) = line.strip_prefix("RENEW ") {
        let found = {
            let mut all = TICKETS.lock().unwrap();
            all.get_mut(id.trim()).map(|k| {
                k.used = Instant::now();
                (k.ip, k.target.clone())
            })
        };
        let Some((ip, t)) = found else {
            return "CLOSED".into();
        };
        let message = super::fresh_message(st, ip, &t);
        return format!(
            "MESSAGE {}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, message)
        );
    }
    let (logout, id) = match (line.strip_prefix("CHECK "), line.strip_prefix("LOGOUT ")) {
        (Some(id), _) => (false, id),
        (_, Some(id)) => (true, id),
        _ => return "CLOSED".into(),
    };
    // "LOGOUT <ticket> <code>": the code of the portal's link, kept valid.
    let (id, code) = id.trim().split_once(' ').unwrap_or((id.trim(), ""));
    let found = {
        let mut all = TICKETS.lock().unwrap();
        all.get_mut(id).map(|k| {
            k.used = Instant::now();
            (k.ip, k.target.clone())
        })
    };
    let Some((ip, t)) = found else {
        return "CLOSED".into();
    };
    if logout {
        if !code.is_empty() {
            super::renew_code(code, ip, &t.unit);
        }
        let c = st.db.lock().unwrap();
        if db::port_access_close(&c, &super::ip_key(ip), &t.unit) {
            db::audit(
                &c,
                "joueur (/logout)",
                "port-access-revoke",
                &format!("{} ← {}", t.unit, super::ip_key(ip)),
            );
        }
    }
    let open = super::lets_in(st, ip, &t);
    match super::upstream(st, &t, false).await {
        Some(addr) if open => format!("OPEN {addr}"),
        Some(addr) => format!("CLOSED {addr}"),
        None => "CLOSED".into(),
    }
}

async fn control(st: AppState, l: TcpListener) {
    loop {
        let Ok((s, peer)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let st = st.clone();
        tokio::spawn(async move {
            let (r, mut w) = s.into_split();
            let mut line = String::new();
            let mut r = tokio::io::BufReader::new(r.take(256));
            if tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut line))
                .await
                .is_ok_and(|n| n.is_ok_and(|n| n > 0))
            {
                let reply = answer(&st, &line).await;
                let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_message_goes_right_after_the_request_line() {
        let req = b"POST /v1/join/123 HTTP/1.1\r\nHost: play.example.com:19132\r\nX-DevHub-Message: bWluZQ==\r\n\r\nv=0";
        let out = String::from_utf8(
            super::with_message(req, Some("Va sur dev.example.com/a/K7F3QZ"), 0, None).unwrap(),
        )
        .unwrap();
        assert!(out.starts_with("POST /v1/join/123 HTTP/1.1\r\nX-DevHub-Message: VmEgc3VyIGRldi5leGFtcGxlLmNvbS9hL0s3RjNRWg==\r\nX-DevHub-Age: 0\r\nConnection: close\r\nHost:"), "{out}");
        // A game back within the link's life: the link's age, for the time it has left.
        let out =
            String::from_utf8(super::with_message(req, Some("x"), 312, None).unwrap()).unwrap();
        assert!(out.contains("\r\nX-DevHub-Age: 312\r\n"), "{out}");
        assert!(out.ends_with("\r\n\r\nv=0"));
        assert!(super::with_message(b"POST /v1/join/1", Some("x"), 0, None).is_none());
        // A server behind the gate: the ticket too, before the player's own headers.
        let out =
            String::from_utf8(super::with_message(req, None, 0, Some("abc")).unwrap()).unwrap();
        assert!(
            out.starts_with(
                "POST /v1/join/123 HTTP/1.1\r\nX-DevHub-Check: abc\r\nConnection: close\r\nHost:"
            ),
            "{out}"
        );
    }

    #[test]
    fn java_fronts_are_read_from_their_settings() {
        use super::{bungeecord_forwarding, velocity_offline};
        assert!(bungeecord_forwarding(
            "settings:\n  debug: false\n  bungeecord: true\n"
        ));
        assert!(!bungeecord_forwarding("settings:\n  bungeecord: false\n"));
        assert!(velocity_offline(
            "bind = \"0.0.0.0:25577\"\nonline-mode = false\n"
        ));
        assert!(!velocity_offline("online-mode = true\n"));
    }

    #[test]
    fn offline_mode_is_read_from_server_properties() {
        assert!(super::offline_mode("server-name=x\nonline-mode = false\n"));
        assert!(super::offline_mode("online-mode=FALSE\r\n"));
        assert!(!super::offline_mode("online-mode=true\n"));
        assert!(!super::offline_mode(
            "# online-mode=false is off\nonline-mode=true"
        ));
        assert!(!super::offline_mode(""));
    }
}
