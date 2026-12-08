//! The Java side of a game's own gate container (`devhub gate-front --kind java`, in the
//! game's project, choice of Mathéo): it gets the game's public port from Docker, checks each
//! player's address with DevHub over the control channel, and is the server's proxy
//! (`reply::java::proxy`: account checked by Mojang, portal in the same connection, `/logout`).
//! DevHub down, the addresses it had opened keep coming in until their end; nobody new does
//! (choice of Mathéo).

use super::reply::{self, java::proxy, Lang, Refusal, Watch};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpStream as StdStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

/// How long DevHub has to answer a question on the control channel.
const ASK: Duration = Duration::from_secs(2);
/// How often an open player's access is checked by the plain relay (the server list).
const RECHECK: Duration = Duration::from_secs(10);
/// How long a game sent back by « Fermer » gets « À bientôt ! » at its next login.
const LEAVING: i64 = 30;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// DevHub's answer about an address.
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    Open,
    Closed,
    /// DevHub didn't answer (stopped, updating).
    Down,
}

/// The control channel to DevHub (`DEVHUB_CONTROL`, `DEVHUB_GATE_SECRET`): one line asked,
/// one line answered, per connection.
pub struct Control {
    pub addr: String,
    pub secret: String,
    /// DevHub's origin ("https://dev.example.com"), for the portal when DevHub is down.
    pub origin: String,
    /// The open addresses and their end (unix), from DevHub's answers: let in while DevHub
    /// doesn't answer.
    open: Mutex<HashMap<IpAddr, i64>>,
    /// Games sent back by « Fermer », with their « À bientôt ! » and its end.
    leaving: Mutex<HashMap<IpAddr, (String, i64)>>,
}

/// Runs a blocking question off the async workers when the runtime has others.
fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

impl Control {
    pub fn new(addr: &str, secret: &str, origin: &str) -> Control {
        Control {
            addr: addr.to_string(),
            secret: secret.to_string(),
            origin: origin.trim_end_matches('/').to_string(),
            open: Mutex::new(HashMap::new()),
            leaving: Mutex::new(HashMap::new()),
        }
    }

    /// From the container's variables (`DEVHUB_CONTROL`, `DEVHUB_GATE_SECRET`,
    /// `DEVHUB_ORIGIN`).
    pub fn from_env() -> Option<Control> {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Some(Control::new(
            &get("DEVHUB_CONTROL")?,
            &get("DEVHUB_GATE_SECRET")?,
            &get("DEVHUB_ORIGIN").unwrap_or_default(),
        ))
    }

    /// One question; None when DevHub doesn't answer.
    fn ask(&self, line: &str) -> Option<String> {
        blocking(|| {
            let addr = self.addr.to_socket_addrs().ok()?.next()?;
            let mut s = StdStream::connect_timeout(&addr, ASK).ok()?;
            s.set_read_timeout(Some(ASK)).ok()?;
            s.set_write_timeout(Some(ASK)).ok()?;
            writeln!(s, "{} {line}", self.secret).ok()?;
            let mut answer = String::new();
            BufReader::new(s).read_line(&mut answer).ok()?;
            let answer = answer.trim_end().to_string();
            (!answer.is_empty()).then_some(answer)
        })
    }

    /// Whether the address may come in: DevHub's answer, else what it last said.
    pub fn check(&self, ip: IpAddr) -> Access {
        let Some(answer) = self.ask(&format!("CHECK {ip}")) else {
            return Access::Down;
        };
        let mut words = answer.split_whitespace();
        match words.next() {
            Some("OPEN") => {
                let until = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                self.open.lock().unwrap().insert(ip, until);
                Access::Open
            }
            Some("CLOSED") => {
                self.open.lock().unwrap().remove(&ip);
                Access::Closed
            }
            _ => Access::Down,
        }
    }

    /// `check`, DevHub down counting as what it last said (until the access's end).
    pub fn lets_in(&self, ip: IpAddr) -> bool {
        match self.check(ip) {
            Access::Open => true,
            Access::Closed => false,
            Access::Down => {
                let mut open = self.open.lock().unwrap();
                let t = now();
                open.retain(|_, until| *until > t);
                open.contains_key(&ip)
            }
        }
    }

    /// The portal's message for the address (link, QR code, language, age of its code).
    pub fn refusal(self: &Arc<Self>, ip: IpAddr) -> Refusal {
        let answer = self.ask(&format!("REFUSAL {ip}"));
        let v: Option<serde_json::Value> = answer
            .as_deref()
            .and_then(|a| a.strip_prefix("REFUSAL "))
            .and_then(|j| serde_json::from_str(j).ok());
        let s = |v: &serde_json::Value, k: &str| v[k].as_str().map(str::to_string);
        let mut watch = self.watch(ip);
        match v {
            Some(v) => {
                watch.age = v["age"].as_u64().unwrap_or(0);
                let link = s(&v, "link").unwrap_or_else(|| self.origin.clone());
                Refusal {
                    qr: s(&v, "qr").unwrap_or_else(|| link.clone()),
                    link,
                    mysql: false,
                    lang: Lang::of(v["lang"].as_str()),
                    watch: Some(watch),
                }
            }
            // DevHub down: its address, no renewal (nothing would open the access anyway).
            None => {
                watch.renew = None;
                Refusal {
                    link: self.origin.clone(),
                    qr: self.origin.clone(),
                    mysql: false,
                    lang: Lang::default(),
                    watch: Some(watch),
                }
            }
        }
    }

    fn watch(self: &Arc<Self>, ip: IpAddr) -> Watch {
        let (open, leave, renew) = (self.clone(), self.clone(), self.clone());
        Watch {
            open: Arc::new(move || open.check(ip) == Access::Open),
            // The portal is in the same connection here: never a transfer to answer.
            transferring: Arc::new(|| {}),
            leaving: Arc::new(move |text| {
                leave
                    .leaving
                    .lock()
                    .unwrap()
                    .insert(ip, (text, now() + LEAVING));
            }),
            renew: Some(Arc::new(move || {
                let answer = renew.ask(&format!("RENEW {ip}"))?;
                let mut w = answer.strip_prefix("RENEW ")?.split_whitespace();
                Some((w.next()?.to_string(), w.next()?.to_string()))
            })),
            age: 0,
        }
    }

    /// « /logout »: the address's access closes, the link of `r` stays valid.
    pub fn logout(&self, ip: IpAddr, r: &Refusal) {
        let code = r.link.rsplit_once("/a/").map_or("-", |(_, c)| c);
        self.open.lock().unwrap().remove(&ip);
        if self.ask(&format!("LOGOUT {ip} {code}")).is_none() {
            tracing::info!("porte Java (front) : DevHub n'a pas reçu le /logout de {ip}");
        }
    }

    /// The « À bientôt ! » waiting for this address, taken.
    fn farewell(&self, ip: IpAddr) -> Option<String> {
        let mut leaving = self.leaving.lock().unwrap();
        let t = now();
        leaving.retain(|_, (_, until)| *until > t);
        leaving.remove(&ip).map(|(text, _)| text)
    }

    fn is_leaving(&self, ip: IpAddr) -> bool {
        let t = now();
        self.leaving
            .lock()
            .unwrap()
            .get(&ip)
            .is_some_and(|(_, until)| *until > t)
    }
}

/// What the front serves: the game server behind it, and what DevHub read of it.
pub struct Front {
    /// The server, by its name on the project's network ("jj:25565").
    pub upstream: String,
    /// BungeeCord's forwarding (`bungeecord: true` in its `spigot.yml`).
    pub forward: bool,
    /// The server's own pack (its `server.properties`).
    pub pack: Option<proxy::ServerPack>,
    pub control: Arc<Control>,
    /// Mojang's session server (another in the tests).
    pub session: String,
}

impl Front {
    async fn backend(upstream: String) -> Option<SocketAddr> {
        tokio::net::lookup_host(upstream).await.ok()?.next()
    }
}

/// Listens on `l` until the container stops.
pub async fn run(l: TcpListener, front: Arc<Front>) {
    tracing::info!("porte Java (front) : à l'écoute devant {}", front.upstream);
    loop {
        let Ok((s, peer)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let front = front.clone();
        tokio::spawn(async move { serve(s, peer.ip().to_canonical(), front).await });
    }
}

/// What a client sends first, read before choosing where it goes.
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

async fn serve(s: TcpStream, ip: IpAddr, front: Arc<Front>) {
    let c = front.control.clone();
    let (s, first) = first_bytes(s).await;
    let login = matches!(reply::sniff(&first), reply::Proto::MinecraftLogin { .. });
    // A game sent back by « Fermer »: « À bientôt ! » at its login.
    if login && c.is_leaving(ip) {
        if let Some(text) = c.farewell(ip) {
            tracing::info!("porte Java (front) : « À bientôt ! » au retour après « Fermer »");
            return reply::java::farewell_login(s, &first, &text).await;
        }
    }
    if login {
        let forward = front.forward;
        let (c1, c2, c3) = (c.clone(), c.clone(), c.clone());
        let upstream = front.upstream.clone();
        let door = proxy::Door {
            ip,
            open: Arc::new(move || c1.lets_in(ip)),
            refusal: Arc::new(move || c2.refusal(ip)),
            logout: Arc::new(move |r: &Refusal| c3.logout(ip, r)),
            backend: Arc::new(move || Box::pin(Front::backend(upstream.clone()))),
            forward,
            session: front.session.clone(),
            pack: front.pack.clone(),
        };
        return proxy::serve(s, &first, door).await;
    }
    // Anything else (the server list): the server's answer when open, else the portal's.
    if c.lets_in(ip) {
        return relay(s, first, ip, &front).await;
    }
    let r = c.refusal(ip);
    let _ = tokio::time::timeout(Duration::from_secs(10), reply::tcp_after(s, first, &r)).await;
}

/// Bytes both ways to the server, until either side leaves or the access ends.
async fn relay(mut s: TcpStream, first: Vec<u8>, ip: IpAddr, front: &Front) {
    use tokio::io::AsyncWriteExt;
    let Some(addr) = Front::backend(front.upstream.clone()).await else {
        return;
    };
    let Ok(Ok(mut up)) =
        tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await
    else {
        return;
    };
    if !first.is_empty() && up.write_all(&first).await.is_err() {
        return;
    }
    let c = front.control.clone();
    let revoked = async move {
        loop {
            tokio::time::sleep(RECHECK).await;
            if !c.lets_in(ip) {
                return;
            }
        }
    };
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut s, &mut up) => {}
        _ = revoked => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    /// A DevHub that answers the control channel: `open` says whether the address is open.
    async fn devhub(open: Arc<Mutex<bool>>, heard: Arc<Mutex<Vec<String>>>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let (open, heard) = (open.clone(), heard.clone());
                tokio::spawn(async move {
                    let (r, mut w) = s.into_split();
                    let mut line = String::new();
                    tokio::io::BufReader::new(r)
                        .read_line(&mut line)
                        .await
                        .unwrap();
                    let line = line.trim_end().to_string();
                    heard.lock().unwrap().push(line.clone());
                    let mut words = line.split_whitespace();
                    assert_eq!(words.next(), Some("s3cret"));
                    let answer = match words.next() {
                        Some("CHECK") if *open.lock().unwrap() => {
                            format!("OPEN {}", now() + 3600)
                        }
                        Some("CHECK") => "CLOSED example.com:25500".to_string(),
                        Some("REFUSAL") => format!(
                            "REFUSAL {}",
                            serde_json::json!({
                                "link": "https://dev.example.com/a/K7F3QZ",
                                "qr": "DEV.EXAMPLE.COM/A/K7F3QZ",
                                "lang": "en",
                                "age": 42,
                            })
                        ),
                        Some("RENEW") => {
                            "RENEW https://dev.example.com/a/NEWONE DEV.EXAMPLE.COM/A/NEWONE"
                                .to_string()
                        }
                        Some("LOGOUT") => "OK".to_string(),
                        _ => "ERR".to_string(),
                    };
                    w.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
                });
            }
        });
        addr
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn devhub_down_lets_in_only_who_was_open() {
        let open = Arc::new(Mutex::new(true));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let addr = devhub(open.clone(), heard.clone()).await;
        let c = Control::new(&addr, "s3cret", "https://dev.example.com");
        let (a, b): (IpAddr, IpAddr) = (
            "203.0.113.5".parse().unwrap(),
            "203.0.113.6".parse().unwrap(),
        );
        assert!(c.lets_in(a));
        *open.lock().unwrap() = false;
        assert!(!c.lets_in(b));
        // DevHub stops answering: the open address stays in, the other stays out.
        let down = Control {
            addr: "127.0.0.1:1".to_string(),
            ..c
        };
        assert_eq!(down.check(a), Access::Down);
        assert!(down.lets_in(a));
        assert!(!down.lets_in(b));
        // An access past its end is not kept.
        down.open.lock().unwrap().insert(a, now() - 1);
        assert!(!down.lets_in(a));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_portal_comes_from_devhub() {
        let open = Arc::new(Mutex::new(false));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let addr = devhub(open.clone(), heard.clone()).await;
        let c = Arc::new(Control::new(&addr, "s3cret", "https://dev.example.com"));
        let ip: IpAddr = "203.0.113.5".parse().unwrap();
        let r = c.refusal(ip);
        assert_eq!(r.link, "https://dev.example.com/a/K7F3QZ");
        assert_eq!(r.qr, "DEV.EXAMPLE.COM/A/K7F3QZ");
        assert_eq!(r.lang, Lang::En);
        let w = r.watch.clone().unwrap();
        assert_eq!(w.age, 42);
        assert!(!(w.open)());
        let (link, qr) = (w.renew.as_ref().unwrap())().unwrap();
        assert_eq!(link, "https://dev.example.com/a/NEWONE");
        assert_eq!(qr, "DEV.EXAMPLE.COM/A/NEWONE");
        c.logout(ip, &r);
        (w.leaving)("{\"text\":\"bye\"}".to_string());
        assert!(c.is_leaving(ip));
        assert_eq!(c.farewell(ip).as_deref(), Some("{\"text\":\"bye\"}"));
        assert!(!c.is_leaving(ip));
        let heard = heard.lock().unwrap().clone();
        assert!(heard.contains(&"s3cret LOGOUT 203.0.113.5 K7F3QZ".to_string()));
        assert!(heard.contains(&"s3cret REFUSAL 203.0.113.5".to_string()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn devhub_down_still_shows_a_portal() {
        let c = Arc::new(Control::new(
            "127.0.0.1:1",
            "s3cret",
            "https://dev.example.com/",
        ));
        let r = c.refusal("203.0.113.5".parse().unwrap());
        assert_eq!(r.link, "https://dev.example.com");
        assert!(r.watch.unwrap().renew.is_none());
    }

    /// The server list: the portal's answer (the link) while closed, the server's once open.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_server_list_sees_the_link_then_the_server() {
        use tokio::io::AsyncReadExt;
        let open = Arc::new(Mutex::new(false));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let addr = devhub(open.clone(), heard.clone()).await;
        // The game server: answers « pong » to anything.
        let game = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream = game.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = game.accept().await {
                let mut b = [0u8; 64];
                let _ = s.read(&mut b).await;
                let _ = s.write_all(b"pong").await;
            }
        });
        let front = Arc::new(Front {
            upstream,
            forward: false,
            pack: None,
            control: Arc::new(Control::new(&addr, "s3cret", "https://dev.example.com")),
            session: String::new(),
        });
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(run(l, front));
        // A status request (handshake, next state 1, then status request).
        // 777 as a varint, then the address, the port and the next state.
        let mut hello = vec![0x00, 0x89, 0x06, 16];
        hello.extend(b"play.example.com");
        hello.extend(25565u16.to_be_bytes());
        hello.push(1);
        let mut ask = vec![hello.len() as u8];
        ask.extend(hello);
        ask.extend([1, 0]); // status request
        let list = |ask: Vec<u8>| async move {
            let mut s = TcpStream::connect(at).await.unwrap();
            s.write_all(&ask).await.unwrap();
            let mut out = Vec::new();
            let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await;
            String::from_utf8_lossy(&out).to_string()
        };
        let closed = list(ask.clone()).await;
        assert!(closed.contains("dev.example.com/a/K7F3QZ"), "{closed}");
        *open.lock().unwrap() = true;
        assert_eq!(list(ask).await, "pong");
    }
}
