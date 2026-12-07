//! A Minecraft Java connection, packet by packet: frames prefixed by their length, then,
//! once asked, compressed (zlib, past a threshold, `compress`) and encrypted (AES-128-CFB8,
//! the shared secret as key and IV, `crypt`). Reading and writing are separate halves, so a
//! proxy can read from one connection while it writes to another.

use super::super::{varint, Reader};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use openssl::symm::{Cipher, Crypter, Mode};
use std::io::{Read, Write};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::time::Instant;

/// The largest frame the game sends (2 MiB), and the largest packet once inflated (8 MiB).
const MAX_FRAME: usize = (1 << 21) - 1;
const MAX_PACKET: usize = 8 << 20;

fn cfb8(mode: Mode, secret: &[u8; 16]) -> std::io::Result<Crypter> {
    Crypter::new(Cipher::aes_128_cfb8(), mode, secret, Some(secret)).map_err(std::io::Error::other)
}

/// The reading half: bytes decrypted as they come, then cut into frames.
pub struct Rx {
    s: OwnedReadHalf,
    buf: Vec<u8>,
    dec: Option<Crypter>,
    threshold: Option<usize>,
    /// A player's connection: its bytes go to the gate's network count (`usage`).
    count: bool,
}

/// The writing half.
pub struct Tx {
    s: OwnedWriteHalf,
    enc: Option<Crypter>,
    threshold: Option<usize>,
    count: bool,
}

/// Both halves of one connection.
pub struct Packets {
    pub rx: Rx,
    pub tx: Tx,
}

impl Packets {
    /// A player's connection; `first`: bytes already read from it (plain).
    pub fn new(s: TcpStream, first: &[u8]) -> Packets {
        if !first.is_empty() {
            crate::portguard::usage::JAVA.received(first.len());
        }
        Packets::with(s, first, true)
    }

    /// The gate's own connection to a game server (on the server: not counted).
    pub fn to_server(s: TcpStream) -> Packets {
        Packets::with(s, &[], false)
    }

    fn with(s: TcpStream, first: &[u8], count: bool) -> Packets {
        let (r, w) = s.into_split();
        Packets {
            rx: Rx {
                s: r,
                buf: first.to_vec(),
                dec: None,
                threshold: None,
                count,
            },
            tx: Tx {
                s: w,
                enc: None,
                threshold: None,
                count,
            },
        }
    }

    /// Encryption from now on, both ways.
    pub fn crypt(&mut self, secret: &[u8; 16]) -> std::io::Result<()> {
        self.rx.crypt(secret)?;
        self.tx.enc = Some(cfb8(Mode::Encrypt, secret)?);
        Ok(())
    }

    /// Compression from now on, both ways (`None`: none).
    pub fn compress(&mut self, threshold: Option<usize>) {
        self.rx.threshold = threshold;
        self.tx.threshold = threshold;
    }

    pub async fn next(&mut self, until: Instant) -> Option<(i32, Vec<u8>)> {
        self.rx.next(until).await
    }

    pub async fn send(&mut self, id: i32, data: &[u8]) -> std::io::Result<()> {
        self.tx.send(id, data).await
    }

    /// Reads raw bytes (dropped) for at most `wait`: `Some(0)` when the other side closed
    /// (or broke), `Some(n)` when it sent `n` bytes, `None` when nothing came.
    pub async fn raw(&mut self, wait: std::time::Duration) -> Option<usize> {
        match tokio::time::timeout(wait, self.rx.s.read(&mut [0u8; 256])).await {
            Ok(Ok(n)) => {
                if self.rx.count {
                    crate::portguard::usage::JAVA.received(n);
                }
                Some(n)
            }
            Ok(Err(_)) => Some(0),
            Err(_) => None,
        }
    }

    pub async fn shutdown(&mut self) {
        let _ = self.tx.s.flush().await;
        let _ = self.tx.s.shutdown().await;
    }
}

impl Rx {
    fn crypt(&mut self, secret: &[u8; 16]) -> std::io::Result<()> {
        let mut dec = cfb8(Mode::Decrypt, secret)?;
        // Bytes already read past the point where encryption starts.
        if !self.buf.is_empty() {
            let mut out = vec![0u8; self.buf.len() + 16];
            let n = dec
                .update(&self.buf, &mut out)
                .map_err(std::io::Error::other)?;
            out.truncate(n);
            self.buf = out;
        }
        self.dec = Some(dec);
        Ok(())
    }

    pub fn threshold(&self) -> Option<usize> {
        self.threshold
    }

    /// The next frame as it came (after its length): compressed form included, if any.
    /// `None` when the connection closed, broke the rules, or `until` passed. Safe to cancel
    /// (only the socket read is awaited).
    pub async fn frame(&mut self, until: Instant) -> Option<Vec<u8>> {
        loop {
            let mut r = Reader {
                b: &self.buf,
                at: 0,
            };
            if let Some(len) = r.varint() {
                let (start, len) = (r.at, len as usize);
                if len == 0 || len > MAX_FRAME {
                    return None;
                }
                if self.buf.len() >= start + len {
                    let frame = self.buf[start..start + len].to_vec();
                    self.buf.drain(..start + len);
                    return Some(frame);
                }
            } else if self.buf.len() >= 3 {
                return None; // no length in three bytes: not this protocol
            }
            let mut chunk = [0u8; 16384];
            let n = tokio::time::timeout_at(until, self.s.read(&mut chunk))
                .await
                .ok()?
                .ok()?;
            if n == 0 {
                return None;
            }
            if self.count {
                crate::portguard::usage::JAVA.received(n);
            }
            match &mut self.dec {
                Some(dec) => {
                    let mut out = vec![0u8; n + 16];
                    let m = dec.update(&chunk[..n], &mut out).ok()?;
                    self.buf.extend_from_slice(&out[..m]);
                }
                None => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    /// A frame of this connection made a packet: its ID and its data.
    pub fn decode(&self, frame: &[u8]) -> Option<(i32, Vec<u8>)> {
        let body = match self.threshold {
            None => frame.to_vec(),
            Some(_) => {
                let mut r = Reader { b: frame, at: 0 };
                let size = r.varint()? as usize;
                if size == 0 {
                    frame[r.at..].to_vec()
                } else {
                    if size > MAX_PACKET {
                        return None;
                    }
                    let mut out = Vec::with_capacity(size);
                    ZlibDecoder::new(&frame[r.at..])
                        .take(size as u64 + 1)
                        .read_to_end(&mut out)
                        .ok()?;
                    if out.len() != size {
                        return None;
                    }
                    out
                }
            }
        };
        let mut r = Reader { b: &body, at: 0 };
        let id = r.varint()?;
        Some((id, body[r.at..].to_vec()))
    }

    /// The ID of a frame's packet, without decompressing more than its first bytes.
    pub fn peek_id(&self, frame: &[u8]) -> Option<i32> {
        let mut head = [0u8; 5];
        let head: &[u8] = match self.threshold {
            None => frame,
            Some(_) => {
                let mut r = Reader { b: frame, at: 0 };
                if r.varint()? == 0 {
                    &frame[r.at..]
                } else {
                    let n = ZlibDecoder::new(&frame[r.at..]).read(&mut head).ok()?;
                    &head[..n]
                }
            }
        };
        Reader { b: head, at: 0 }.varint()
    }

    pub async fn next(&mut self, until: Instant) -> Option<(i32, Vec<u8>)> {
        let frame = self.frame(until).await?;
        self.decode(&frame)
    }
}

impl Tx {
    pub fn threshold(&self) -> Option<usize> {
        self.threshold
    }

    /// A packet made a frame of this connection (without its length).
    pub fn encode(&self, id: i32, data: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(data.len() + 5);
        varint(&mut body, id);
        body.extend_from_slice(data);
        match self.threshold {
            None => body,
            Some(t) if body.len() < t => {
                let mut f = vec![0u8];
                f.extend(body);
                f
            }
            Some(_) => {
                let mut f = Vec::new();
                varint(&mut f, body.len() as i32);
                let mut z = ZlibEncoder::new(f, flate2::Compression::fast());
                let _ = z.write_all(&body);
                z.finish().unwrap_or_default()
            }
        }
    }

    /// Writes a frame (without its length) as it is.
    pub async fn send_frame(&mut self, frame: &[u8]) -> std::io::Result<()> {
        let mut out = Vec::with_capacity(frame.len() + 3);
        varint(&mut out, frame.len() as i32);
        out.extend_from_slice(frame);
        if let Some(enc) = &mut self.enc {
            let mut c = vec![0u8; out.len() + 16];
            let n = enc.update(&out, &mut c).map_err(std::io::Error::other)?;
            c.truncate(n);
            out = c;
        }
        self.s.write_all(&out).await?;
        if self.count {
            crate::portguard::usage::JAVA.sent(out.len());
        }
        Ok(())
    }

    pub async fn send(&mut self, id: i32, data: &[u8]) -> std::io::Result<()> {
        let frame = self.encode(id, data);
        self.send_frame(&frame).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn packets_cross_compressed_and_encrypted() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let secret = [9u8; 16];
        let server = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let mut p = Packets::new(s, &[]);
            let soon = Instant::now() + Duration::from_secs(5);
            assert_eq!(p.next(soon).await.unwrap(), (1, b"plain".to_vec()));
            p.crypt(&secret).unwrap();
            p.compress(Some(64));
            let (id, big) = p.next(soon).await.unwrap();
            assert_eq!((id, big.len()), (2, 5000));
            p.send(3, b"small").await.unwrap();
            p.send(4, &[7u8; 3000]).await.unwrap();
        });
        let c = TcpStream::connect(addr).await.unwrap();
        let mut p = Packets::new(c, &[]);
        p.send(1, b"plain").await.unwrap();
        p.crypt(&secret).unwrap();
        p.compress(Some(64));
        p.send(2, &[1u8; 5000]).await.unwrap();
        let soon = Instant::now() + Duration::from_secs(5);
        assert_eq!(p.next(soon).await.unwrap(), (3, b"small".to_vec()));
        let (id, big) = p.next(soon).await.unwrap();
        assert_eq!((id, big.len()), (4, 3000));
        server.await.unwrap();
    }
}
