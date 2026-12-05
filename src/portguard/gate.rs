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

use crate::AppState;
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const BINARY: &str = "devhub-bedrock-gate";
/// The gate's signaling, on loopback only.
const SIGNAL: &str = "127.0.0.1:47132";

/// The gate's public UDP port: DevHub keeps it from projects (`ops::map_ports`).
pub fn udp_port() -> u16 {
    std::env::var("DEVHUB_BEDROCK_GATE_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(19140)
}

/// Started once (then supervised): None if it can't run here (no binary, no public IPv4).
static STARTED: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
static PUBLIC_IP: OnceLock<IpAddr> = OnceLock::new();

async fn public_ip(st: &AppState) -> Option<IpAddr> {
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
            tokio::spawn(supervise(ip, key));
            true
        })
        .await;
    if !started {
        return None;
    }
    let addr: SocketAddr = SIGNAL.parse().ok()?;
    for _ in 0..30 {
        if TcpStream::connect(addr).await.is_ok() {
            return Some(addr);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(name))
            .find(|f| f.is_file())
    })
}

async fn supervise(ip: IpAddr, key: String) {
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
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut c) => {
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
                match c.wait().await {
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

/// The first request with DevHub's header put right after its request line.
pub fn with_message(first: &[u8], message: &str) -> Option<Vec<u8>> {
    let end = first.windows(2).position(|w| w == b"\r\n")? + 2;
    let b64 = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        message.as_bytes(),
    );
    let mut out = Vec::with_capacity(first.len() + b64.len() + 24);
    out.extend_from_slice(&first[..end]);
    out.extend_from_slice(format!("X-DevHub-Message: {b64}\r\n").as_bytes());
    // One request per connection: a game keeps its signaling connection open and sends its
    // next join (after « J'ai ouvert l'accès », say) on it, which would reach the gate with
    // no message and without DevHub looking at the address again.
    out.extend_from_slice(b"Connection: close\r\n");
    out.extend_from_slice(&first[end..]);
    Some(out)
}

/// Hands a refused player's join to the gate; false if it can't (the caller answers instead).
pub async fn relay(st: &AppState, mut s: TcpStream, mut first: Vec<u8>, message: &str) -> bool {
    // The request line must be whole to add the header after it.
    while !first.windows(2).any(|w| w == b"\r\n") && first.len() < 8192 {
        let mut buf = [0u8; 2048];
        match tokio::time::timeout(Duration::from_secs(3), s.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => first.extend_from_slice(&buf[..n]),
            _ => return false,
        }
    }
    let Some(head) = with_message(&first, message) else {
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_message_goes_right_after_the_request_line() {
        let req = b"POST /v1/join/123 HTTP/1.1\r\nHost: play.example.com:19132\r\nX-DevHub-Message: bWluZQ==\r\n\r\nv=0";
        let out =
            String::from_utf8(super::with_message(req, "Va sur dev.example.com/a/K7F3QZ").unwrap())
                .unwrap();
        assert!(out.starts_with("POST /v1/join/123 HTTP/1.1\r\nX-DevHub-Message: VmEgc3VyIGRldi5leGFtcGxlLmNvbS9hL0s3RjNRWg==\r\nConnection: close\r\nHost:"), "{out}");
        assert!(out.ends_with("\r\n\r\nv=0"));
        assert!(super::with_message(b"POST /v1/join/1", "x").is_none());
    }
}
