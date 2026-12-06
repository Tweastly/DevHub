//! A refused Minecraft Java player, from 1.21.6 (protocol 771): instead of refusing at the
//! login, DevHub acts as a server of its own. It takes them into the configuration phase,
//! sends a resource pack made for them (served by DevHub, `pack`: DevHub's fonts, its
//! pictures, the QR code, the game's backgrounds made dark), then shows a full-screen menu
//! in two columns, like the Bedrock gate's (`screen`). While it is shown, DevHub watches
//! the address: once it is opened (from a phone, by the QR code), or when the player says
//! so, the game is sent back to the address they typed (Transfer packet), where DevHub now
//! relays them to the server (`portguard`, the transfer marked as a plain login there, so the
//! server needs no setting). The game drops the pack when it leaves. Closing the menu ends
//! with the text on the disconnect screen. A refused or failed pack ends with the QR code in
//! squares (`minecraft_disconnect`).

pub mod proxy;
mod screen;
pub mod wire;

use super::{mc_string, minecraft_disconnect, varint, Reader, Refusal};
use crate::portguard::qr::crc32;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::{timeout, Instant};
use wire::Packets;

/// First protocol with dialogs (1.21.6), and the configuration packets below.
pub const FIRST: i32 = 771;
/// How long the menu stays before the player is sent away anyway (20 min, Mathéo).
pub const WAIT: Duration = Duration::from_secs(20 * 60);
/// How long the wheel turns in the open button, access still closed, before the button
/// comes back (Mathéo's choice, same as the Bedrock gate).
const BUSY: Duration = Duration::from_secs(3);
/// How often DevHub checks whether the address was opened, while the menu is shown.
const POLL: Duration = Duration::from_secs(1);
/// How long a QR code (and its link) stays on the menu before a new one, like the Bedrock
/// gate's (`qrEvery`, 15 min, Mathéo); the countdown under it.
pub const QR_EVERY: Duration = Duration::from_secs(15 * 60);

// Configuration phase (1.21.6 to 26.1).
const C_DISCONNECT: i32 = 0x02;
const C_KEEP_ALIVE: i32 = 0x04;
const C_PACK_PUSH: i32 = 0x09;
/// From 26.3 (protocol 777), `post_effects` (0x0A) moved the packets after it by one.
fn shifted(protocol: i32, id: i32) -> i32 {
    if protocol >= 777 {
        id + 1
    } else {
        id
    }
}
fn c_transfer(protocol: i32) -> i32 {
    shifted(protocol, 0x0B)
}
fn c_show_dialog(protocol: i32) -> i32 {
    shifted(protocol, 0x12)
}
pub fn c_clear_dialog(protocol: i32) -> i32 {
    shifted(protocol, 0x11)
}
const S_PACK_RESPONSE: i32 = 0x06;
const S_CLIENT_INFO: i32 = 0x00;
const S_CUSTOM_CLICK: i32 = 0x08;

/// Where the pack of a refusal is served (`/a/<code>/pack.zip`), when it has a code.
pub fn pack_url(r: &Refusal) -> Option<String> {
    (r.link.contains("/a/") && screen::draws(&r.qr)).then(|| format!("{}/pack.zip", r.link))
}

/// The pack is the same for every player (the QR code is in the menu's text): one id and
/// one hash, so the game downloads it once and keeps a single copy.
pub const PACK_ID: [u8; 16] = *b"DevHub-gate-pack";

/// The resource pack, the same for everyone, and its SHA-1 (hex), made once.
pub fn pack() -> Option<&'static (Vec<u8>, String)> {
    static PACK: std::sync::OnceLock<Option<(Vec<u8>, String)>> = std::sync::OnceLock::new();
    PACK.get_or_init(|| {
        let zip = build_pack()?;
        let hash = openssl::sha::sha1(&zip)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Some((zip, hash))
    })
    .as_ref()
}

/// The resource pack: a zip of stored files.
fn build_pack() -> Option<Vec<u8>> {
    let meta = serde_json::json!({ "pack": {
        "description": "DevHub",
        "pack_format": 63,
        "supported_formats": [15, 1000],
        "min_format": 15,
        "max_format": 1000,
    }});
    let mut files = vec![("pack.mcmeta".to_string(), meta.to_string().into_bytes())];
    files.extend(screen::files()?);
    Some(zip(&files))
}

/// A zip of stored (uncompressed) files.
fn zip<N: AsRef<str>>(files: &[(N, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let name = name.as_ref();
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
                h.extend([0u8; 6]); // comment length, disk, internal attributes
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

/// The disconnect screen after the menu (« Fermer », or the wait over), like the Bedrock
/// gate's: « À bientôt ! » and the link to join later, in plain text (the game may have
/// dropped the pack by then). `french`: the game's language, from its settings (`locale`),
/// else the project's.
pub fn farewell(r: &Refusal, french: Option<bool>) -> serde_json::Value {
    let say = |fr: &str, en: &str| match french {
        Some(true) => fr.to_string(),
        Some(false) => en.to_string(),
        None => r.say(fr, en),
    };
    serde_json::json!({ "text": "", "extra": [
        { "text": format!("{}\n\n", say("À bientôt !", "See you soon!")), "color": "white", "bold": true },
        { "text": say("Pour entrer, connecte-toi sur ", "To join, sign in at "), "color": "gray" },
        { "text": r.short(), "color": "aqua" },
    ]})
}

/// The language of the game, from its settings (configuration's first serverbound packet,
/// `client_information`: the locale first, as "fr_fr").
fn locale_is_french(body: &[u8]) -> Option<bool> {
    let mut b = Reader { b: body, at: 0 };
    let len = b.varint()? as usize;
    let locale = body.get(b.at..b.at + len)?;
    Some(locale.len() >= 2 && locale[..2].eq_ignore_ascii_case(b"fr"))
}

/// The whole exchange with a refused player: `first` holds the handshake (and usually the
/// login start). Ends by closing the connection.
pub async fn serve(s: TcpStream, first: &[u8], r: &Refusal) {
    let mut p = Packets::new(s, first);
    let _ = timeout(WAIT + Duration::from_secs(90), exchange(&mut p, r)).await;
    p.shutdown().await;
}

async fn exchange(p: &mut Packets, r: &Refusal) -> Option<()> {
    let soon = || Instant::now() + Duration::from_secs(15);
    let (id, hello) = p.next(soon()).await?; // handshake
    if id != 0 {
        return None;
    }
    let mut h = Reader { b: &hello, at: 0 };
    let protocol = h.varint()?;
    // The address the player typed, where the game is sent back once access is open.
    let host_len = h.varint()? as usize;
    let host = String::from_utf8_lossy(hello.get(h.at..h.at + host_len)?).into_owned();
    let host = host.split('\0').next().unwrap_or_default().to_string(); // Forge's marker
    let at = h.at + host_len;
    let port = u16::from_be_bytes([*hello.get(at)?, *hello.get(at + 1)?]);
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
    let mut french = None;
    match portal(p, r, protocol, &mut french, PACK_ID, None, false).await {
        Portal::Open => join(p, r, protocol, &host, port).await,
        Portal::Close => goodbye(p, r, protocol, &host, port, &farewell(r, french)).await,
        Portal::NoPack => end(p, &serde_json::from_str(&minecraft_disconnect(r)).ok()?).await,
        Portal::Gone => None,
    }
}

/// How the portal (the pack, then the menu) ended.
#[derive(Debug, PartialEq)]
pub enum Portal {
    /// Access is open: the game may go to the server.
    Open,
    /// « Fermer », or the wait is over: `farewell` next.
    Close,
    /// No pack (refused, failed, or no link to serve it): the QR code in squares next.
    NoPack,
    /// The game left.
    Gone,
}

/// The portal, in the configuration phase: the pack made for this refusal (`pack_id`, so
/// that a proxy can take it back), then the full-screen menu, until access is open, the
/// player closes it, or the wait is over. `french`: the game's language, read from its
/// settings when they come by.
pub async fn portal(
    p: &mut Packets,
    r: &Refusal,
    protocol: i32,
    french: &mut Option<bool>,
    pack_id: [u8; 16],
    // The server's own pack, offered after the gate's (on top of it) so that the game loads
    // both at once; its answer is written back (0: loaded).
    mut extra: Option<(&proxy::ServerPack, &mut Option<i32>)>,
    // The game already has the pack (back from the server, /logout): offered again, it
    // reloaded its resources (the red Mojang screen), so straight to the menu.
    loaded: bool,
) -> Portal {
    if loaded {
        tracing::info!("porte Java : pack déjà chargé, menu affiché");
        return menu(p, r, protocol, *french).await;
    }
    let (Some(url), Some((_, hash))) = (pack_url(r), pack()) else {
        return Portal::NoPack;
    };
    let mut push = pack_id.to_vec();
    push.extend(mc_string(&url));
    push.extend(mc_string(hash)); // the same pack for everyone: kept once by the game
    push.push(0); // not forced: a refusal falls back to the squares
    push.push(1);
    push.extend(nbt(&serde_json::json!({
        "text": r.say("Ce petit pack affiche le QR code pour te connecter.", "This small pack shows the QR code to sign in."),
    })));
    if p.send(C_PACK_PUSH, &push).await.is_err() {
        return Portal::Gone;
    }
    if let Some((pack, _)) = &extra {
        let mut push = pack.id.to_vec();
        push.extend(mc_string(&pack.url));
        push.extend(mc_string(&pack.hash));
        push.push(pack.forced as u8);
        push.push(0);
        if p.send(C_PACK_PUSH, &push).await.is_err() {
            return Portal::Gone;
        }
        tracing::info!("porte Java : pack du serveur proposé avec celui de la porte");
    }
    tracing::info!("porte Java : joueur refusé (protocole {protocol}), pack proposé");
    // Final answers: loaded (0), or declined, failed…; accepted (3) and downloaded (4) not.
    let done = |n: i32| !matches!(n, 3 | 4);
    let mut ours: Option<i32> = None;
    let mut ping = Instant::now() + Duration::from_secs(10);
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        let (id, body) = match p.next(ping.min(until)).await {
            Some(x) => x,
            None if Instant::now() >= until => {
                tracing::info!("porte Java : pas de réponse au pack en 90 s");
                break;
            }
            None if Instant::now() >= ping => {
                if p.send(C_KEEP_ALIVE, &0i64.to_be_bytes()).await.is_err() {
                    return Portal::Gone;
                }
                ping = Instant::now() + Duration::from_secs(10);
                continue;
            }
            None => {
                tracing::info!("porte Java : le jeu est parti avant de répondre au pack");
                return Portal::Gone;
            }
        };
        if id == S_CLIENT_INFO && french.is_none() {
            *french = locale_is_french(&body);
        }
        if id != S_PACK_RESPONSE || body.len() <= 16 {
            continue;
        }
        let n = (Reader {
            b: &body[16..],
            at: 0,
        })
        .varint()
        .unwrap_or(-1);
        if body[..16] == pack_id {
            if !done(n) {
                continue;
            }
            if n != 0 {
                tracing::info!("porte Java : pack {} ({n})", pack_status(n));
            }
            ours = Some(n);
        } else if let Some((pack, status)) = &mut extra {
            if body[..16] == pack.id && done(n) {
                tracing::info!("porte Java : pack du serveur {} ({n})", pack_status(n));
                **status = Some(n);
            }
        }
        // The menu once the gate's pack is in, and the server's answered (one reload).
        let server_done = extra.as_ref().is_none_or(|(_, s)| s.is_some());
        match ours {
            Some(0) if server_done => {
                tracing::info!("porte Java : pack chargé, menu affiché");
                return menu(p, r, protocol, *french).await;
            }
            Some(n) if n != 0 => break,
            _ => {}
        }
    }
    Portal::NoPack
}

/// A transfer's handshake (intent 3) made a plain login's (2), for the game the menu sent
/// back: a server takes transfers only with `accepts-transfers=true`, and DevHub leaves the
/// server's settings alone. Anything else is left as it is.
pub fn as_login(mut first: Vec<u8>) -> Vec<u8> {
    let at = (|| {
        let mut r = Reader { b: &first, at: 0 };
        let len = r.varint()? as usize;
        let body = first.get(r.at..r.at + len)?;
        let mut b = Reader { b: body, at: 0 };
        if b.varint()? != 0 {
            return None;
        }
        b.varint()?; // protocol
        let host = b.varint()? as usize;
        let intent = b.at + host + 2;
        (body.len() == intent + 1 && body[intent] == 3).then_some(r.at + intent)
    })();
    if let Some(at) = at {
        first[at] = 2;
    }
    first
}

/// What a pack response says (the game's codes).
fn pack_status(n: i32) -> &'static str {
    match n {
        1 => "refusé par le joueur (ou packs du serveur désactivés)",
        2 => "en échec au téléchargement",
        5 => "adresse refusée par le jeu",
        6 => "refusé par le jeu au chargement",
        7 => "écarté",
        _ => "réponse inconnue",
    }
}

/// The `devhub:…` action of a click on the menu (a string at the start of the packet).
pub(super) fn click(body: &[u8]) -> Option<&[u8]> {
    let mut b = Reader { b: body, at: 0 };
    let n = b.varint()? as usize;
    let id = body.get(b.at..b.at + n)?;
    id.starts_with(b"devhub:").then_some(id)
}

/// Whether the refused address has been opened since.
fn is_open(r: &Refusal) -> bool {
    r.watch.as_ref().is_some_and(|w| (w.open)())
}

/// « Nouveau code dans »: the countdown under the QR code, in the game's language (else
/// the project's); its time is sprites that the game animates (`screen::countdown`).
fn timer_text(french: bool) -> &'static str {
    if french {
        "Nouveau code dans"
    } else {
        "New code in"
    }
}

/// The full-screen menu, until access is open, the player closes it, or `WAIT` is over.
/// With a way to renew it (`Watch::renew`), the QR code and the link change every
/// `QR_EVERY` (the first one keeps the time it had left: a game that comes back shows the
/// same QR code, Mathéo), with a countdown under the QR code (1.21.9+): its seconds are
/// sprites that the game animates from the moment it loaded the pack, just before the menu,
/// so the menu is sent again only with each minute and each new code (sent every second,
/// it closed the game's confirmation of « Ouvrir › », Mathéo).
async fn menu(p: &mut Packets, r: &Refusal, protocol: i32, french: Option<bool>) -> Portal {
    let french = french.unwrap_or(r.lang != super::Lang::En);
    let renew = r.watch.as_ref().and_then(|w| w.renew.clone());
    let mut shown = Refusal {
        link: r.link.clone(),
        qr: r.qr.clone(),
        mysql: r.mysql,
        lang: r.lang,
        watch: None,
    };
    let animated = protocol >= screen::OBJECTS;
    let text = timer_text(french);
    let counts = renew.is_some() && animated;
    // In whole seconds from the pack's load (the game's animation counts from there): when
    // the shown code ends.
    let loaded = Instant::now();
    let every = QR_EVERY.as_secs();
    let mut end = every
        .saturating_sub(r.watch.as_ref().map_or(0, |w| w.age))
        .max(1);
    let elapsed = || loaded.elapsed().as_secs();
    let view = |shown: &Refusal, status, end: u64| {
        let left = end.saturating_sub(elapsed()).max(1);
        let timer = screen::Timer {
            text,
            minutes: left / 60,
            phase: end % 60,
        };
        screen::dialog_timed(shown, status, animated, counts.then_some(&timer))
    };
    let show = |shown: &Refusal, status, end: u64| nbt(&view(shown, status, end));
    let mut status = screen::Status::Waiting;
    // It opens with a fade (Mathéo's choice).
    if fade(p, protocol, &view(&shown, status, end), false)
        .await
        .is_none()
        || p.send(c_show_dialog(protocol), &show(&shown, status, end))
            .await
            .is_err()
    {
        return Portal::Gone;
    }
    let until = Instant::now() + WAIT;
    let mut ping = Instant::now() + Duration::from_secs(10);
    let mut poll = Instant::now() + POLL;
    let mut busy: Option<Instant> = None;
    // The next minute (the menu again, its minutes are still) or the code's end.
    let next = |end: u64| {
        let e = elapsed();
        let left = end.saturating_sub(e) as i64;
        let after = left - 1 - (left - 60).rem_euclid(60);
        let e = if counts && after >= 1 {
            end - after as u64
        } else {
            end
        };
        loaded + Duration::from_secs(e)
    };
    let mut tick = renew.as_ref().map(|_| next(end));
    loop {
        let wake = ping
            .min(poll)
            .min(until)
            .min(busy.unwrap_or(until))
            .min(tick.unwrap_or(until));
        match p.next(wake).await {
            // The click is known by what it says (`devhub:…`), not by its packet's number:
            // a version that moves the serverbound packets still reaches the menu.
            Some((id, body)) => match click(&body) {
                Some(b"devhub:close") => {
                    tracing::info!("porte Java : menu fermé par le joueur");
                    return Portal::Close;
                }
                Some(b"devhub:open") if is_open(r) => {
                    tracing::info!("porte Java : bouton « J'ai ouvert l'accès », accès ouvert");
                    fade(p, protocol, &view(&shown, status, end), true).await;
                    return Portal::Open;
                }
                Some(b"devhub:open") => {
                    tracing::info!(
                        "porte Java : bouton « J'ai ouvert l'accès », accès pas encore ouvert"
                    );
                    // Only the wheel fades in, the menu stays as it is (Mathéo).
                    if FADES {
                        for k in 1..=screen::WHEEL_IN {
                            let step = screen::Status::Appearing(k);
                            if p.send(c_show_dialog(protocol), &show(&shown, step, end))
                                .await
                                .is_err()
                            {
                                return Portal::Gone;
                            }
                            tokio::time::sleep(FADE_STEP).await;
                        }
                    }
                    status = screen::Status::NotYet;
                    busy = Some(Instant::now() + BUSY);
                    if p.send(c_show_dialog(protocol), &show(&shown, status, end))
                        .await
                        .is_err()
                    {
                        return Portal::Gone;
                    }
                }
                // The card's foot: a button only so that the others sit under the steps.
                Some(b"devhub:none") => {}
                _ if id == S_CUSTOM_CLICK => {
                    tracing::info!("porte Java : clic inconnu ({} octets)", body.len())
                }
                _ => {}
            },
            None if Instant::now() < wake => {
                tracing::info!("porte Java : le jeu a quitté le menu");
                return Portal::Gone;
            }
            None if Instant::now() >= until => return Portal::Close,
            None => {
                // The wheel has turned long enough: the button is back (like Bedrock's).
                let mut again = false;
                if busy.is_some_and(|b| Instant::now() >= b) {
                    busy = None;
                    status = screen::Status::Waiting;
                    again = true;
                }
                // A new minute, or a new QR code when the time is up.
                if let (Some(t), Some(renew)) = (tick, &renew) {
                    if Instant::now() >= t {
                        if elapsed() >= end {
                            if let Some((link, qr)) = renew() {
                                shown.link = link;
                                shown.qr = qr;
                            }
                            end += every;
                        }
                        tick = Some(next(end));
                        again = true;
                    }
                }
                if again
                    && p.send(c_show_dialog(protocol), &show(&shown, status, end))
                        .await
                        .is_err()
                {
                    return Portal::Gone;
                }
                if Instant::now() >= ping {
                    if p.send(C_KEEP_ALIVE, &0i64.to_be_bytes()).await.is_err() {
                        return Portal::Gone;
                    }
                    ping = Instant::now() + Duration::from_secs(10);
                }
                if Instant::now() >= poll {
                    if is_open(r) {
                        tracing::info!("porte Java : accès ouvert pendant le menu");
                        fade(p, protocol, &view(&shown, status, end), true).await;
                        return Portal::Open;
                    }
                    poll = Instant::now() + POLL;
                }
            }
        }
    }
}

/// A fade: the screen again with its colours moved from the page's (`screen::faded`), a
/// frame every `FADE_STEP` (a dialog cannot fade by itself). In: the steps up to the
/// screen, which the caller sends; out: down from it to the page. Like Bedrock's: the menu
/// fades out only towards the transfer screen, which fades in.
const FADE: [f32; 3] = [0.25, 0.5, 0.75];
const FADE_STEP: Duration = Duration::from_millis(70);
/// The exchanges of the tests below read screen by screen: there, no fades (`faded` is
/// tested in `screen`).
const FADES: bool = cfg!(not(test));

async fn fade(p: &mut Packets, protocol: i32, screen: &serde_json::Value, out: bool) -> Option<()> {
    if !FADES {
        return Some(());
    }
    let steps: Vec<f32> = if out {
        FADE.iter().rev().copied().chain([0.0]).collect()
    } else {
        FADE.to_vec()
    };
    for t in steps {
        p.send(c_show_dialog(protocol), &nbt(&screen::faded(screen, t)))
            .await
            .ok()?;
        tokio::time::sleep(FADE_STEP).await;
    }
    Some(())
}

/// The transfer screen, faded in.
async fn show_transfer(p: &mut Packets, r: &Refusal, protocol: i32) -> Option<()> {
    let screen = screen::transfer(r, protocol >= screen::OBJECTS);
    fade(p, protocol, &screen, false).await?;
    p.send(c_show_dialog(protocol), &nbt(&screen)).await.ok()
}

/// How long the transfer screen shows before the transfer (the game drops the pack, and the
/// screen, as it leaves).
const TRANSFER_SHOWN: Duration = Duration::from_millis(800);

/// Access is open: the transfer screen (« Connexion au serveur… ») for a moment, then the game is sent back to the address
/// the player typed, where DevHub relays them to the server.
async fn join(p: &mut Packets, r: &Refusal, protocol: i32, host: &str, port: u16) -> Option<()> {
    show_transfer(p, r, protocol).await?;
    tokio::time::sleep(TRANSFER_SHOWN).await;
    if let Some(w) = &r.watch {
        (w.transferring)();
    }
    let mut t = mc_string(host);
    varint(&mut t, port as i32);
    p.send(c_transfer(protocol), &t).await.ok()?;
    tracing::info!("porte Java : transfert envoyé vers {host}:{port}");
    match p.raw(Duration::from_secs(5)).await {
        Some(0) => tracing::info!("porte Java : le jeu a quitté la porte"),
        Some(n) => {
            tracing::info!("porte Java : le jeu répond encore après le transfert ({n} octets)")
        }
        None => tracing::info!("porte Java : le jeu n'a pas quitté la porte en 5 s"),
    }
    Some(())
}

/// The menu closed (« Fermer », or the wait is over): the game is sent back to the address
/// it typed (`host`, `port`), where DevHub answers its login with `text` (`Watch::leaving`):
/// the game shows a disconnect for sure only there. Without a watch: `leave`.
pub async fn goodbye(
    p: &mut Packets,
    r: &Refusal,
    protocol: i32,
    host: &str,
    port: u16,
    text: &serde_json::Value,
) -> Option<()> {
    let Some(w) = &r.watch else {
        return leave(p, protocol, text).await;
    };
    (w.leaving)(text.to_string());
    let mut t = mc_string(host);
    varint(&mut t, port as i32);
    p.send(c_transfer(protocol), &t).await.ok()?;
    tracing::info!("porte Java : « Fermer », renvoyé vers {host}:{port} pour « À bientôt ! »");
    let _ = p.raw(Duration::from_secs(5)).await;
    Some(())
}

/// The game back after « Fermer »: its login is answered with `text` (login disconnect),
/// shown by the game on its disconnect screen.
pub async fn farewell_login(s: tokio::net::TcpStream, first: &[u8], text: &str) {
    let mut p = Packets::new(s, first);
    let soon = || Instant::now() + Duration::from_secs(5);
    // Handshake, then login start.
    if p.next(soon()).await.is_some() && p.next(soon()).await.is_some() {
        let _ = p.send(0x00, &mc_string(text)).await;
        let _ = p.raw(Duration::from_secs(2)).await;
    }
    p.shutdown().await;
}

/// The menu closed, without a way back: the game is sent away with `text`.
/// The menu goes first: the game only acts on a disconnect from the screen under it (the
/// « Connexion au serveur » screen ticks the connection; with the menu shown, the game
/// stayed on it, its buttons dead, seen in 26.3).
pub async fn leave(p: &mut Packets, protocol: i32, text: &serde_json::Value) -> Option<()> {
    p.send(c_clear_dialog(protocol), &[]).await.ok()?;
    end(p, text).await
}

/// The configuration phase's disconnect, with `text`, then the game is given time to leave.
pub async fn end(p: &mut Packets, text: &serde_json::Value) -> Option<()> {
    p.send(C_DISCONNECT, &nbt(text)).await.ok()?;
    let _ = p.raw(Duration::from_secs(2)).await;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portguard::reply::packet;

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

    fn refusal(watch: Option<super::super::Watch>) -> Refusal {
        Refusal {
            link: "https://dev.example.com/a/K7F3QZ".into(),
            qr: "DEV.EXAMPLE.COM/A/K7F3QZ".into(),
            mysql: false,
            lang: super::super::Lang::Fr,
            watch,
        }
    }

    #[test]
    fn the_pack_is_a_zip_with_the_menu() {
        let (z, hash) = pack().unwrap();
        assert_eq!(&z[..4], b"PK\x03\x04");
        // The same pack for everyone: built once, with its SHA-1 sent to the game.
        assert_eq!(hash.len(), 40);
        assert!(std::ptr::eq(pack().unwrap(), pack().unwrap()));
        for name in [
            "pack.mcmeta",
            "assets/devhub/font/sans.json",
            "assets/devhub/textures/font/card.png",
            "assets/devhub/lang/fr_fr.json",
        ] {
            assert!(
                z.windows(name.len()).any(|w| w == name.as_bytes()),
                "{name}"
            );
        }
        let end = z.len() - 22;
        assert_eq!(&z[end..end + 4], b"PK\x05\x06");
        let r = refusal(None);
        assert_eq!(
            pack_url(&r).unwrap(),
            "https://dev.example.com/a/K7F3QZ/pack.zip"
        );
        let bye = farewell(&r, None).to_string();
        assert!(bye.contains("dev.example.com/a/K7F3QZ") && bye.contains("À bientôt !"));
        assert!(farewell(&r, Some(false))
            .to_string()
            .contains("See you soon!"));
    }

    /// A game client's side of the whole exchange, packet by packet: login, pack, menu; the
    /// open button while access is still closed, then access opened from elsewhere: the
    /// game is sent back to the address it typed.
    /// The zip reads as a zip does: from its central directory, each entry pointing at its
    /// local header (the game opens the pack this way; a wrong central directory made it
    /// refuse the pack).
    #[test]
    fn the_pack_reads_from_its_central_directory() {
        let (z, _) = pack().unwrap();
        let u16_at = |o: usize| u16::from_le_bytes([z[o], z[o + 1]]) as usize;
        let u32_at = |o: usize| u32::from_le_bytes([z[o], z[o + 1], z[o + 2], z[o + 3]]) as usize;
        let end = z.len() - 22;
        assert_eq!(u32_at(end), 0x0605_4b50);
        let (count, size, mut at) = (u16_at(end + 10), u32_at(end + 12), u32_at(end + 16));
        assert_eq!(at + size, end);
        let mut names = Vec::new();
        for _ in 0..count {
            assert_eq!(u32_at(at), 0x0201_4b50, "central header {}", names.len());
            let (len, name_len) = (u32_at(at + 24), u16_at(at + 28));
            let extra = u16_at(at + 30) + u16_at(at + 32);
            let local = u32_at(at + 42);
            let name = String::from_utf8(z[at + 46..at + 46 + name_len].to_vec()).unwrap();
            assert_eq!(u32_at(local), 0x0403_4b50, "{name}");
            assert_eq!(&z[local + 30..local + 30 + name_len], name.as_bytes());
            let data = local + 30 + name_len;
            assert_eq!(
                crc32(&z[data..data + len]),
                u32_at(at + 16) as u32,
                "{name}"
            );
            names.push(name);
            at += 46 + name_len + extra;
        }
        assert!(names.contains(&"pack.mcmeta".to_string()));
    }

    #[tokio::test]
    async fn a_player_gets_the_menu_then_joins() {
        player_exchange(772).await; // 1.21.7
    }

    /// 26.3: the login success ends with the session's ID, and the packets moved by one.
    #[tokio::test]
    async fn a_26_3_player_gets_the_menu_then_joins() {
        player_exchange(777).await;
    }

    #[tokio::test]
    async fn closing_the_menu_ends_with_the_link() {
        let (mut p, _open, _sent, server) = start(772).await;
        let (id, _) = p
            .next(Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(id, 0x12);
        let mut click = mc_string("devhub:close");
        click.push(0);
        p.send(S_CUSTOM_CLICK, &click).await.unwrap();
        // Sent back to the address it typed, where its login hears « À bientôt ! » (the
        // game shows a disconnect for sure only in the login phase).
        let (id, body) = p
            .next(Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(id, c_transfer(772));
        let mut want = mc_string("play.example.com");
        varint(&mut want, 25570);
        assert_eq!(body, want);
        let text = LEFT.lock().unwrap().clone().unwrap();
        assert!(text.contains("dev.example.com/a/K7F3Q"));
        // In the game's language, like the Bedrock gate's « À bientôt ! ».
        assert!(text.contains("See you soon!"));
        drop(p);
        server.await.unwrap();
    }

    /// A click still reaches the menu if a version moves its packet.
    #[tokio::test]
    async fn a_click_is_known_by_what_it_says() {
        let (mut p, _open, _sent, server) = start(777).await;
        p.next(Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        let mut click = mc_string("devhub:close");
        click.push(0);
        p.send(S_CUSTOM_CLICK + 1, &click).await.unwrap();
        let (id, _) = p
            .next(Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(id, c_transfer(777));
        drop(p);
        server.await.unwrap();
    }

    #[test]
    fn a_transfer_reaches_the_server_as_a_login() {
        let hello = |intent| {
            let mut h = Vec::new();
            varint(&mut h, 777);
            h.extend(mc_string("play.example.com"));
            h.extend(25565u16.to_be_bytes());
            varint(&mut h, intent);
            let mut first = packet(0, &h);
            first.extend(packet(0, &mc_string("Steve")));
            first
        };
        assert_eq!(as_login(hello(3)), hello(2));
        assert_eq!(as_login(hello(1)), hello(1));
        assert_eq!(
            as_login(b"GET / HTTP/1.1\r\n".to_vec()),
            b"GET / HTTP/1.1\r\n"
        );
    }

    type Flag = std::sync::Arc<std::sync::atomic::AtomicBool>;

    /// The text kept for the game's return after « Fermer » (`Watch::leaving`).
    static LEFT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    /// Back after « Fermer »: its login is answered with the text, as a login disconnect.
    #[tokio::test]
    async fn the_game_back_after_closing_hears_goodbye() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            farewell_login(s, &[], r#"{"text":"À bientôt !"}"#).await;
        });
        let mut p = Packets::new(TcpStream::connect(addr).await.unwrap(), &[]);
        let mut hello = Vec::new();
        varint(&mut hello, 777);
        hello.extend(mc_string("play.example.com"));
        hello.extend(25570u16.to_be_bytes());
        varint(&mut hello, 3); // a transfer
        p.send(0, &hello).await.unwrap();
        let mut start = mc_string("Steve");
        start.extend([7u8; 16]);
        p.send(0, &start).await.unwrap();
        let (id, body) = p
            .next(Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(id, 0x00, "login disconnect");
        assert_eq!(body, mc_string(r#"{"text":"À bientôt !"}"#));
        drop(p);
        server.await.unwrap();
    }

    /// Connects a game, goes through the login and the pack: the menu comes next.
    type Renew = Option<std::sync::Arc<dyn Fn() -> Option<(String, String)> + Send + Sync>>;

    async fn start(protocol: i32) -> (Packets, Flag, Flag, tokio::task::JoinHandle<()>) {
        start_with(protocol, None, 0).await
    }

    async fn start_with(
        protocol: i32,
        renew: Renew,
        age: u64,
    ) -> (Packets, Flag, Flag, tokio::task::JoinHandle<()>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let open: Flag = Arc::new(AtomicBool::new(false));
        let sent: Flag = Arc::new(AtomicBool::new(false));
        let (o, t) = (open.clone(), sent.clone());
        let r = refusal(Some(super::super::Watch {
            open: Arc::new(move || o.load(Ordering::SeqCst)),
            transferring: Arc::new(move || t.store(true, Ordering::SeqCst)),
            leaving: Arc::new(|text| *LEFT.lock().unwrap() = Some(text)),
            renew,
            age,
        }));
        // Handshake (next state login) and login start, in one read.
        let mut hello = Vec::new();
        varint(&mut hello, protocol);
        hello.extend(mc_string("play.example.com\0FML3\0"));
        hello.extend(25570u16.to_be_bytes());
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
        let mut p = Packets::new(c, &[]);
        let soon = || Instant::now() + Duration::from_secs(5);
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, 0x02, "login success");
        assert_eq!(&body[..16], &[7u8; 16]);
        let session = if protocol >= 776 { 16 } else { 0 };
        assert_eq!(body.len(), 16 + 1 + 5 + 1 + session, "login success size");
        p.send(0x03, &[]).await.unwrap(); // login acknowledged
                                          // Client information: a game in English, for a project in French.
        p.send(0x00, &mc_string("en_us")).await.unwrap();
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
        (p, open, sent, server)
    }

    /// The next menu (Show Dialog in 26.3), past keep-alives.
    async fn next_menu(p: &mut Packets) -> Vec<u8> {
        loop {
            let (id, body) = p
                .next(Instant::now() + Duration::from_secs(6))
                .await
                .unwrap();
            if id == 0x13 {
                return body;
            }
        }
    }

    /// Like Bedrock's: the QR code and its link renew every `QR_EVERY`, with a countdown
    /// under the QR code (seconds animated by the game), in the game's language. A game that
    /// comes back keeps the time its link has left; the menu comes again only with a new
    /// minute or a new code (sent every second, it closed the confirmation of « Ouvrir › »).
    #[tokio::test]
    async fn the_qr_code_renews_itself_with_a_countdown() {
        let every = QR_EVERY.as_secs();
        let (mut p, _open, _sent, server) = start_with(
            777,
            Some(std::sync::Arc::new(|| {
                Some((
                    "https://dev.example.com/a/NEW234".into(),
                    "DEV.EXAMPLE.COM/A/NEW234".into(),
                ))
            })),
            every - 3,
        )
        .await;
        let has = |b: &[u8], s: &str| b.windows(s.len()).any(|w| w == s.as_bytes());
        // A sprite's name, whole (an NBT string: its length first).
        let sprite = |b: &[u8], s: &str| {
            let name = format!("devhub:{s}");
            let mut whole = (name.len() as u16).to_be_bytes().to_vec();
            whole.extend(name.as_bytes());
            b.windows(whole.len()).any(|w| w == whole)
        };
        // 0:03 left on the link given 14:57 ago.
        let body = next_menu(&mut p).await;
        assert!(has(&body, "New code in"));
        for s in ["timer_m0", "timer_c3", "timer_d3"] {
            assert!(sprite(&body, s), "{s}");
        }
        assert!(has(&body, "dev.example.com/a/K7F3QZ"));
        // Its end: the new code, 15:00 left, then 14:59 a second later (the minutes are
        // still, the seconds keep their phase).
        let started = Instant::now();
        let body = next_menu(&mut p).await;
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(2500) && waited < Duration::from_secs(4),
            "{waited:?}"
        );
        assert!(has(&body, "dev.example.com/a/NEW234"));
        for s in ["timer_m1", "timer_m5", "timer_c3", "timer_d3"] {
            assert!(sprite(&body, s), "{s}");
        }
        let started = Instant::now();
        let body = next_menu(&mut p).await;
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(500) && waited < Duration::from_millis(1600),
            "{waited:?}"
        );
        assert!(has(&body, "dev.example.com/a/NEW234"));
        for s in ["timer_m1", "timer_m4", "timer_c3"] {
            assert!(sprite(&body, s), "{s}");
        }
        drop(p);
        let _ = server.await;
    }

    async fn player_exchange(protocol: i32) {
        use std::sync::atomic::Ordering;
        let (mut p, open, sent, server) = start(protocol).await;
        let soon = || Instant::now() + Duration::from_secs(5);
        let dialog = if protocol >= 777 { 0x13 } else { 0x12 };
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, dialog, "the menu");
        for piece in [
            "devhub:open",
            "devhub:close",
            "\u{E002}",
            "dev.example.com/a/K7F3QZ",
        ] {
            assert!(
                body.windows(piece.len()).any(|w| w == piece.as_bytes()),
                "{piece}"
            );
        }
        // « J'ai ouvert l'accès » too early: the menu again, the wheel turning in the button.
        let mut click = mc_string("devhub:open");
        click.push(0);
        p.send(S_CUSTOM_CLICK, &click).await.unwrap();
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, dialog);
        let busy = "\u{E006}".as_bytes();
        assert!(body.windows(busy.len()).any(|w| w == busy));
        let wheel: &[u8] = if protocol >= screen::OBJECTS {
            b"devhub:wheel"
        } else {
            "\u{E007}".as_bytes()
        };
        assert!(body.windows(wheel.len()).any(|w| w == wheel));
        // Three seconds later, the button is back.
        let started = Instant::now();
        let (id, body) = p
            .next(Instant::now() + Duration::from_secs(6))
            .await
            .unwrap();
        assert_eq!(id, dialog);
        assert!(started.elapsed() >= Duration::from_millis(2500));
        assert!(!body.windows(busy.len()).any(|w| w == busy));
        assert!(body.windows(11).any(|w| w == b"devhub.open"));
        // Opened from a phone: « Accès ouvert ! », then the transfer, without a click.
        open.store(true, Ordering::SeqCst);
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, dialog);
        assert!(body.windows(21).any(|w| w == b"devhub.transfer.title"));
        assert!(!body.windows(11).any(|w| w == b"exit_action"));
        let (id, body) = p.next(soon()).await.unwrap();
        assert_eq!(id, if protocol >= 777 { 0x0C } else { 0x0B }, "transfer");
        let mut t = mc_string("play.example.com");
        varint(&mut t, 25570);
        assert_eq!(body, t);
        assert!(sent.load(Ordering::SeqCst));
        drop(p);
        server.await.unwrap();
    }
}
