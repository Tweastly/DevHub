//! A refused Minecraft Java player, from 1.21.6 (protocol 771): instead of refusing at the
//! login, DevHub takes them into the configuration phase, sends a small resource pack whose
//! font has one character drawn as the QR code (served by DevHub, `pack`), then shows the
//! message and that character in a dialog (the pack is loaded while connected; the game
//! drops it once disconnected). Closing the dialog ends with the text on the disconnect
//! screen. A refused or failed pack ends with the QR code in squares (`minecraft_disconnect`).

use super::{mc_string, minecraft_disconnect, packet, varint, Reader, Refusal};
use crate::portguard::qr::{crc32, Qr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout, Instant};

/// First protocol with dialogs (1.21.6), and the configuration packets below.
pub const FIRST: i32 = 771;
/// The character of the pack's font drawn as the QR code.
pub const GLYPH: char = '\u{E000}';
/// Its height on screen (GUI pixels): two per module of a 25-module code.
const HEIGHT: usize = 50;
/// How long the dialog stays before the player is sent away anyway.
const WAIT: Duration = Duration::from_secs(300);

// Configuration phase (1.21.6 to 26.1).
const C_DISCONNECT: i32 = 0x02;
const C_KEEP_ALIVE: i32 = 0x04;
const C_PACK_PUSH: i32 = 0x09;
/// Show Dialog: 0x13 from 26.3 (protocol 777), where `post_effects` (0x0A) moved the
/// packets after it by one.
fn c_show_dialog(protocol: i32) -> i32 {
    if protocol >= 777 {
        0x13
    } else {
        0x12
    }
}
const S_PACK_RESPONSE: i32 = 0x06;
const S_CUSTOM_CLICK: i32 = 0x08;

/// Where the pack of a refusal is served (`/a/<code>/pack.zip`), when it has a code.
pub fn pack_url(r: &Refusal) -> Option<String> {
    r.link
        .contains("/a/")
        .then(|| format!("{}/pack.zip", r.link))
}

/// The resource pack: `pack.mcmeta`, a bitmap font `devhub:qr` whose only character is the
/// QR code of `qr_text`, and its texture. A zip of stored files.
pub fn pack(qr_text: &str) -> Option<Vec<u8>> {
    let q = Qr::new(qr_text, 2)?;
    let scale = (200 / q.width).max(1);
    let font = serde_json::json!({ "providers": [{
        "type": "bitmap",
        "file": "devhub:font/qr.png",
        "height": HEIGHT,
        "ascent": HEIGHT - 2,
        "chars": [GLYPH.to_string()],
    }]});
    let meta = serde_json::json!({ "pack": {
        "description": "DevHub: QR code",
        "pack_format": 63,
        "supported_formats": [15, 1000],
        "min_format": 15,
        "max_format": 1000,
    }});
    let (fr, en) = (lang_file(true), lang_file(false));
    Some(zip(&[
        ("pack.mcmeta", meta.to_string().into_bytes()),
        ("assets/devhub/font/qr.json", font.to_string().into_bytes()),
        ("assets/devhub/textures/font/qr.png", q.png_rgba(scale)),
        // The game reads the dialog's texts in its own language: French for French, English
        // (the game's fallback) for the others.
        ("assets/devhub/lang/en_us.json", en),
        ("assets/devhub/lang/fr_fr.json", fr.clone()),
        ("assets/devhub/lang/fr_ca.json", fr.clone()),
        ("assets/devhub/lang/fr_be.json", fr.clone()),
        ("assets/devhub/lang/fr_ch.json", fr),
    ]))
}

/// The dialog's texts (`devhub.*`), in French or in English.
const TEXTS: [(&str, &str, &str); 5] = [
    ("devhub.title", "Serveur privé", "Private server"),
    (
        "devhub.sign_in",
        "Connecte-toi à DevHub :",
        "Sign in to DevHub:",
    ),
    (
        "devhub.scan",
        "ou scanne ce QR code avec ton téléphone :",
        "or scan this QR code with your phone:",
    ),
    ("devhub.close", "Fermer", "Close"),
    (
        "devhub.back",
        "Puis reviens et rejoins le serveur.",
        "Then come back and join the server.",
    ),
];

fn lang_file(french: bool) -> Vec<u8> {
    let m: serde_json::Map<String, serde_json::Value> = TEXTS
        .iter()
        .map(|(k, f, e)| (k.to_string(), (if french { *f } else { *e }).into()))
        .collect();
    serde_json::Value::Object(m).to_string().into_bytes()
}

/// A text of the pack's language files, in the game's language; the project's language
/// (`fallback`) when the pack isn't loaded.
fn tr(key: &str, r: &Refusal) -> serde_json::Value {
    let (_, f, e) = TEXTS.iter().find(|t| t.0 == key).expect("a known text");
    serde_json::json!({ "translate": key, "fallback": r.say(f, e) })
}

/// A zip of stored (uncompressed) files.
fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let crc = crc32(data);
        let offset = out.len() as u32;
        let head = |sig: u32, central: bool| {
            let mut h = Vec::new();
            h.extend(sig.to_le_bytes());
            if central {
                h.extend(20u16.to_le_bytes()); // made by
            }
            h.extend(20u16.to_le_bytes()); // needed
            h.extend(0u16.to_le_bytes()); // flags
            h.extend(0u16.to_le_bytes()); // stored
            h.extend(0u32.to_le_bytes()); // time, date
            h.extend(crc.to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // extra
            if central {
                h.extend([0u8; 8]); // comment, disk, internal attributes
                h.extend(0u32.to_le_bytes()); // external attributes
                h.extend(offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend(head(0x0403_4b50, false));
        out.extend_from_slice(data);
        central.extend(head(0x0201_4b50, true));
    }
    let at = out.len() as u32;
    let size = central.len() as u32;
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// Network NBT (no root name) of a JSON value: objects are compounds, arrays lists, strings,
/// booleans as bytes, whole numbers as ints. Text components and dialogs travel this way.
pub fn nbt(v: &serde_json::Value) -> Vec<u8> {
    let mut out = vec![tag(v)];
    payload(&mut out, v);
    out
}

fn tag(v: &serde_json::Value) -> u8 {
    use serde_json::Value::*;
    match v {
        Object(_) => 10,
        Array(_) => 9,
        String(_) => 8,
        Bool(_) => 1,
        Number(n) if n.is_i64() => 3,
        Number(_) => 6,
        Null => 8,
    }
}

fn payload(out: &mut Vec<u8>, v: &serde_json::Value) {
    use serde_json::Value::*;
    match v {
        Object(m) => {
            for (k, v) in m {
                out.push(tag(v));
                mutf8(out, k);
                payload(out, v);
            }
            out.push(0);
        }
        Array(a) => {
            out.push(a.first().map_or(0, tag));
            out.extend((a.len() as i32).to_be_bytes());
            for v in a {
                payload(out, v);
            }
        }
        String(s) => mutf8(out, s),
        Null => mutf8(out, ""),
        Bool(b) => out.push(*b as u8),
        Number(n) => match n.as_i64() {
            Some(i) => out.extend((i as i32).to_be_bytes()),
            None => out.extend(n.as_f64().unwrap_or(0.0).to_be_bytes()),
        },
    }
}

/// Java's "modified UTF-8": length first, NUL on two bytes, characters past U+FFFF as their
/// two UTF-16 halves.
fn mutf8(out: &mut Vec<u8>, s: &str) {
    let mut b = Vec::new();
    for u in s.encode_utf16() {
        match u {
            1..=0x7f => b.push(u as u8),
            0 | 0x80..=0x7ff => {
                b.push(0xc0 | (u >> 6) as u8);
                b.push(0x80 | (u & 0x3f) as u8);
            }
            _ => {
                b.push(0xe0 | (u >> 12) as u8);
                b.push(0x80 | ((u >> 6) & 0x3f) as u8);
                b.push(0x80 | (u & 0x3f) as u8);
            }
        }
    }
    out.extend((b.len() as u16).to_be_bytes());
    out.extend(b);
}

/// The dialog: title, the message with the link, then the QR code character.
pub fn dialog(r: &Refusal) -> serde_json::Value {
    serde_json::json!({
        "type": "minecraft:notice",
        "title": { "text": "", "extra": [tr("devhub.title", r)], "color": "gold", "bold": true },
        "body": [
            { "type": "minecraft:plain_message", "width": 300, "contents": { "text": "", "extra": [
                { "text": "", "extra": [tr("devhub.sign_in", r), { "text": "\n" }], "color": "white" },
                { "text": r.short(), "color": "aqua" },
                { "text": "\n\n", "extra": [tr("devhub.scan", r)], "color": "gray" },
            ]}},
            // The character rises from its baseline: blank lines above make room for it.
            { "type": "minecraft:plain_message", "width": 300, "contents": {
                "text": format!("{}{GLYPH}", "\n".repeat(HEIGHT / 9)), "font": "devhub:qr",
                "color": "white", "shadow_color": 0,
            }},
        ],
        "can_close_with_escape": false,
        "pause": false,
        "action": {
            "label": { "text": "", "extra": [tr("devhub.close", r)] },
            "action": { "type": "minecraft:custom", "id": "devhub:close" },
        },
    })
}

/// The disconnect screen after the dialog: the text and the link, without the QR code.
pub fn farewell(r: &Refusal) -> serde_json::Value {
    serde_json::json!({ "text": "", "extra": [
        { "text": "", "extra": [tr("devhub.title", r), { "text": "\n" }], "color": "gold", "bold": true },
        { "text": "", "extra": [tr("devhub.sign_in", r), { "text": " " }], "color": "white" },
        { "text": format!("{}\n", r.short()), "color": "aqua" },
        { "text": "", "extra": [tr("devhub.back", r)], "color": "gray" },
    ]})
}

/// Packets read from the connection, one at a time (uncompressed: none is asked).
struct Packets {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Packets {
    async fn next(&mut self, until: Instant) -> Option<(i32, Vec<u8>)> {
        loop {
            let mut r = Reader {
                b: &self.buf,
                at: 0,
            };
            if let Some(len) = r.varint() {
                let start = r.at;
                let len = len as usize;
                if len > 1 << 20 {
                    return None;
                }
                if self.buf.len() >= start + len {
                    let body: Vec<u8> = self.buf[start..start + len].to_vec();
                    self.buf.drain(..start + len);
                    let mut b = Reader { b: &body, at: 0 };
                    let id = b.varint()?;
                    return Some((id, body[b.at..].to_vec()));
                }
            }
            let mut chunk = [0u8; 4096];
            let n = tokio::time::timeout_at(until, self.s.read(&mut chunk))
                .await
                .ok()?
                .ok()?;
            if n == 0 {
                return None;
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
    async fn send(&mut self, id: i32, data: &[u8]) -> std::io::Result<()> {
        self.s.write_all(&packet(id, data)).await
    }
}

/// The whole exchange with a refused player: `first` holds the handshake (and usually the
/// login start). Ends by closing the connection.
pub async fn serve(s: TcpStream, first: &[u8], r: &Refusal) {
    let mut p = Packets {
        s,
        buf: first.to_vec(),
    };
    let _ = timeout(WAIT + Duration::from_secs(90), exchange(&mut p, r)).await;
    let _ = p.s.flush().await;
    let _ = p.s.shutdown().await;
}

async fn exchange(p: &mut Packets, r: &Refusal) -> Option<()> {
    let soon = || Instant::now() + Duration::from_secs(15);
    let (id, hello) = p.next(soon()).await?; // handshake
    if id != 0 {
        return None;
    }
    let protocol = Reader { b: &hello, at: 0 }.varint()?;
    // Login start: name, UUID. Answered with a success (offline: nothing checked).
    let (id, body) = p.next(soon()).await?;
    if id != 0 {
        return None;
    }
    let mut b = Reader { b: &body, at: 0 };
    let name_len = b.varint()? as usize;
    let name = body.get(b.at..b.at + name_len)?.to_vec();
    let uuid = body.get(b.at + name_len..b.at + name_len + 16)?.to_vec();
    let mut success = uuid.clone();
    varint(&mut success, name.len() as i32);
    success.extend(&name);
    varint(&mut success, 0); // properties
    if protocol >= 776 {
        // 26.2+: the play session's ID.
        success.extend(uuid::Uuid::new_v4().as_bytes());
    }
    p.send(0x02, &success).await.ok()?;
    loop {
        let (id, _) = p.next(soon()).await?;
        if id == 0x03 {
            break; // login acknowledged: configuration
        }
    }
    let Some(url) = pack_url(r) else {
        return end(p, &serde_json::from_str(&minecraft_disconnect(r)).ok()?).await;
    };
    let pack_id = *uuid::Uuid::new_v4().as_bytes();
    let mut push = pack_id.to_vec();
    push.extend(mc_string(&url));
    push.extend(mc_string("")); // no hash: built for this player
    push.push(0); // not forced: a refusal falls back to the squares
    push.push(1);
    push.extend(nbt(&serde_json::json!({
        "text": r.say("Ce petit pack affiche le QR code pour te connecter.", "This small pack shows the QR code to sign in."),
    })));
    p.send(C_PACK_PUSH, &push).await.ok()?;
    let mut ping = Instant::now() + Duration::from_secs(10);
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        let (id, body) = match p.next(ping.min(until)).await {
            Some(x) => x,
            None if Instant::now() >= until => break,
            None if Instant::now() >= ping => {
                p.send(C_KEEP_ALIVE, &0i64.to_be_bytes()).await.ok()?;
                ping = Instant::now() + Duration::from_secs(10);
                continue;
            }
            None => return None,
        };
        if id == S_PACK_RESPONSE && body.len() > 16 && body[..16] == pack_id {
            match (Reader {
                b: &body[16..],
                at: 0,
            })
            .varint()?
            {
                0 => return dialog_then_end(p, r, protocol).await,
                3 | 4 => continue, // accepted, downloaded
                _ => break,
            }
        }
    }
    end(p, &serde_json::from_str(&minecraft_disconnect(r)).ok()?).await
}

async fn dialog_then_end(p: &mut Packets, r: &Refusal, protocol: i32) -> Option<()> {
    p.send(c_show_dialog(protocol), &nbt(&dialog(r)))
        .await
        .ok()?;
    let until = Instant::now() + WAIT;
    let mut ping = Instant::now() + Duration::from_secs(10);
    loop {
        match p.next(ping.min(until)).await {
            Some((S_CUSTOM_CLICK, _)) => break,
            Some(_) => {}
            None if Instant::now() >= until => break,
            None if Instant::now() >= ping => {
                p.send(C_KEEP_ALIVE, &0i64.to_be_bytes()).await.ok()?;
                ping = Instant::now() + Duration::from_secs(10);
            }
            None => return None,
        }
    }
    end(p, &farewell(r)).await
}

async fn end(p: &mut Packets, text: &serde_json::Value) -> Option<()> {
    p.send(C_DISCONNECT, &nbt(text)).await.ok()?;
    let _ = timeout(Duration::from_secs(2), p.s.read(&mut [0u8; 256])).await;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nbt_writes_text_components() {
        let v = serde_json::json!({ "text": "a", "bold": true });
        let b = nbt(&v);
        assert_eq!(b[0], 10);
        // "bold": byte 1, then "text": string "a", then the end.
        assert!(b
            .windows(8)
            .any(|w| w == [1, 0, 4, b'b', b'o', b'l', b'd', 1]));
        assert!(b
            .windows(10)
            .any(|w| w == [8, 0, 4, b't', b'e', b'x', b't', 0, 1, b'a']));
        assert_eq!(*b.last().unwrap(), 0);
        let mut s = Vec::new();
        mutf8(&mut s, "\u{E000}\0");
        assert_eq!(s, [0, 5, 0xee, 0x80, 0x80, 0xc0, 0x80]);
    }

    #[test]
    fn the_pack_is_a_zip_with_the_font() {
        let z = pack("DEV.EXAMPLE.COM/A/K7F3QZ").unwrap();
        assert_eq!(&z[..4], b"PK\x03\x04");
        for name in [
            "pack.mcmeta",
            "assets/devhub/font/qr.json",
            "assets/devhub/textures/font/qr.png",
        ] {
            assert!(
                z.windows(name.len()).any(|w| w == name.as_bytes()),
                "{name}"
            );
        }
        assert!(z.windows(8).any(|w| w == b"\x89PNG\r\n\x1a\n"));
        // End of central directory: the font, its texture, the meta and five language files.
        let end = z.len() - 22;
        assert_eq!(&z[end..end + 4], b"PK\x05\x06");
        assert_eq!(z[end + 10], 8);
    }

    #[test]
    fn the_dialog_carries_the_link_and_the_glyph() {
        let r = Refusal {
            link: "https://dev.example.com/a/K7F3QZ".into(),
            qr: "DEV.EXAMPLE.COM/A/K7F3QZ".into(),
            mysql: false,
            lang: super::super::Lang::Fr,
        };
        let d = dialog(&r).to_string();
        assert!(
            d.contains("dev.example.com/a/K7F3QZ")
                && d.contains('\u{E000}')
                && d.contains("devhub:qr")
        );
        assert_eq!(
            pack_url(&r).unwrap(),
            "https://dev.example.com/a/K7F3QZ/pack.zip"
        );
        assert!(!farewell(&r).to_string().contains('\u{E000}'));
        // Texts in the game's language, from the pack, with the project's as fallback.
        assert!(
            d.contains(r#""translate":"devhub.title""#)
                && d.contains(r#""fallback":"Serveur privé""#)
        );
        let z = pack("DEV.EXAMPLE.COM/A/K7F3QZ").unwrap();
        for (name, text) in [
            ("assets/devhub/lang/fr_fr.json", "Serveur privé"),
            ("assets/devhub/lang/en_us.json", "Private server"),
        ] {
            let at = z
                .windows(name.len())
                .position(|w| w == name.as_bytes())
                .expect(name);
            let rest = &z[at..(at + 600).min(z.len())];
            assert!(
                rest.windows(text.len()).any(|w| w == text.as_bytes()),
                "{name}"
            );
        }
    }

    /// A game client's side of the whole exchange, packet by packet: login, pack, dialog,
    /// then the disconnect screen once the dialog is closed.
    #[tokio::test]
    async fn a_player_gets_the_pack_then_the_dialog() {
        player_exchange(772).await; // 1.21.7
    }

    /// 26.3: the login success ends with the session's ID, and Show Dialog is 0x13.
    #[tokio::test]
    async fn a_26_3_player_gets_the_pack_then_the_dialog() {
        player_exchange(777).await;
    }

    async fn player_exchange(protocol: i32) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let r = Refusal {
            link: "https://dev.example.com/a/K7F3QZ".into(),
            qr: "DEV.EXAMPLE.COM/A/K7F3QZ".into(),
            mysql: false,
            lang: super::super::Lang::Fr,
        };
        // Handshake (protocol 772, next state login) and login start, in one read.
        let mut hello = Vec::new();
        varint(&mut hello, protocol);
        hello.extend(mc_string("play.example.com"));
        hello.extend(25565u16.to_be_bytes());
        varint(&mut hello, 2);
        let mut first = packet(0, &hello);
        let mut start = mc_string("Steve");
        start.extend([7u8; 16]);
        first.extend(packet(0, &start));
        let server = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            serve(s, &first, &r).await;
        });
        let c = TcpStream::connect(addr).await.unwrap();
        let mut p = Packets {
            s: c,
            buf: Vec::new(),
        };
        let soon = || Instant::now() + Duration::from_secs(5);
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, 0x02, "login success");
        assert_eq!(&body[..16], &[7u8; 16]);
        // UUID, "Steve", no properties, then (26.2+) the session's ID.
        let session = if protocol >= 776 { 16 } else { 0 };
        assert_eq!(body.len(), 16 + 1 + 5 + 1 + session, "login success size");
        p.send(0x03, &[]).await.unwrap(); // login acknowledged
        p.send(0x00, &mc_string("fr_fr")).await.unwrap(); // client information (ignored)
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, C_PACK_PUSH);
        let pack_id = body[..16].to_vec();
        let mut url = Reader {
            b: &body[16..],
            at: 0,
        };
        let n = url.varint().unwrap() as usize;
        assert_eq!(
            &body[16 + url.at..16 + url.at + n],
            b"https://dev.example.com/a/K7F3QZ/pack.zip"
        );
        for result in [3, 4, 0] {
            let mut answer = pack_id.clone();
            varint(&mut answer, result);
            p.send(S_PACK_RESPONSE, &answer).await.unwrap();
        }
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, if protocol >= 777 { 0x13 } else { 0x12 }, "show dialog");
        assert!(
            body.windows(3).any(|w| w == "\u{E000}".as_bytes()),
            "the QR code character"
        );
        let mut click = mc_string("devhub:close");
        click.push(0); // no payload
        p.send(S_CUSTOM_CLICK, &click).await.unwrap();
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, C_DISCONNECT);
        assert!(body.windows(23).any(|w| w == b"dev.example.com/a/K7F3Q"));
        drop(p);
        server.await.unwrap();
    }
}
