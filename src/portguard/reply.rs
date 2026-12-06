//! What a refused connection gets: « connecte-toi sur … » written in its app's own protocol
//! when DevHub recognises it (Minecraft Java and Bedrock, HTTP, PostgreSQL, MySQL/MariaDB,
//! Redis), plain text otherwise (telnet, netcat, SSH best effort). Only the first bytes the
//! client sends are read, with short time limits; nothing reaches the container.

use super::qr::Qr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Where the refused person goes, and how to write it.
pub mod java;

pub struct Refusal {
    /// The access page for this address ("https://dev.example.com/a/K7F3QZ2M").
    pub link: String,
    /// The same, in capitals: a smaller QR code (alphanumeric mode).
    pub qr: String,
    /// Nothing sent first by the client is most likely a MySQL / MariaDB client (the server
    /// speaks first there).
    pub mysql: bool,
    /// The language of the message, chosen for the project (`Lang::of`).
    pub lang: Lang,
    /// What the Java menu asks about this address while the player waits.
    pub watch: Option<Watch>,
}

/// The refused address, watched while a Java player waits on the menu (`java`).
#[derive(Clone)]
pub struct Watch {
    /// Whether the address has been opened since.
    pub open: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    /// Called just before the game is sent back: its next connection is a transfer.
    pub transferring: std::sync::Arc<dyn Fn() + Send + Sync>,
    /// Called just before the game is sent back after « Fermer », with the login disconnect
    /// (JSON text) to show it when it comes back: the game shows a disconnect for sure only
    /// in the login phase (« Connexion au serveur » screen); in the configuration phase,
    /// with the menu, it stayed on it (seen in 26.3, even with the menu cleared first).
    pub leaving: std::sync::Arc<dyn Fn(String) + Send + Sync>,
    /// A new link and its QR code text for the menu (the former link stays valid until its
    /// own end: a phone may have it open), None when DevHub has none to give; no renewal
    /// at all (and no countdown) without it.
    pub renew: Option<std::sync::Arc<dyn Fn() -> Option<(String, String)> + Send + Sync>>,
    /// How long ago (seconds) the refusal's link was given: a game that comes back shows
    /// the same QR code with the time it has left.
    pub age: u64,
}

/// Language of the refusals: the game doesn't say the player's before DevHub answers, so the
/// project chooses it (French unless set).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Lang {
    #[default]
    Fr,
    En,
    Both,
}

impl Lang {
    pub const ALL: [(Lang, &'static str, &'static str); 3] = [
        (Lang::Fr, "fr", "Français"),
        (Lang::En, "en", "English"),
        (Lang::Both, "both", "Français et anglais"),
    ];

    pub fn of(code: Option<&str>) -> Lang {
        Lang::ALL
            .iter()
            .find(|l| Some(l.1) == code)
            .map(|l| l.0)
            .unwrap_or_default()
    }

    pub fn code(self) -> &'static str {
        Lang::ALL
            .iter()
            .find(|l| l.0 == self)
            .map(|l| l.1)
            .unwrap_or("fr")
    }
}

impl Refusal {
    /// The French, the English, or both joined by " / ".
    fn say(&self, fr: &str, en: &str) -> String {
        match self.lang {
            Lang::Fr => fr.into(),
            Lang::En => en.into(),
            Lang::Both => format!("{fr} / {en}"),
        }
    }
    fn short(&self) -> &str {
        self.link
            .split_once("://")
            .map(|x| x.1)
            .unwrap_or(&self.link)
    }
    fn sentence(&self) -> String {
        match self.lang {
            Lang::Fr => format!("Serveur privé : connecte-toi à DevHub pour entrer, sur {}", self.link),
            Lang::En => format!("Private server: sign in to DevHub to join, at {}", self.link),
            Lang::Both => format!("Serveur privé, connecte-toi à DevHub pour entrer / Private server, sign in to DevHub to join: {}", self.link),
        }
    }
}

/// The app the first bytes look like.
#[derive(Debug, PartialEq)]
pub enum Proto {
    MinecraftStatus { protocol: i32 },
    MinecraftLogin { protocol: i32 },
    MinecraftLegacy,
    Http,
    Postgres,
    PostgresSsl,
    Redis,
    Ssh,
    Tls,
    Other,
}

pub fn sniff(b: &[u8]) -> Proto {
    const METHODS: [&[u8]; 9] = [
        b"GET ",
        b"POST ",
        b"HEAD ",
        b"PUT ",
        b"DELETE ",
        b"OPTIONS ",
        b"PATCH ",
        b"CONNECT ",
        b"PRI * ",
    ];
    if b.starts_with(b"SSH-") {
        return Proto::Ssh;
    }
    if METHODS.iter().any(|m| b.starts_with(m)) {
        return Proto::Http;
    }
    if b.len() >= 8
        && b[..4] == [0, 0, 0, 8]
        && (b[4..8] == [0x04, 0xd2, 0x16, 0x2f] || b[4..8] == [0x04, 0xd2, 0x16, 0x30])
    {
        return Proto::PostgresSsl;
    }
    if b.len() >= 8 && b[4..8] == [0, 3, 0, 0] {
        return Proto::Postgres;
    }
    if b.first() == Some(&b'*') {
        return Proto::Redis;
    }
    if b.first() == Some(&0x16) {
        return Proto::Tls;
    }
    if b.first() == Some(&0xFE) {
        return Proto::MinecraftLegacy;
    }
    if let Some((protocol, next)) = handshake(b) {
        return if next == 1 {
            Proto::MinecraftStatus { protocol }
        } else {
            Proto::MinecraftLogin { protocol }
        };
    }
    Proto::Other
}

/// Minecraft Java's handshake: length, id 0, protocol version, server address, port, next
/// state (1 status, 2 login, 3 transfer).
fn handshake(b: &[u8]) -> Option<(i32, i32)> {
    let mut r = Reader { b, at: 0 };
    let len = r.varint()?;
    if !(6..=300).contains(&len) || r.varint()? != 0 {
        return None;
    }
    let protocol = r.varint()?;
    let addr_len = r.varint()?;
    if !(0..=255).contains(&addr_len) {
        return None;
    }
    r.at += addr_len as usize + 2;
    let next = r.varint()?;
    (1..=3).contains(&next).then_some((protocol, next))
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn varint(&mut self) -> Option<i32> {
        let mut v: u32 = 0;
        for i in 0..5 {
            let byte = *self.b.get(self.at)?;
            self.at += 1;
            v |= ((byte & 0x7f) as u32) << (7 * i);
            if byte & 0x80 == 0 {
                return Some(v as i32);
            }
        }
        None
    }
}

fn varint(out: &mut Vec<u8>, v: i32) {
    let mut v = v as u32;
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// A Minecraft packet: length, id, data.
fn packet(id: i32, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    varint(&mut body, id);
    body.extend_from_slice(data);
    let mut out = Vec::new();
    varint(&mut out, body.len() as i32);
    out.extend(body);
    out
}

/// The status ping (id 1, a long) among the packets received, to echo back as is.
fn ping_packet(b: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader { b, at: 0 };
    while r.at < b.len() {
        let start = r.at;
        let len = r.varint()? as usize;
        let body = r.at;
        if body + len > b.len() {
            return None;
        }
        if len == 9 && b[body] == 1 {
            return Some(b[start..body + len].to_vec());
        }
        r.at = body + len;
    }
    None
}

fn mc_string(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    varint(&mut out, s.len() as i32);
    out.extend_from_slice(s.as_bytes());
    out
}

/// The server list entry: the message in place of the description, the QR code as its icon.
pub fn minecraft_status(r: &Refusal, protocol: i32) -> String {
    let icon = Qr::new(&r.qr, 2)
        .filter(|q| q.width <= 32)
        .or_else(|| Qr::new(&r.qr, 1));
    let mut v = serde_json::json!({
        "version": { "name": "DevHub", "protocol": protocol },
        "players": { "max": 0, "online": 0 },
        "description": { "text": "", "extra": [
            { "text": r.say("Serveur privé", "Private server"), "color": "gold", "bold": true },
            { "text": format!(" · {}\n", r.say("connecte-toi", "sign in")), "color": "gray" },
            { "text": r.short(), "color": "aqua" },
        ]},
    });
    if let Some(q) = icon {
        let png = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, q.png64());
        v["favicon"] = format!("data:image/png;base64,{png}").into();
    }
    v.to_string()
}

/// The disconnect screen: the link, then the QR code in coloured squares (one per module,
/// white on black) for a phone to scan. Minecraft draws each "█" a pixel smaller than its
/// place, and a shadow a pixel down and right: a shadow of the square's own colour fills that
/// gap (no grid between the squares; `shadow_color`, ignored before 1.21.4). A one-module
/// margin and three lines of text keep the screen's button in view.
pub fn minecraft_disconnect(r: &Refusal) -> String {
    const WHITE: i64 = 0xFFFF_FFFF_u32 as i32 as i64;
    const BLACK: i64 = 0xFF00_0000_u32 as i32 as i64;
    let mut extra = vec![
        serde_json::json!({ "text": format!("{}\n", r.say("Serveur privé", "Private server")), "color": "gold", "bold": true }),
        serde_json::json!({ "text": format!("{} ", r.say("Connecte-toi à DevHub :", "Sign in to DevHub:")), "color": "white" }),
        serde_json::json!({ "text": format!("{}\n", r.link), "color": "aqua" }),
    ];
    if let Some(q) = Qr::new(&r.qr, 1) {
        extra.push(serde_json::json!({ "text": format!("{}\n", r.say("ou scanne ce QR code avec ton téléphone :", "or scan this QR code with your phone:")), "color": "gray" }));
        for y in 0..q.width {
            let mut x = 0;
            while x < q.width {
                let dark = q.dark(x, y);
                let run = (x..q.width).take_while(|&i| q.dark(i, y) == dark).count();
                extra.push(serde_json::json!({
                    "text": "█".repeat(run),
                    "color": if dark { "black" } else { "white" },
                    "shadow_color": if dark { BLACK } else { WHITE },
                }));
                x += run;
            }
            extra.push(serde_json::json!({ "text": "\n" }));
        }
    }
    serde_json::json!({ "text": "", "extra": extra }).to_string()
}

/// Bedrock's server list before 26.60 answers a RakNet "unconnected ping" (id 1 or 2): the
/// message goes in the server's name. Joining isn't answered (it would take the whole RakNet handshake).
pub fn raknet_pong(ping: &[u8], r: &Refusal, port: u16) -> Option<Vec<u8>> {
    const MAGIC: [u8; 16] = [
        0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56,
        0x78,
    ];
    if ping.len() < 33 || !matches!(ping[0], 0x01 | 0x02) || ping[9..25] != MAGIC {
        return None;
    }
    let guid: u64 = 0x4465_7648_7562_0001; // "DevHub"
                                           // Its own fields are separated by ";": none in the message.
    let line = format!(
        "MCPE;§6{}§r - {};800;1.21;0;0;{guid};{};Survival;1;{port};{port};",
        r.say("Serveur privé", "Private server"),
        r.short().replace(';', ""),
        "DevHub"
    );
    let mut out = vec![0x1c];
    out.extend_from_slice(&ping[1..9]);
    out.extend(guid.to_be_bytes());
    out.extend(MAGIC);
    out.extend((line.len() as u16).to_be_bytes());
    out.extend(line.as_bytes());
    Some(out)
}

/// Bedrock since 26.60 (NetherNet): the server list asks `GET /v1/join` on the TCP port and
/// shows its `name`, cut after some 33 characters: the link goes there, alone; joining isn't answered (it would take the whole
/// WebRTC handshake). `protocol` is the one of the servers of that time, the list only uses it
/// to say whether the versions match.
pub fn nethernet_status(r: &Refusal) -> Vec<u8> {
    nethernet_status_at(r, crate::db::now())
}

/// The list asks again every few seconds while it's open: the name shows the link two
/// times out of three, and in between what to do with it.
fn nethernet_status_at(r: &Refusal, now: i64) -> Vec<u8> {
    // About 33 characters of the name are shown: a word in red (the game's font has no
    // padlock), then the link in blue, short enough not to be cut.
    let name = if (now / 4) % 3 == 2 {
        format!(
            "§e§l{}",
            r.say("Connecte-toi sur ce lien !", "Sign in at this link!")
        )
    } else {
        format!(
            "§c§l{}§r §b{}",
            if r.lang == Lang::En {
                "PRIVATE"
            } else {
                "PRIVÉ"
            },
            r.short()
        )
    };
    let body = serde_json::json!({
        "name": name,
        "protocol": 2225,
        "version": "1.26.66",
        "level": r.say("Connecte-toi à DevHub", "Sign in to DevHub"),
        "players": 0,
        "maxPlayers": 0,
        "gameType": 0,
    })
    .to_string();
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes()
}

/// The disconnect screen of a refused Bedrock player (`gate`): Bedrock shows it whole, in
/// plain text (it writes "§" codes as they are there, so there are none). The QR code uses the
/// glyphs of the font pack the gate sends (`Qr::glyphs`), not the screen's blocks: those are
/// shorter than a line, and the stripes left between lines stop phones reading it. The glyphs
/// carry the code to the gate, which draws it as an image in a pack of the player's own and
/// shows it in a form in the world; the disconnect screen keeps only the text.
pub fn bedrock_disconnect(r: &Refusal) -> String {
    let mut out = format!(
        "{}\n\n{}\n{}\n\n{}",
        r.say("Serveur privé", "Private server"),
        r.say(
            "Pour entrer, connecte-toi à DevHub sur :",
            "To join, sign in to DevHub at:"
        ),
        r.short(),
        r.say(
            "Puis reviens et rejoins le serveur.",
            "Then come back and join the server."
        )
    );
    if let Some(q) = Qr::new(&r.qr, 2) {
        out.push_str(&format!(
            "\n\n{}\n{}",
            r.say("Ou scanne ce QR code :", "Or scan this QR code:"),
            q.glyphs()
        ));
    }
    out
}

/// A refused TCP connection that isn't answered here: a Bedrock join, for the gate.
pub struct Handoff {
    pub stream: TcpStream,
    pub first: Vec<u8>,
    /// A Java game for the menu (`java::serve`), which lasts up to `java::WAIT`: served
    /// by the caller, out of the few seconds a refusal's answer is given.
    pub java: bool,
}

/// Answers a refused TCP connection, then closes it; a Bedrock join (`POST /v1/join/…`) is
/// handed back instead, for `gate`, and a Java game that gets the menu, for `java::serve`.
pub async fn tcp(mut s: TcpStream, r: &Refusal) -> std::io::Result<Option<Handoff>> {
    let mut buf = vec![0u8; 2048];
    let wait = if r.mysql {
        Duration::from_millis(600)
    } else {
        Duration::from_millis(2500)
    };
    let n = match timeout(wait, s.read(&mut buf)).await {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => return Err(e),
        Err(_) => 0,
    };
    buf.truncate(n);
    tcp_after(s, buf, r).await
}

/// `tcp`, the client's first bytes read already.
pub async fn tcp_after(
    mut s: TcpStream,
    first: Vec<u8>,
    r: &Refusal,
) -> std::io::Result<Option<Handoff>> {
    let n = first.len();
    let mut buf = vec![0u8; 2048];
    let first = &first[..];
    if first.starts_with(b"POST /v1/join/") {
        return Ok(Some(Handoff {
            stream: s,
            first: first.to_vec(),
            java: false,
        }));
    }
    if let Proto::MinecraftLogin { protocol } = sniff(first) {
        if protocol >= java::FIRST && java::pack_url(r).is_some() {
            return Ok(Some(Handoff {
                stream: s,
                first: first.to_vec(),
                java: true,
            }));
        }
    }
    let out: Vec<u8> = if n == 0 {
        if r.mysql {
            mysql_error(&r.sentence())
        } else {
            text(r).into_bytes()
        }
    } else {
        match sniff(first) {
            Proto::MinecraftLogin { .. } => packet(0, &mc_string(&minecraft_disconnect(r))),
            Proto::MinecraftStatus { protocol } => {
                s.write_all(&packet(0, &mc_string(&minecraft_status(r, protocol))))
                    .await?;
                // The client measures the ping next (id 1, 8 bytes): echoed.
                let mut seen: Vec<u8> = first.to_vec();
                for _ in 0..4 {
                    if let Some(ping) = ping_packet(&seen) {
                        s.write_all(&ping).await?;
                        break;
                    }
                    match timeout(Duration::from_secs(3), s.read(&mut buf)).await {
                        Ok(Ok(n)) if n > 0 => seen.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                }
                Vec::new()
            }
            Proto::MinecraftLegacy => legacy_kick(r),
            Proto::Http if first.starts_with(b"GET /v1/join") => nethernet_status(r),
            Proto::Http => {
                let body = format!("<!doctype html><meta charset=utf-8><title>Serveur privé / Private server</title><p>Serveur privé. <a href=\"{0}\">Connecte-toi à DevHub</a> pour entrer.</p><p lang=en>Private server. <a href=\"{0}\">Sign in to DevHub</a> to join.</p>", r.link);
                format!("HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", r.link, body.len()).into_bytes()
            }
            Proto::PostgresSsl => {
                // "No SSL": the client then sends its startup message, answered with the error.
                s.write_all(b"N").await?;
                let _ = timeout(Duration::from_secs(3), s.read(&mut buf)).await;
                postgres_error(&r.sentence())
            }
            Proto::Postgres => postgres_error(&r.sentence()),
            Proto::Redis => format!("-ERR {}\r\n", r.sentence()).into_bytes(),
            Proto::Tls => Vec::new(),
            Proto::Ssh | Proto::Other => text(r).into_bytes(),
        }
    };
    if !out.is_empty() {
        s.write_all(&out).await?;
    }
    finish(s).await;
    Ok(None)
}

/// Closes after reading what the client still sends: closing with unread data would reset
/// the connection, and the client could lose the answer.
async fn finish(mut s: TcpStream) {
    let _ = s.flush().await;
    let _ = s.shutdown().await;
    let mut sink = [0u8; 1024];
    let _ = timeout(Duration::from_secs(2), async {
        while let Ok(n) = s.read(&mut sink).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
}

fn text(r: &Refusal) -> String {
    let mut out = format!("\r\n{}\r\n\r\n", r.sentence());
    if let Some(q) = Qr::new(&r.qr, 2) {
        out.push_str(&format!(
            "{}\r\n\r\n",
            r.say(
                "Ou scanne ce QR code avec ton téléphone :",
                "Or scan this QR code with your phone:"
            )
        ));
        out.push_str(&q.terminal());
        out.push_str("\r\n");
    }
    out
}

/// PostgreSQL ErrorResponse: severity, code 28000 (invalid authorization), message.
fn postgres_error(msg: &str) -> Vec<u8> {
    let mut fields = Vec::new();
    for (k, v) in [
        (b'S', "FATAL"),
        (b'V', "FATAL"),
        (b'C', "28000"),
        (b'M', msg),
    ] {
        fields.push(k);
        fields.extend_from_slice(v.as_bytes());
        fields.push(0);
    }
    fields.push(0);
    let mut out = vec![b'E'];
    out.extend(((fields.len() + 4) as u32).to_be_bytes());
    out.extend(fields);
    out
}

/// MySQL's first packet as an error, as the server writes "host not allowed" (1130).
fn mysql_error(msg: &str) -> Vec<u8> {
    let mut payload = vec![0xff];
    payload.extend(1130u16.to_le_bytes());
    payload.extend_from_slice(msg.as_bytes());
    let len = payload.len() as u32;
    let mut out = len.to_le_bytes()[..3].to_vec();
    out.push(0); // sequence
    out.extend(payload);
    out
}

/// The server list ping of old clients (0xFE): a kick packet in UTF-16.
fn legacy_kick(r: &Refusal) -> Vec<u8> {
    let s = format!(
        "§1\0127\0DevHub\0{} - {}\00\00",
        r.say("Serveur privé", "Private server"),
        r.short()
    );
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = vec![0xff];
    out.extend((units.len() as u16).to_be_bytes());
    for u in units {
        out.extend(u.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal() -> Refusal {
        Refusal {
            link: "https://dev.example.com/a/K7F3QZ2M".into(),
            qr: "HTTPS://DEV.EXAMPLE.COM/A/K7F3QZ2M".into(),
            mysql: false,
            lang: Lang::Fr,
            watch: None,
        }
    }

    #[test]
    fn every_refusal_speaks_the_projects_language() {
        // The language can't be known before refusing (neither Minecraft sends it that early):
        // the project chooses it.
        let all = |lang: Lang| {
            let r = Refusal { lang, ..refusal() };
            let mut ping = vec![0x01];
            ping.extend(0u64.to_be_bytes());
            ping.extend([
                0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34,
                0x56, 0x78,
            ]);
            ping.extend(0u64.to_be_bytes());
            let bedrock =
                String::from_utf8_lossy(&raknet_pong(&ping, &r, 19132).unwrap()).into_owned();
            let legacy: Vec<u16> = legacy_kick(&r)[3..]
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            [
                minecraft_status(&r, 767),
                minecraft_disconnect(&r),
                bedrock,
                String::from_utf16_lossy(&legacy),
                text(&r),
                r.sentence(),
            ]
        };
        let nethernet = |lang: Lang| {
            String::from_utf8(nethernet_status_at(&Refusal { lang, ..refusal() }, 0)).unwrap()
        };
        let hint = String::from_utf8(nethernet_status_at(&refusal(), 8)).unwrap();
        assert!(
            hint.contains("Connecte-toi sur ce lien !") && !hint.contains("/a/K7F3QZ2M"),
            "{hint}"
        );
        assert!(
            nethernet(Lang::Fr).starts_with("HTTP/1.1 200 OK\r\n")
                && nethernet(Lang::Fr).contains("dev.example.com/a/K7F3QZ2M")
        );
        let (head, body) = nethernet(Lang::En)
            .split_once("\r\n\r\n")
            .map(|(h, b)| (h.to_string(), b.to_string()))
            .unwrap();
        assert!(head.contains(&format!("Content-Length: {}", body.len())));
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["name"], "§c§lPRIVATE§r §bdev.example.com/a/K7F3QZ2M");
        let screen = bedrock_disconnect(&Refusal {
            lang: Lang::Fr,
            ..refusal()
        });
        assert!(
            screen.contains("Serveur privé")
                && screen.contains("\ndev.example.com/a/K7F3QZ2M\n")
                && !screen.contains('§')
                && !screen.contains("Private"),
            "{screen}"
        );
        // The QR code is drawn with the gate's font pack glyphs (U+E900–E903), not with the
        // screen's blocks: those are 35 px tall for 50 px lines (1.26.65) and leave a dark
        // stripe under each line (tried with a phone).
        assert!(!screen.contains(['█', '▀', '▄']));
        assert!(screen.contains("Ou scanne ce QR code :\n\u{E900}"));
        assert_eq!(v["level"], "Sign in to DevHub");
        for out in all(Lang::Fr) {
            assert!(
                out.contains("Serveur privé") && !out.contains("Private server"),
                "{out}"
            );
        }
        for out in all(Lang::En) {
            assert!(
                !out.contains("Serveur privé") && out.contains("Private server"),
                "{out}"
            );
        }
        for out in all(Lang::Both) {
            assert!(
                out.contains("Serveur privé") && out.contains("Private server"),
                "{out}"
            );
        }
        assert_eq!(Lang::of(None), Lang::Fr);
        assert_eq!(Lang::of(Some("both")), Lang::Both);
        assert_eq!(Lang::of(Some("xx")), Lang::Fr);
    }

    /// A Java game that gets the menu is handed back to the caller (it lasts minutes, out
    /// of the few seconds a refusal's answer is given); an older one gets its disconnect.
    #[tokio::test]
    async fn a_java_game_for_the_menu_is_handed_back() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        for (protocol, handed) in [(777, true), (767, false)] {
            let mut hs = Vec::new();
            varint(&mut hs, protocol);
            hs.extend(mc_string("play.example.com"));
            hs.extend(25565u16.to_be_bytes());
            varint(&mut hs, 2);
            let _client = TcpStream::connect(addr).await.unwrap();
            let (s, _) = l.accept().await.unwrap();
            let h = tcp_after(s, packet(0, &hs), &refusal()).await.unwrap();
            assert_eq!(h.map(|h| h.java), handed.then_some(true), "{protocol}");
        }
    }

    #[test]
    fn recognises_the_apps() {
        // Minecraft 1.21 handshake for play.example.com:25565, next state 2 (login).
        let mut hs = Vec::new();
        varint(&mut hs, 767);
        hs.extend(mc_string("play.example.com"));
        hs.extend(25565u16.to_be_bytes());
        varint(&mut hs, 2);
        let login = packet(0, &hs);
        assert_eq!(sniff(&login), Proto::MinecraftLogin { protocol: 767 });
        *hs.last_mut().unwrap() = 1;
        assert_eq!(
            sniff(&packet(0, &hs)),
            Proto::MinecraftStatus { protocol: 767 }
        );
        let mut seen = packet(0, &hs);
        seen.extend(packet(0, &[]));
        let ping = packet(1, &99u64.to_be_bytes());
        seen.extend(&ping);
        assert_eq!(ping_packet(&seen), Some(ping));
        assert_eq!(sniff(b"GET / HTTP/1.1\r\n"), Proto::Http);
        assert_eq!(sniff(b"SSH-2.0-OpenSSH_9.6\r\n"), Proto::Ssh);
        assert_eq!(
            sniff(&[0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]),
            Proto::PostgresSsl
        );
        assert_eq!(sniff(&[0, 0, 0, 40, 0, 3, 0, 0, b'u']), Proto::Postgres);
        assert_eq!(sniff(b"*1\r\n$4\r\nPING\r\n"), Proto::Redis);
        assert_eq!(sniff(&[0xfe, 0x01]), Proto::MinecraftLegacy);
        assert_eq!(sniff(b"hello"), Proto::Other);
    }

    #[test]
    fn minecraft_answers_carry_the_link_and_the_code() {
        let r = refusal();
        let s: serde_json::Value = serde_json::from_str(&minecraft_status(&r, 767)).unwrap();
        assert_eq!(s["version"]["protocol"], 767);
        assert!(s["favicon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(s["description"]
            .to_string()
            .contains("dev.example.com/a/K7F3QZ2M"));
        let d = minecraft_disconnect(&r);
        assert!(d.contains("https://dev.example.com/a/K7F3QZ2M") && d.contains('█'));
        // Squares without a grid: each one's shadow is its own colour.
        assert!(d.contains("\"shadow_color\":-1") && d.contains("\"shadow_color\":-16777216"));
        assert!(serde_json::from_str::<serde_json::Value>(&d).is_ok());
    }

    #[test]
    fn bedrock_pong_echoes_the_ping_time() {
        let mut ping = vec![0x01];
        ping.extend(42u64.to_be_bytes());
        ping.extend([
            0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34,
            0x56, 0x78,
        ]);
        ping.extend(7u64.to_be_bytes());
        let pong = raknet_pong(&ping, &refusal(), 19132).unwrap();
        assert_eq!(pong[0], 0x1c);
        assert_eq!(&pong[1..9], &42u64.to_be_bytes());
        assert!(String::from_utf8_lossy(&pong[35..]).starts_with("MCPE;"));
        assert!(raknet_pong(&[0x05, 0, 0], &refusal(), 19132).is_none());
    }

    #[test]
    fn database_errors_are_well_framed() {
        let pg = postgres_error("non");
        assert_eq!(pg[0], b'E');
        assert_eq!(
            u32::from_be_bytes(pg[1..5].try_into().unwrap()) as usize,
            pg.len() - 1
        );
        let my = mysql_error("non");
        assert_eq!(
            u32::from_le_bytes([my[0], my[1], my[2], 0]) as usize,
            my.len() - 4
        );
        assert_eq!(my[4], 0xff);
    }
}
