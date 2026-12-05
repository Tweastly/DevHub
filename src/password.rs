//! Passwords, for servers without a domain name ("IP seule"): passkeys need a domain, so
//! there the owner signs in with a password. PBKDF2-HMAC-SHA256 through OpenSSL (already a
//! dependency), and a per-address limit on wrong attempts.

use base64::Engine;
use std::collections::HashMap;
use std::sync::Mutex;

const ITERATIONS: usize = 600_000;
pub const MIN_LEN: usize = 12;

/// "pbkdf2-sha256$600000$<salt>$<hash>", base64 without padding.
pub fn hash(password: &str) -> anyhow::Result<String> {
    let mut salt = [0u8; 16];
    openssl::rand::rand_bytes(&mut salt)?;
    let key = derive(password, &salt, ITERATIONS)?;
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD;
    Ok(format!(
        "pbkdf2-sha256${ITERATIONS}${}${}",
        b64.encode(salt),
        b64.encode(key)
    ))
}

pub fn verify(password: &str, stored: &str) -> bool {
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD;
    let mut parts = stored.split('$');
    let (Some("pbkdf2-sha256"), Some(iter), Some(salt), Some(key), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    let (Ok(iter), Ok(salt), Ok(key)) = (iter.parse::<usize>(), b64.decode(salt), b64.decode(key))
    else {
        return false;
    };
    match derive(password, &salt, iter) {
        Ok(k) => k.len() == key.len() && openssl::memcmp::eq(&k, &key),
        Err(_) => false,
    }
}

fn derive(password: &str, salt: &[u8], iterations: usize) -> anyhow::Result<[u8; 32]> {
    let mut key = [0u8; 32];
    openssl::pkcs5::pbkdf2_hmac(
        password.as_bytes(),
        salt,
        iterations,
        openssl::hash::MessageDigest::sha256(),
        &mut key,
    )?;
    Ok(key)
}

/// A password DevHub accepts: long enough, not only spaces.
pub fn check_new(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_LEN || password.trim().is_empty() {
        return Err(format!(
            "mot de passe trop court : {MIN_LEN} caractères minimum"
        ));
    }
    Ok(())
}

/// Wrong attempts per address: after `MAX_FAILS` within the window, that address waits.
const MAX_FAILS: u32 = 5;
const WINDOW: i64 = 15 * 60;
static FAILS: Mutex<Option<HashMap<String, (u32, i64)>>> = Mutex::new(None);

/// Addresses remembered at most (the oldest go first).
const KEPT: usize = 10_000;

/// Who the attempts are counted for: the IPv4 address, or for IPv6 its /64 network (one
/// subscriber gets a whole /64, and changing address within it is free).
fn key(ip: &str) -> String {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        Ok(std::net::IpAddr::V6(v6)) => v6
            .to_ipv4_mapped()
            .map(|v4| v4.to_string())
            .unwrap_or_default(),
        _ => ip.to_string(),
    }
}

/// Checks one password at a time or two: guessing in parallel can't hold the processor
/// (each check is 600 000 rounds of PBKDF2).
pub static CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Seconds to wait before this address may try again (0 = it may).
pub fn wait_for(ip: &str, now: i64) -> i64 {
    let ip = &key(ip);
    let mut g = FAILS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, (_, since)| now - *since < WINDOW);
    match m.get(ip) {
        Some((n, since)) if *n >= MAX_FAILS => WINDOW - (now - since),
        _ => 0,
    }
}

pub fn failed(ip: &str, now: i64) {
    let mut g = FAILS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() >= KEPT {
        if let Some(oldest) = m
            .iter()
            .min_by_key(|(_, (_, since))| *since)
            .map(|(k, _)| k.clone())
        {
            m.remove(&oldest);
        }
    }
    let e = m.entry(key(ip)).or_insert((0, now));
    e.0 += 1;
}

pub fn succeeded(ip: &str) {
    if let Some(m) = FAILS.lock().unwrap().as_mut() {
        m.remove(&key(ip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let h = hash("correct horse battery").unwrap();
        assert!(h.starts_with("pbkdf2-sha256$600000$"));
        assert!(verify("correct horse battery", &h));
        assert!(!verify("correct horse batterY", &h));
        assert!(!verify("x", "garbage"));
        assert_ne!(hash("same").unwrap(), hash("same").unwrap());
        assert!(check_new("trop court").is_err() && check_new("assez long pour passer").is_ok());
    }

    #[test]
    fn rate_limit() {
        let ip = "198.51.100.9";
        for _ in 0..MAX_FAILS {
            assert_eq!(wait_for(ip, 1000), 0);
            failed(ip, 1000);
        }
        assert!(wait_for(ip, 1001) > 0);
        assert_eq!(wait_for(ip, 1000 + WINDOW), 0);
        succeeded(ip);
        // IPv6: another address of the same /64 waits too.
        for _ in 0..MAX_FAILS {
            failed("2001:db8:1:2::10", 2000);
        }
        assert!(wait_for("2001:db8:1:2:ffff::99", 2001) > 0);
        assert_eq!(wait_for("2001:db8:1:3::10", 2001), 0);
        succeeded("2001:db8:1:2::1");
        assert_eq!(key("::ffff:198.51.100.9"), "198.51.100.9");
    }
}
