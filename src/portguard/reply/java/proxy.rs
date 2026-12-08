//! The Java gate as a proxy, for a server in `online-mode=false` behind it (its only
//! setting; it is reachable only through DevHub). DevHub logs the player in as an online
//! server does (encryption, then Mojang's `hasJoined`: no Microsoft account, no entry),
//! then:
//! - access open: it logs into the server in the player's name (offline login, same name;
//!   with `forward`, BungeeCord's forwarding in the handshake: real UUID, skin and address,
//!   for a server with `bungeecord: true`) and relays the packets both ways;
//! - access closed: the portal (pack and menu, `super::portal`) in the same connection,
//!   then the server once access opens, without a transfer.
//!
//! In the game, « /logout » (never sent to the server) closes the address's access and
//! brings the player back to the portal, and so does access closed from DevHub or over
//! (checked every 3 s): the game is asked back into the configuration phase, the server's
//! connection is dropped, the portal shows, and the server is joined again once access is
//! open.

use super::super::{mc_string, varint, Reader, Refusal};
use super::minecraft_disconnect;
use super::wire::Packets;
use super::{end, farewell, portal, Portal};
use openssl::pkey::Private;
use openssl::rsa::{Padding, Rsa};
use serde_json::{json, Value};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::Instant;

/// The versions the proxy speaks (1.21.6 to 26.3): their packet numbers are below.
pub const FIRST: i32 = 771;
pub const LAST: i32 = 777;
/// Mojang's session server, where an online server checks a player.
pub const MOJANG: &str = "https://sessionserver.mojang.com";
/// Packets past this size are compressed, between the game and DevHub.
const THRESHOLD: usize = 256;
/// How often access is checked during the game.
const RECHECK: Duration = Duration::from_secs(3);

/// The server's address, looked up when the player joins it.
pub type Backend =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<SocketAddr>> + Send>> + Send + Sync>;

/// What the proxy needs from DevHub, for one player's address.
pub struct Door {
    pub ip: IpAddr,
    /// Whether the address is open.
    pub open: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The portal's message (link and QR code) for the address.
    pub refusal: Arc<dyn Fn() -> Refusal + Send + Sync>,
    /// « /logout »: closes the address's access (the link of `Refusal` kept valid).
    pub logout: Arc<dyn Fn(&Refusal) + Send + Sync>,
    pub backend: Backend,
    /// BungeeCord's forwarding (the server has `bungeecord: true`).
    pub forward: bool,
    /// The session server (`MOJANG`; another in the tests).
    pub session: String,
    /// The server's own pack (its `server.properties`): offered at the portal with the
    /// gate's, so that the game loads both at once (Mathéo).
    pub pack: Option<ServerPack>,
}

/// A server's pack, as its `server.properties` declares it.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerPack {
    pub id: [u8; 16],
    pub url: String,
    pub hash: String,
    pub forced: bool,
}

impl ServerPack {
    /// From a `server.properties`: `resource-pack` (its URL, `\:` unescaped),
    /// `resource-pack-sha1`, `require-resource-pack`, and `resource-pack-id`, else the id
    /// the server makes of the URL (a name-based UUID, as vanilla and Paper do).
    pub fn from_properties(props: &str) -> Option<ServerPack> {
        let get = |key: &str| {
            props.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == key).then(|| unescape(v.trim()))
            })
        };
        let url = get("resource-pack").filter(|u| !u.is_empty())?;
        let id = get("resource-pack-id")
            .and_then(|i| uuid::Uuid::parse_str(&i).ok())
            .unwrap_or_else(|| uuid::Uuid::from_bytes(name_uuid(url.as_bytes())));
        Some(ServerPack {
            id: *id.as_bytes(),
            url,
            hash: get("resource-pack-sha1").unwrap_or_default().to_lowercase(),
            forced: get("require-resource-pack").is_some_and(|v| v.eq_ignore_ascii_case("true")),
        })
    }

    /// Back to `server.properties` lines, for `from_properties` (the Java front's variable).
    pub fn properties(&self) -> String {
        let esc = |v: &str| {
            v.replace('\\', "\\\\")
                .replace(':', "\\:")
                .replace('\n', "")
        };
        format!(
            "resource-pack={}\nresource-pack-sha1={}\nrequire-resource-pack={}\nresource-pack-id={}\n",
            esc(&self.url),
            self.hash,
            self.forced,
            uuid::Uuid::from_bytes(self.id),
        )
    }

    /// Whether a push from the server (config packet) offers this pack.
    fn pushed_in(&self, data: &[u8]) -> bool {
        let mut r = Reader { b: data, at: 16 };
        let Some(len) = r.varint() else { return false };
        let from = r.at;
        data.get(from..from + len.max(0) as usize) == Some(self.url.as_bytes())
    }
}

/// A `.properties` value: `\:`, `\=`, `\\` and the like back to their character.
fn unescape(v: &str) -> String {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Packet numbers that move between versions.
struct Ids {
    /// Serverbound (play): the game is back in the configuration phase.
    config_ack: i32,
    /// Serverbound (play): a command, as typed without its « / ».
    chat_command: i32,
    /// Clientbound (play): back to the configuration phase.
    start_config: i32,
    /// Serverbound (play): the game's settings.
    settings: i32,
    /// Clientbound (play): the server's commands (several candidates where the IDs of a
    /// version are not known for sure: `with_logout` checks the packet's shape).
    commands: &'static [i32],
}

fn ids(protocol: i32) -> Option<Ids> {
    let (config_ack, chat_command, settings) = if protocol >= 775 {
        (0x10, 0x07, 0x0E)
    } else {
        (0x0F, 0x06, 0x0D)
    };
    let start_config = match protocol {
        771 | 772 => 0x6F,
        773 | 774 => 0x74,
        775 | 776 => 0x76,
        777 => 0x78,
        _ => return None,
    };
    // 0x10 up to 26.1 (and 26.2: same play IDs below 0x76); 26.3 added two clientbound
    // play packets, place unknown.
    let commands: &'static [i32] = if protocol >= 777 {
        &[0x10, 0x11, 0x12]
    } else {
        &[0x10]
    };
    Some(Ids {
        config_ack,
        chat_command,
        start_config,
        settings,
        commands,
    })
}

/// The Commands packet with a « logout » command added under the root, or `None` if the
/// data is not a command tree whose root is its first node (as the game and Paper send it).
/// The other nodes are left as they are: only the root's children change, and the new node
/// goes last (literal, executable, no children).
fn with_logout(data: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader { b: data, at: 0 };
    let count = r.varint()?;
    if !(2..=1_000_000).contains(&count) {
        return None;
    }
    // The root: type 0, no flags.
    if *data.get(r.at)? != 0 {
        return None;
    }
    r.at += 1;
    let n = r.varint()?;
    if !(1..=count).contains(&n) {
        return None;
    }
    let mut children = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let c = r.varint()?;
        if !(1..count).contains(&c) {
            return None;
        }
        children.push(c);
    }
    let nodes_end = data.len().checked_sub(1)?;
    // The root's index, last: 0.
    if data[nodes_end] != 0 || nodes_end <= r.at {
        return None;
    }
    let logout = mc_string("logout");
    // Already there (the server's own): nothing to add.
    if data
        .windows(logout.len() + 2)
        .any(|w| w[0] == 0x05 && w[1] == 0 && w[2..] == logout[..])
    {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() + 16);
    varint(&mut out, count + 1);
    out.push(0);
    varint(&mut out, n + 1);
    for c in children {
        varint(&mut out, c);
    }
    varint(&mut out, count);
    out.extend_from_slice(&data[r.at..nodes_end]);
    out.push(0x05); // literal (1) | executable (4)
    varint(&mut out, 0);
    out.extend_from_slice(&logout);
    out.push(0);
    Some(out)
}

// Login phase.
const L_DISCONNECT: i32 = 0x00;
const L_ENCRYPTION: i32 = 0x01;
const L_SUCCESS: i32 = 0x02;
const L_COMPRESSION: i32 = 0x03;
const L_PLUGIN: i32 = 0x04;
const L_COOKIE: i32 = 0x05;
const S_LOGIN_ACK: i32 = 0x03;
const S_PLUGIN_RESPONSE: i32 = 0x02;
const S_COOKIE_RESPONSE: i32 = 0x04;
// Configuration phase.
const C_REMOVE_PACK: i32 = 0x08;
const S_SETTINGS: i32 = 0x00;
const S_PAYLOAD: i32 = 0x02;
const S_FINISH: i32 = 0x03;
const S_KEEP_ALIVE: i32 = 0x04;
const S_PACK_RESPONSE: i32 = 0x06;
/// Clientbound (configuration): a pack offered.
const C_PACK_PUSH: i32 = 0x09;
const S_CUSTOM_CLICK: i32 = 0x08;

use super::c_clear_dialog;

/// DevHub's key for the login's encryption (RSA 1024, as the game expects), and its
/// public half as sent (DER).
static KEY: LazyLock<Option<(Rsa<Private>, Vec<u8>)>> = LazyLock::new(|| {
    let k = Rsa::generate(1024).ok()?;
    let der = k.public_key_to_der().ok()?;
    Some((k, der))
});

/// A player's profile, as Mojang gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: [u8; 16],
    pub name: String,
    pub properties: Vec<(String, String, Option<String>)>,
}

/// The UUID an offline server gives a name.
pub fn offline_uuid(name: &str) -> [u8; 16] {
    name_uuid(format!("OfflinePlayer:{name}").as_bytes())
}

/// Java's `UUID.nameUUIDFromBytes`: MD5, version 3, no namespace.
fn name_uuid(bytes: &[u8]) -> [u8; 16] {
    let d = openssl::hash::hash(openssl::hash::MessageDigest::md5(), bytes)
        .map(|d| d.to_vec())
        .unwrap_or_else(|_| vec![0; 16]);
    let mut u = [0u8; 16];
    u.copy_from_slice(&d[..16]);
    u[6] = (u[6] & 0x0f) | 0x30;
    u[8] = (u[8] & 0x3f) | 0x80;
    u
}

/// Minecraft's hex digest: SHA-1 read as a signed number (« - » and two's complement when
/// negative), without leading zeros.
pub fn server_hash(parts: &[&[u8]]) -> String {
    let mut h = openssl::sha::Sha1::new();
    for p in parts {
        h.update(p);
    }
    let mut d = h.finish();
    let negative = d[0] & 0x80 != 0;
    if negative {
        let mut carry = true;
        for b in d.iter_mut().rev() {
            *b = !*b;
            if carry {
                let (v, c) = b.overflowing_add(1);
                *b = v;
                carry = c;
            }
        }
    }
    let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
    let hex = hex.trim_start_matches('0');
    let hex = if hex.is_empty() { "0" } else { hex };
    if negative {
        format!("-{hex}")
    } else {
        hex.to_string()
    }
}

/// Asks the session server whether `name` joined with this hash (Mojang's `hasJoined`).
pub async fn has_joined(base: &str, name: &str, hash: &str) -> Option<Profile> {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let url = format!("{base}/session/minecraft/hasJoined?username={name}&serverId={hash}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let res = client.get(url).send().await.ok()?;
    if res.status() != reqwest::StatusCode::OK {
        return None;
    }
    let v: Value = res.json().await.ok()?;
    let id = uuid::Uuid::parse_str(v["id"].as_str()?).ok()?;
    let properties = v["properties"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    Some((
                        p["name"].as_str()?.to_string(),
                        p["value"].as_str()?.to_string(),
                        p["signature"].as_str().map(String::from),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Profile {
        id: *id.as_bytes(),
        name: v["name"].as_str()?.to_string(),
        properties,
    })
}

fn read_string(b: &mut Reader) -> Option<String> {
    let n = b.varint()? as usize;
    let s = b.b.get(b.at..b.at + n)?;
    b.at += n;
    String::from_utf8(s.to_vec()).ok()
}

fn read_bytes(b: &mut Reader) -> Option<Vec<u8>> {
    let n = b.varint()? as usize;
    if n > 1024 {
        return None;
    }
    let s = b.b.get(b.at..b.at + n)?.to_vec();
    b.at += n;
    Some(s)
}

/// A login's disconnect: its text as JSON.
async fn refuse_login(p: &mut Packets, text: &str) {
    let _ = p
        .send(
            L_DISCONNECT,
            &mc_string(&json!({ "text": text }).to_string()),
        )
        .await;
    let _ = p.raw(Duration::from_secs(2)).await;
}

/// The game, as the player's client sees it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Config,
    Play,
}

/// The whole connection of a player: `first` was read already (handshake, usually login
/// start). Ends by closing it.
pub async fn serve(s: TcpStream, first: &[u8], door: Door) {
    let _ = s.set_nodelay(true);
    let mut p = Packets::new(s, first);
    run(&mut p, &door).await;
    p.shutdown().await;
}

async fn run(p: &mut Packets, door: &Door) -> Option<()> {
    let soon = || Instant::now() + Duration::from_secs(15);
    let (id, hello) = p.next(soon()).await?;
    if id != 0 {
        return None;
    }
    let mut h = Reader { b: &hello, at: 0 };
    let protocol = h.varint()?;
    let host = read_string(&mut h)?;
    let host = host.split('\0').next().unwrap_or_default().to_string();
    let port = u16::from_be_bytes([*hello.get(h.at)?, *hello.get(h.at + 1)?]);
    let (id, start) = p.next(soon()).await?;
    if id != 0 {
        return None;
    }
    let ids = match ids(protocol) {
        Some(ids) if (FIRST..=LAST).contains(&protocol) => ids,
        _ => {
            tracing::info!("porte Java (proxy) : version non prise en charge ({protocol})");
            let r = (door.refusal)();
            refuse_login(
                p,
                &r.say(
                    "Version de Minecraft non prise en charge par la porte DevHub (1.21.6 à 26.3).",
                    "This Minecraft version isn't supported by the DevHub gate (1.21.6 to 26.3).",
                ),
            )
            .await;
            return None;
        }
    };
    let mut b = Reader { b: &start, at: 0 };
    let name = read_string(&mut b)?;

    // Encryption, then the account checked by Mojang, as an online server does.
    let (key, der) = KEY.as_ref()?;
    let token: [u8; 4] = rand_bytes();
    let mut req = mc_string("");
    varint(&mut req, der.len() as i32);
    req.extend(der);
    varint(&mut req, token.len() as i32);
    req.extend(token);
    req.push(1); // should authenticate
    p.send(L_ENCRYPTION, &req).await.ok()?;
    let (id, resp) = p.next(soon()).await?;
    if id != 0x01 {
        return None;
    }
    let mut b = Reader { b: &resp, at: 0 };
    let secret = read_bytes(&mut b)?;
    let their_token = read_bytes(&mut b)?;
    let decrypt = |data: &[u8]| {
        let mut out = vec![0u8; key.size() as usize];
        let n = key.private_decrypt(data, &mut out, Padding::PKCS1).ok()?;
        out.truncate(n);
        Some(out)
    };
    let secret: [u8; 16] = decrypt(&secret)?.try_into().ok()?;
    if decrypt(&their_token)? != token {
        return None;
    }
    p.crypt(&secret).ok()?;
    let hash = server_hash(&[b"", &secret, der]);
    let Some(profile) = has_joined(&door.session, &name, &hash).await else {
        tracing::info!("porte Java (proxy) : compte de {name} non vérifié par Mojang");
        let r = (door.refusal)();
        refuse_login(
            p,
            &r.say(
                "Compte Minecraft non vérifié. Relance le jeu et reconnecte-toi.",
                "Minecraft account not verified. Restart the game and sign in again.",
            ),
        )
        .await;
        return None;
    };
    tracing::info!(
        "porte Java (proxy) : {} vérifié par Mojang (protocole {protocol})",
        profile.name
    );

    let mut t = Vec::new();
    varint(&mut t, THRESHOLD as i32);
    p.send(L_COMPRESSION, &t).await.ok()?;
    p.compress(Some(THRESHOLD));
    // The UUID the server will use: the real one when forwarded, else the offline one.
    let uuid = if door.forward {
        profile.id
    } else {
        offline_uuid(&profile.name)
    };
    let mut success = uuid.to_vec();
    success.extend(mc_string(&profile.name));
    let props: &[(String, String, Option<String>)] = if door.forward {
        &profile.properties
    } else {
        &[]
    };
    varint(&mut success, props.len() as i32);
    for (k, v, sig) in props {
        success.extend(mc_string(k));
        success.extend(mc_string(v));
        match sig {
            Some(sig) => {
                success.push(1);
                success.extend(mc_string(sig));
            }
            None => success.push(0),
        }
    }
    if protocol >= 776 {
        success.extend(uuid::Uuid::new_v4().as_bytes());
    }
    p.send(L_SUCCESS, &success).await.ok()?;
    loop {
        let (id, _) = p.next(soon()).await?;
        if id == S_LOGIN_ACK {
            break;
        }
    }
    // The game's settings and brand come right away: kept, for each server connection.
    let mut settings = None;
    let mut payloads = Vec::new();
    let mut french = None;
    let until = Instant::now() + Duration::from_millis(800);
    while settings.is_none() || payloads.is_empty() {
        let Some((id, data)) = p.next(until).await else {
            break;
        };
        match id {
            S_SETTINGS => {
                french = super::locale_is_french(&data);
                settings = Some(data);
            }
            S_PAYLOAD if payloads.len() < 8 => payloads.push(data),
            _ => {}
        }
    }

    let mut game = Game {
        protocol,
        ids,
        host,
        port,
        profile,
        uuid,
        phase: Phase::Config,
        settings,
        payloads,
        french,
        portal_pack: None,
        server_pack: None,
        pack_loaded: false,
    };
    game.play(p, door).await
}

/// One player's game, from the configuration phase on.
struct Game {
    protocol: i32,
    ids: Ids,
    host: String,
    port: u16,
    profile: Profile,
    uuid: [u8; 16],
    phase: Phase,
    /// The game's settings and its payloads (brand), sent again to each server connection.
    settings: Option<Vec<u8>>,
    payloads: Vec<Vec<u8>>,
    french: Option<bool>,
    /// The portal's last pack: the game's answers about it are the portal's, not the server's.
    portal_pack: Option<[u8; 16]>,
    /// The server's pack, offered at the portal (`Door::pack`): the game's answer (0: loaded,
    /// DevHub answers the server's offer of it in the game's name).
    server_pack: Option<([u8; 16], Option<i32>)>,
    /// The game has the gate's pack (it stays loaded on the server, Mathéo).
    pack_loaded: bool,
}

/// Why the relay stopped.
enum Stop {
    Gone,
    Portal,
    Logout,
}

impl Game {
    async fn play(&mut self, p: &mut Packets, door: &Door) -> Option<()> {
        loop {
            if !(door.open)() {
                let r = (door.refusal)();
                self.back_to_config(p).await?;
                let pack = super::PACK_ID;
                self.portal_pack = Some(pack);
                // The server's pack too, the first time only: the game keeps it after.
                let mut status = None;
                let extra = match (&door.pack, self.server_pack) {
                    (Some(sp), None) => Some((sp, &mut status)),
                    _ => None,
                };
                let loaded = self.pack_loaded;
                let shown =
                    portal(p, &r, self.protocol, &mut self.french, pack, extra, loaded).await;
                // A menu was shown, so the game has the pack from now on.
                self.pack_loaded |= matches!(shown, Portal::Open | Portal::Close);
                if let (Some(sp), None) = (&door.pack, self.server_pack) {
                    self.server_pack = Some((sp.id, status));
                }
                match shown {
                    Portal::Open => {}
                    Portal::Close => {
                        let text = farewell(&r, self.french);
                        let (host, port) = (self.host.clone(), self.port);
                        return super::goodbye(p, &r, self.protocol, &host, port, &text).await;
                    }
                    Portal::NoPack => {
                        return end(p, &serde_json::from_str(&minecraft_disconnect(&r)).ok()?).await
                    }
                    Portal::Gone => return None,
                }
                super::show_transfer(p, &r, self.protocol).await?;
                let b = self.join(p, door).await;
                // The menu goes, the pack stays (Mathéo): taking it off made the game reload
                // its resources (the red Mojang screen) on the way in, and again at /logout.
                // The server's screens come next, in the gate's dark style; a server that
                // sends packs of its own still makes the game reload for them.
                p.send(c_clear_dialog(self.protocol), &[]).await.ok()?;
                match b {
                    Some(b) => match self.relay(p, b, door).await {
                        Stop::Gone => return None,
                        Stop::Portal => continue,
                        Stop::Logout => (door.logout)(&r),
                    },
                    None => return self.unreachable(p, &r).await,
                }
            } else {
                match self.join(p, door).await {
                    Some(b) => match self.relay(p, b, door).await {
                        Stop::Gone => return None,
                        Stop::Portal => continue,
                        Stop::Logout => (door.logout)(&(door.refusal)()),
                    },
                    None => return self.unreachable(p, &(door.refusal)()).await,
                }
            }
        }
    }

    async fn unreachable(&self, p: &mut Packets, r: &Refusal) -> Option<()> {
        let text = json!({ "text": r.say(
            "Le serveur ne répond pas pour l'instant. Réessaie dans un moment.",
            "The server isn't answering right now. Try again in a moment.",
        )});
        end(p, &text).await
    }

    /// Brings the game back to the configuration phase (from the play phase).
    async fn back_to_config(&mut self, p: &mut Packets) -> Option<()> {
        if self.phase == Phase::Config {
            return Some(());
        }
        p.send(self.ids.start_config, &[]).await.ok()?;
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let (id, _) = p.next(until).await?;
            if id == self.ids.config_ack {
                self.phase = Phase::Config;
                return Some(());
            }
        }
    }

    /// Logs into the server in the player's name; the game is in the configuration phase.
    async fn join(&mut self, p: &mut Packets, door: &Door) -> Option<Packets> {
        let addr = (door.backend)().await?;
        let s = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
            .await
            .ok()?
            .ok()?;
        let _ = s.set_nodelay(true);
        let mut b = Packets::to_server(s);
        let host = if door.forward {
            let props: Vec<Value> = self
                .profile
                .properties
                .iter()
                .map(|(k, v, sig)| match sig {
                    Some(sig) => json!({ "name": k, "value": v, "signature": sig }),
                    None => json!({ "name": k, "value": v }),
                })
                .collect();
            format!(
                "{}\0{}\0{}\0{}",
                self.host,
                door.ip,
                uuid::Uuid::from_bytes(self.uuid).simple(),
                Value::Array(props)
            )
        } else {
            self.host.clone()
        };
        let mut hello = Vec::new();
        varint(&mut hello, self.protocol);
        hello.extend(mc_string(&host));
        hello.extend(self.port.to_be_bytes());
        varint(&mut hello, 2);
        b.send(0, &hello).await.ok()?;
        let mut start = mc_string(&self.profile.name);
        start.extend(self.uuid);
        b.send(0, &start).await.ok()?;
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let (id, data) = b.next(until).await?;
            let mut r = Reader { b: &data, at: 0 };
            match id {
                L_COMPRESSION => {
                    let t = r.varint()?;
                    b.compress((t >= 0).then_some(t as usize));
                }
                L_SUCCESS => {
                    b.send(S_LOGIN_ACK, &[]).await.ok()?;
                    break;
                }
                L_DISCONNECT => {
                    let text = read_string(&mut r)?;
                    tracing::info!(
                        "porte Java (proxy) : le serveur refuse {}: {text}",
                        self.profile.name
                    );
                    let text: Value =
                        serde_json::from_str(&text).unwrap_or(json!({ "text": text }));
                    end(p, &text).await;
                    return None;
                }
                L_ENCRYPTION => {
                    tracing::info!("porte Java (proxy) : le serveur est en online-mode=true");
                    return None;
                }
                L_PLUGIN => {
                    // Not understood (a Velocity backend's forwarding, for one).
                    let mut out = Vec::new();
                    varint(&mut out, r.varint()?);
                    out.push(0);
                    b.send(S_PLUGIN_RESPONSE, &out).await.ok()?;
                }
                L_COOKIE => {
                    let mut out = mc_string(&read_string(&mut r)?);
                    out.push(0);
                    b.send(S_COOKIE_RESPONSE, &out).await.ok()?;
                }
                _ => return None,
            }
        }
        tracing::info!(
            "porte Java (proxy) : {} entre sur le serveur",
            self.profile.name
        );
        // The game said these when it came: the server hears them too.
        if let Some(s) = &self.settings {
            b.send(S_SETTINGS, s).await.ok()?;
        }
        for pl in &self.payloads {
            b.send(S_PAYLOAD, pl).await.ok()?;
        }
        Some(b)
    }

    /// Both ways until one side leaves, access closes (`Stop::Portal`) or the player types
    /// « /logout » (`Stop::Logout`).
    async fn relay(&mut self, p: &mut Packets, mut b: Packets, door: &Door) -> Stop {
        let logout = mc_string("logout");
        let mut check = tokio::time::interval(RECHECK);
        check.tick().await;
        loop {
            let far = Instant::now() + Duration::from_secs(3600);
            tokio::select! {
                f = p.rx.frame(far) => {
                    let Some(f) = f else { return Stop::Gone };
                    let Some((id, data)) = p.rx.decode(&f) else { return Stop::Gone };
                    match self.phase {
                        Phase::Play if id == self.ids.chat_command && data == logout => {
                            tracing::info!("porte Java (proxy) : /logout de {}", self.profile.name);
                            return Stop::Logout;
                        }
                        Phase::Play if id == self.ids.config_ack => self.phase = Phase::Config,
                        Phase::Config if id == S_FINISH => self.phase = Phase::Play,
                        Phase::Config if id == S_SETTINGS => self.settings = Some(data.clone()),
                        Phase::Play if id == self.ids.settings => self.settings = Some(data.clone()),
                        // Late answers to the portal (its keep-alive, a click on its menu,
                        // its pack): the server never asked, and Paper kicks for a keep-alive
                        // it didn't send (« without matching challenge »).
                        Phase::Config if self.for_portal(id, &data) => continue,
                        _ => {}
                    }
                    if b.send(id, &data).await.is_err() {
                        return self.server_left(p).await;
                    }
                }
                f = b.rx.frame(far) => {
                    let Some(f) = f else { return self.server_left(p).await };
                    // The server offers its pack, which the game loaded at the portal:
                    // DevHub answers for the game (accepted, downloaded, loaded), the game
                    // is not asked again (no second reload).
                    if self.phase == Phase::Config
                        && b.rx.peek_id(&f) == Some(C_PACK_PUSH)
                        && matches!(self.server_pack, Some((_, Some(0))))
                    {
                        if let (Some(sp), Some((_, data))) = (&door.pack, b.rx.decode(&f)) {
                            if sp.pushed_in(&data) {
                                for n in [3, 4, 0] {
                                    let mut answer = data[..16].to_vec();
                                    varint(&mut answer, n);
                                    if b.send(S_PACK_RESPONSE, &answer).await.is_err() {
                                        return self.server_left(p).await;
                                    }
                                }
                                tracing::info!("porte Java (proxy) : pack du serveur déjà chargé au portail");
                                continue;
                            }
                            if p.send(C_PACK_PUSH, &data).await.is_err() {
                                return Stop::Gone;
                            }
                            continue;
                        }
                    }
                    // The server's command list: « /logout » added, so the game offers it.
                    let commands = self.phase == Phase::Play
                        && b.rx.peek_id(&f).is_some_and(|id| self.ids.commands.contains(&id));
                    let sent = if commands {
                        match b.rx.decode(&f) {
                            Some((id, data)) => {
                                let data = with_logout(&data).unwrap_or(data);
                                p.send(id, &data).await
                            }
                            None => return self.server_left(p).await,
                        }
                    } else if b.rx.threshold() == p.tx.threshold() {
                        p.tx.send_frame(&f).await
                    } else {
                        match b.rx.decode(&f) {
                            Some((id, data)) => p.send(id, &data).await,
                            None => return self.server_left(p).await,
                        }
                    };
                    if sent.is_err() {
                        return Stop::Gone;
                    }
                }
                _ = check.tick() => {
                    if !(door.open)() {
                        tracing::info!("porte Java (proxy) : accès fermé, {} revient au portail", self.profile.name);
                        return Stop::Portal;
                    }
                }
            }
        }
    }

    /// Whether a configuration packet from the game answers the portal, not the server.
    fn for_portal(&self, id: i32, data: &[u8]) -> bool {
        match id {
            // The portal's keep-alive is 0; a server's is its clock.
            S_KEEP_ALIVE => data == 0i64.to_be_bytes(),
            S_CUSTOM_CLICK => super::click(data).is_some(),
            S_PACK_RESPONSE => {
                self.portal_pack.is_some_and(|u| data.starts_with(&u))
                    || self.server_pack.is_some_and(|(u, _)| data.starts_with(&u))
            }
            _ => false,
        }
    }

    /// The server closed: what it said, if anything, was passed on; the game is left.
    async fn server_left(&mut self, p: &mut Packets) -> Stop {
        tracing::info!(
            "porte Java (proxy) : le serveur a fermé la partie de {}",
            self.profile.name
        );
        let _ = p.raw(Duration::from_secs(2)).await;
        Stop::Gone
    }
}

fn rand_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    let _ = openssl::rand::rand_bytes(&mut b);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn logout_joins_the_servers_commands() {
        // Root (children: 1), « help » (literal, executable), root index 0.
        let mut tree = vec![2, 0x00, 1, 1, 0x05, 0];
        tree.extend(mc_string("help"));
        tree.push(0);
        let out = with_logout(&tree).expect("a command tree");
        let mut want = vec![3, 0x00, 2, 1, 2, 0x05, 0];
        want.extend(mc_string("help"));
        want.extend([0x05, 0]);
        want.extend(mc_string("logout"));
        want.push(0);
        assert_eq!(out, want);
        // Already there: left alone; not a command tree: left alone.
        assert_eq!(with_logout(&out), None);
        assert_eq!(with_logout(&[1, 2, 3]), None);
        assert_eq!(with_logout(&[5, 0, 1, 9, 0]), None);
    }

    #[test]
    fn a_servers_pack_goes_through_a_variable_unchanged() {
        let sp = ServerPack::from_properties(
            "resource-pack=https\\://packs.example.com/w\\=1.zip\nresource-pack-sha1=ab12\nrequire-resource-pack=true\n",
        )
        .unwrap();
        assert_eq!(sp.url, "https://packs.example.com/w=1.zip");
        assert_eq!(ServerPack::from_properties(&sp.properties()), Some(sp));
    }

    #[test]
    fn a_servers_pack_is_read_from_its_properties() {
        let sp = test_pack();
        assert_eq!(sp.url, "https://packs.example.com/world.zip");
        assert_eq!(sp.hash, "abcdef");
        assert!(!sp.forced);
        // No id given: the server's own, a name-based UUID of the URL.
        assert_eq!(sp.id, name_uuid(sp.url.as_bytes()));
        let given = ServerPack::from_properties(
            "resource-pack=http\\://a.example.com/p.zip\nrequire-resource-pack=true\nresource-pack-id=0123456789abcdef0123456789abcdef\n",
        )
        .unwrap();
        assert!(given.forced);
        assert_eq!(given.id[..2], [0x01, 0x23]);
        assert_eq!(
            ServerPack::from_properties("resource-pack=\nmotd=x\n"),
            None
        );
        // The server's push is known by its URL.
        let mut push = [9u8; 16].to_vec();
        push.extend(mc_string(&sp.url));
        push.extend(mc_string(""));
        assert!(sp.pushed_in(&push));
        assert!(!given.pushed_in(&push));
    }

    #[test]
    fn hashes_and_uuids_are_minecraft_s() {
        // Known values of Minecraft's digest (wiki.vg).
        assert_eq!(
            server_hash(&[b"Notch"]),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            server_hash(&[b"jeb_"]),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            server_hash(&[b"simon"]),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
        // Offline UUID of "Notch": known value.
        assert_eq!(
            uuid::Uuid::from_bytes(offline_uuid("Notch")).to_string(),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
        assert!(ids(777).is_some() && ids(771).is_some() && ids(770).is_none());
    }

    /// A session server that says yes to everyone.
    async fn session() -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&b[..n]).to_string();
                assert!(req.contains("hasJoined?username=Steve&serverId="));
                let body = r#"{"id":"0123456789abcdef0123456789abcdef","name":"Steve","properties":[{"name":"textures","value":"eyJ0In0=","signature":"c2ln"}]}"#;
                let _ = s
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        format!("http://{addr}")
    }

    /// The pack the test server declares (its `server.properties`).
    fn test_pack() -> ServerPack {
        ServerPack::from_properties(
            "resource-pack=https\\://packs.example.com/world.zip\nresource-pack-sha1=ABCDEF\n",
        )
        .unwrap()
    }

    /// An offline server: login (compression 64), its pack offered and loaded, then
    /// « finish configuration », then a play packet; it counts its connections and notes a
    /// « logout » if one ever reaches it.
    async fn server(
        joins: Arc<AtomicUsize>,
        saw_logout: Arc<AtomicBool>,
        hosts: Arc<std::sync::Mutex<Vec<String>>>,
        stray: Arc<AtomicBool>,
    ) -> SocketAddr {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                joins.fetch_add(1, Ordering::SeqCst);
                let (saw_logout, hosts, stray) = (saw_logout.clone(), hosts.clone(), stray.clone());
                tokio::spawn(async move {
                    let mut b = Packets::new(s, &[]);
                    let soon = || Instant::now() + Duration::from_secs(5);
                    let (_, hello) = b.next(soon()).await.unwrap();
                    let mut r = Reader { b: &hello, at: 0 };
                    r.varint();
                    hosts.lock().unwrap().push(read_string(&mut r).unwrap());
                    let (_, start) = b.next(soon()).await.unwrap();
                    let mut r = Reader { b: &start, at: 0 };
                    assert_eq!(read_string(&mut r).unwrap(), "Steve");
                    let mut t = Vec::new();
                    varint(&mut t, 64);
                    b.send(L_COMPRESSION, &t).await.unwrap();
                    b.compress(Some(64));
                    let mut ok = start[r.at..r.at + 16].to_vec();
                    ok.extend(mc_string("Steve"));
                    ok.push(0);
                    ok.extend([5u8; 16]);
                    b.send(L_SUCCESS, &ok).await.unwrap();
                    let (id, _) = b.next(soon()).await.unwrap();
                    assert_eq!(id, S_LOGIN_ACK);
                    // Its pack, as a server sends it: then it waits for « loaded ».
                    let sp = test_pack();
                    let mut push = sp.id.to_vec();
                    push.extend(mc_string(&sp.url));
                    push.extend(mc_string(&sp.hash));
                    push.extend([1, 0]);
                    b.send(C_PACK_PUSH, &push).await.unwrap();
                    loop {
                        let (id, data) = b.next(soon()).await.unwrap();
                        if id == S_PACK_RESPONSE && data[..16] == sp.id {
                            if data[16] == 0 {
                                break;
                            }
                        } else if [S_KEEP_ALIVE, S_PACK_RESPONSE, S_CUSTOM_CLICK].contains(&id) {
                            stray.store(true, Ordering::SeqCst);
                        }
                    }
                    b.send(0x03, &[]).await.unwrap(); // finish configuration
                    let mut config = true;
                    loop {
                        let Some((id, data)) = b.next(soon()).await else {
                            return;
                        };
                        // It never sent a keep-alive, a pack or a menu.
                        if config && [S_KEEP_ALIVE, S_PACK_RESPONSE, S_CUSTOM_CLICK].contains(&id) {
                            stray.store(true, Ordering::SeqCst);
                        }
                        if id == S_FINISH {
                            config = false;
                            b.send(0x40, &[1u8; 300]).await.unwrap(); // a play packet
                        }
                        if data == mc_string("logout") {
                            saw_logout.store(true, Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        addr
    }

    /// The whole way of a player: account checked, server joined, « /logout » (the server
    /// never hears it) brings the portal, access opened again: the server again.
    #[tokio::test]
    async fn a_player_joins_logs_out_and_comes_back() {
        let protocol = 777;
        let joins = Arc::new(AtomicUsize::new(0));
        let saw_logout = Arc::new(AtomicBool::new(false));
        let hosts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stray = Arc::new(AtomicBool::new(false));
        let backend = server(
            joins.clone(),
            saw_logout.clone(),
            hosts.clone(),
            stray.clone(),
        )
        .await;
        let open = Arc::new(AtomicBool::new(true));
        let logged_out = Arc::new(AtomicBool::new(false));
        let (o1, o2, o3, lo) = (open.clone(), open.clone(), open.clone(), logged_out.clone());
        let door = Door {
            ip: "203.0.113.7".parse().unwrap(),
            open: Arc::new(move || o1.load(Ordering::SeqCst)),
            refusal: Arc::new(move || {
                let o = o2.clone();
                Refusal {
                    link: "https://dev.example.com/a/K7F3QZ".into(),
                    qr: "DEV.EXAMPLE.COM/A/K7F3QZ".into(),
                    mysql: false,
                    lang: super::super::super::Lang::Fr,
                    watch: Some(super::super::super::Watch {
                        open: Arc::new(move || o.load(Ordering::SeqCst)),
                        transferring: Arc::new(|| {}),
                        leaving: Arc::new(|_| {}),
                        renew: None,
                        age: 0,
                    }),
                }
            }),
            logout: Arc::new(move |_| {
                o3.store(false, Ordering::SeqCst);
                lo.store(true, Ordering::SeqCst);
            }),
            backend: Arc::new(move || Box::pin(async move { Some(backend) })),
            forward: true,
            session: session().await,
            pack: Some(test_pack()),
        };
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let mut hello = Vec::new();
        varint(&mut hello, protocol);
        hello.extend(mc_string("play.example.com"));
        hello.extend(25565u16.to_be_bytes());
        varint(&mut hello, 2);
        let mut first = crate::portguard::reply::packet(0, &hello);
        let mut start = mc_string("Steve");
        start.extend([7u8; 16]);
        first.extend(crate::portguard::reply::packet(0, &start));
        let gate = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            serve(s, &first, door).await;
        });

        // The game's side.
        let mut c = Packets::new(TcpStream::connect(addr).await.unwrap(), &[]);
        let soon = || Instant::now() + Duration::from_secs(10);
        let (id, req) = c.next(soon()).await.unwrap();
        assert_eq!(id, L_ENCRYPTION);
        let mut r = Reader { b: &req, at: 0 };
        assert_eq!(read_string(&mut r).unwrap(), "");
        let der = read_bytes(&mut r).unwrap();
        let token = read_bytes(&mut r).unwrap();
        let key = Rsa::public_key_from_der(&der).unwrap();
        let secret = [3u8; 16];
        let enc = |d: &[u8]| {
            let mut out = vec![0u8; key.size() as usize];
            let n = key.public_encrypt(d, &mut out, Padding::PKCS1).unwrap();
            out.truncate(n);
            out
        };
        let mut resp = Vec::new();
        let (es, et) = (enc(&secret), enc(&token));
        varint(&mut resp, es.len() as i32);
        resp.extend(es);
        varint(&mut resp, et.len() as i32);
        resp.extend(et);
        c.send(0x01, &resp).await.unwrap();
        c.crypt(&secret).unwrap();
        let (id, t) = c.next(soon()).await.unwrap();
        assert_eq!(id, L_COMPRESSION);
        assert_eq!(Reader { b: &t, at: 0 }.varint(), Some(THRESHOLD as i32));
        c.compress(Some(THRESHOLD));
        let (id, ok) = c.next(soon()).await.unwrap();
        assert_eq!(id, L_SUCCESS);
        // Forwarded: the real UUID, with the skin.
        assert_eq!(
            ok[..16],
            *uuid::Uuid::parse_str("0123456789abcdef0123456789abcdef")
                .unwrap()
                .as_bytes()
        );
        assert!(ok.windows(8).any(|w| w == b"textures"));
        c.send(S_LOGIN_ACK, &[]).await.unwrap();
        c.send(S_SETTINGS, &mc_string("en_us")).await.unwrap();
        let mut brand = mc_string("minecraft:brand");
        brand.extend(mc_string("vanilla"));
        c.send(S_PAYLOAD, &brand).await.unwrap();

        // Open: straight to the server, its configuration (its pack, which the game loads)
        // then its world.
        let sp = test_pack();
        let (id, push) = c.next(soon()).await.unwrap();
        assert_eq!(
            (id, &push[..16]),
            (C_PACK_PUSH, &sp.id[..]),
            "the server's pack"
        );
        let mut loaded = sp.id.to_vec();
        loaded.push(0);
        c.send(S_PACK_RESPONSE, &loaded).await.unwrap();
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x03, "the server's « finish configuration »");
        c.send(S_FINISH, &[]).await.unwrap();
        let (id, data) = c.next(soon()).await.unwrap();
        assert_eq!((id, data.len()), (0x40, 300));
        assert_eq!(joins.load(Ordering::SeqCst), 1);
        // BungeeCord's forwarding: address, UUID, skin.
        let host = hosts.lock().unwrap()[0].clone();
        assert!(host.starts_with(
            "play.example.com\u{0}203.0.113.7\u{0}0123456789abcdef0123456789abcdef\u{0}["
        ));

        // « /logout »: back to the configuration phase, then the portal.
        c.send(0x07, &mc_string("logout")).await.unwrap();
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x78, "start configuration");
        assert!(logged_out.load(Ordering::SeqCst));
        c.send(0x10, &[]).await.unwrap(); // configuration acknowledged
        let (id, push) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x09, "the portal's pack");
        let pack = push[..16].to_vec();
        // Then the server's, on top: the game loads both at once.
        let (id, push) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x09, "the server's pack, at the portal");
        assert_eq!(push[..16], sp.id);
        assert!(push.windows(sp.url.len()).any(|w| w == sp.url.as_bytes()));
        let mut loaded = pack.clone();
        loaded.push(0);
        c.send(0x06, &loaded).await.unwrap();
        let mut theirs = sp.id.to_vec();
        theirs.push(0);
        c.send(0x06, &theirs).await.unwrap();
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x13, "the menu");
        // Opened from a phone: the transfer screen, then the server again.
        open.store(true, Ordering::SeqCst);
        let (id, body) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x13);
        assert!(body.windows(21).any(|w| w == b"devhub.transfer.title"));
        // The pack stays loaded (no reload screen): only the menu goes.
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x12, "the menu cleared, the pack kept");
        // The server offers its pack again: the gate answers for the game, which already
        // has it (no second reload).
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x03, "the server's « finish configuration », again");
        assert_eq!(joins.load(Ordering::SeqCst), 2);
        // Late answers to the portal: its keep-alive, a click, its pack gone. The server
        // never hears them (Paper kicks for a keep-alive it didn't send).
        c.send(S_KEEP_ALIVE, &0i64.to_be_bytes()).await.unwrap();
        let mut click = mc_string("devhub:open");
        click.push(0);
        c.send(S_CUSTOM_CLICK, &click).await.unwrap();
        let mut gone = pack.clone();
        gone.push(0);
        c.send(S_PACK_RESPONSE, &gone).await.unwrap();
        c.send(S_FINISH, &[]).await.unwrap();
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x40);
        assert!(
            !stray.load(Ordering::SeqCst),
            "the server heard the portal's answers"
        );
        assert!(!saw_logout.load(Ordering::SeqCst));

        // « /logout » again, then « Fermer » on the menu: « À bientôt ! » and the link.
        c.send(0x07, &mc_string("logout")).await.unwrap();
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x78, "start configuration");
        c.send(0x10, &[]).await.unwrap();
        // The game still has the pack: no offer again (no reload), the menu at once.
        let (id, _) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x13, "the menu, without the pack offered again");
        let mut close = mc_string("devhub:close");
        close.push(0);
        c.send(S_CUSTOM_CLICK, &close).await.unwrap();
        // Sent back to the address it typed, where its login hears « À bientôt ! ».
        let (id, body) = c.next(soon()).await.unwrap();
        assert_eq!(id, 0x0C, "transfer (26.3)");
        let mut want = mc_string("play.example.com");
        varint(&mut want, 25565);
        assert_eq!(body, want);
        // The connection closes (the game leaves on its own, or DevHub closes after 2 s).
        drop(c);
        let _ = tokio::time::timeout(Duration::from_secs(5), gate).await;
    }
}
