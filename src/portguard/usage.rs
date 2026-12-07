//! What the Minecraft gate costs the server, for the « Porte Minecraft » card (Ressources):
//! - the Java gate (menu of a refused game, proxy of a server behind the gate) runs inside
//!   DevHub: its CPU is the time spent running its connections (`Timed`, each poll measured),
//!   its network the bytes of the players' connections (`wire.rs`), its RAM can't be told
//!   apart from DevHub's;
//! - the Bedrock gate is its own process (`devhub-bedrock-gate`, started by DevHub in its
//!   container): CPU and RAM read in /proc, network and players asked to the gate
//!   (`GET /devhub/stats`, `bedrock-gate/usage.go`).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);

/// The Java gate's counters.
pub struct Meter {
    busy_ns: AtomicU64,
    rx: AtomicU64,
    tx: AtomicU64,
    players: AtomicI64,
    joins: AtomicU64,
}

pub static JAVA: Meter = Meter {
    busy_ns: AtomicU64::new(0),
    rx: AtomicU64::new(0),
    tx: AtomicU64::new(0),
    players: AtomicI64::new(0),
    joins: AtomicU64::new(0),
};

impl Meter {
    pub fn received(&self, n: usize) {
        self.rx.fetch_add(n as u64, Ordering::Relaxed);
    }
    pub fn sent(&self, n: usize) {
        self.tx.fetch_add(n as u64, Ordering::Relaxed);
    }
}

/// A future whose running time is added to the Java gate's CPU time.
struct Timed<F>(Pin<Box<F>>);

impl<F: Future> Future for Timed<F> {
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let t = Instant::now();
        let r = self.0.as_mut().poll(cx);
        JAVA.busy_ns
            .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        r
    }
}

struct Present;
impl Drop for Present {
    fn drop(&mut self) {
        JAVA.players.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One Java player's connection to the gate: counted while it lasts, its work timed.
pub async fn java<F: Future>(f: F) -> F::Output {
    JAVA.players.fetch_add(1, Ordering::Relaxed);
    JAVA.joins.fetch_add(1, Ordering::Relaxed);
    let _here = Present;
    Timed(Box::pin(f)).await
}

/// The Bedrock gate's process, while it runs.
static GATE_PID: AtomicU32 = AtomicU32::new(0);

pub fn gate_started(pid: Option<u32>) {
    GATE_PID.store(pid.unwrap_or(0), Ordering::Relaxed);
}

pub fn gate_stopped() {
    GATE_PID.store(0, Ordering::Relaxed);
}

/// One side of the gate, as the card shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub running: bool,
    /// Of one core (100 % = one core busy).
    pub cpu_pct: f64,
    /// None: counted with DevHub's own (the Java gate).
    pub mem_mb: Option<f64>,
    /// Bytes per second, from and to the players.
    pub rx_bps: f64,
    pub tx_bps: f64,
    /// Since DevHub (or the gate) started.
    pub rx_total: u64,
    pub tx_total: u64,
    pub players: i64,
    pub joins: u64,
}

impl Side {
    /// For /live/stats (`_gate_java`, `_gate_bedrock`): app.js writes the figures.
    pub fn live(&self, cpu_max: f64) -> serde_json::Value {
        let r1 = |v: f64| (v * 10.0).round() / 10.0;
        serde_json::json!({
            "state": if self.running { "running" } else { "exited" },
            "cpu": r1(self.cpu_pct),
            "cpu_max": cpu_max,
            "gmem": self.mem_mb.map(r1),
            "rx_bps": self.rx_bps.round(),
            "tx_bps": self.tx_bps.round(),
            "rx": self.rx_total,
            "tx": self.tx_total,
            "players": self.players,
            "joins": self.joins,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub java: Side,
    pub bedrock: Side,
}

static NOW: LazyLock<Mutex<Usage>> = LazyLock::new(Default::default);

pub fn now() -> Usage {
    NOW.lock().unwrap().clone()
}

/// CPU seconds of a process (user + system), from /proc/<pid>/stat.
fn cpu_secs(stat: &str) -> Option<f64> {
    // The command name, in parentheses, may hold spaces: fields counted after it.
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // utime and stime are fields 14 and 15 of the line, 12 and 13 after the name.
    let ticks: u64 = f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?;
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    Some(ticks as f64 / if hz > 0 { hz as f64 } else { 100.0 })
}

/// Resident memory in MB, from /proc/<pid>/status.
fn rss_mb(status: &str) -> Option<f64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024.0)
}

#[derive(serde::Deserialize, Default)]
struct GateStats {
    rx: u64,
    tx: u64,
    players: i64,
    joins: u64,
}

async fn gate_stats(client: &reqwest::Client) -> Option<GateStats> {
    let res = client
        .get(format!("http://{}/devhub/stats", super::gate::SIGNAL))
        .send()
        .await
        .ok()?;
    res.json().await.ok()
}

fn rate(now: u64, before: u64, secs: f64) -> f64 {
    if secs <= 0.0 {
        0.0
    } else {
        now.saturating_sub(before) as f64 / secs
    }
}

/// Measures every 2 s, for as long as DevHub runs.
pub fn spawn() {
    tokio::spawn(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(1))
            .build()
            .ok();
        let mut at = Instant::now();
        let mut java_busy = JAVA.busy_ns.load(Ordering::Relaxed);
        let (mut java_rx, mut java_tx) = (0u64, 0u64);
        let mut gate: Option<(u32, f64, u64, u64)> = None; // pid, cpu s, rx, tx
        loop {
            tokio::time::sleep(EVERY).await;
            let secs = at.elapsed().as_secs_f64();
            at = Instant::now();
            let busy = JAVA.busy_ns.load(Ordering::Relaxed);
            let (rx, tx) = (
                JAVA.rx.load(Ordering::Relaxed),
                JAVA.tx.load(Ordering::Relaxed),
            );
            let java = Side {
                running: true,
                cpu_pct: busy.saturating_sub(java_busy) as f64 / 1e9 / secs * 100.0,
                mem_mb: None,
                rx_bps: rate(rx, java_rx, secs),
                tx_bps: rate(tx, java_tx, secs),
                rx_total: rx,
                tx_total: tx,
                players: JAVA.players.load(Ordering::Relaxed).max(0),
                joins: JAVA.joins.load(Ordering::Relaxed),
            };
            (java_busy, java_rx, java_tx) = (busy, rx, tx);

            let pid = GATE_PID.load(Ordering::Relaxed);
            let mut bedrock = Side::default();
            if pid != 0 {
                let stat = tokio::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .await
                    .ok();
                let status = tokio::fs::read_to_string(format!("/proc/{pid}/status"))
                    .await
                    .ok();
                let cpu = stat.as_deref().and_then(cpu_secs);
                let g = match &client {
                    Some(c) => gate_stats(c).await.unwrap_or_default(),
                    None => GateStats::default(),
                };
                if let Some(cpu) = cpu {
                    // The same process as last time: the difference; a new one starts at 0.
                    let before = gate.filter(|g| g.0 == pid);
                    bedrock = Side {
                        running: true,
                        cpu_pct: before.map_or(0.0, |b| (cpu - b.1).max(0.0) / secs * 100.0),
                        mem_mb: status.as_deref().and_then(rss_mb),
                        rx_bps: before.map_or(0.0, |b| rate(g.rx, b.2, secs)),
                        tx_bps: before.map_or(0.0, |b| rate(g.tx, b.3, secs)),
                        rx_total: g.rx,
                        tx_total: g.tx,
                        players: g.players,
                        joins: g.joins,
                    };
                    gate = Some((pid, cpu, g.rx, g.tx));
                }
            } else {
                gate = None;
            }
            *NOW.lock().unwrap() = Usage { java, bedrock };
        }
    });
}

/// « 1.2 Ko/s » (as app.js writes it, `gsize`).
pub fn speed(bps: f64) -> String {
    format!("{}/s", size(bps as u64))
}

/// « 12.4 Mo », « 980 Ko », « 0.3 Ko »: never in bytes (app.js writes it the same way).
pub fn size(b: u64) -> String {
    let b = b as f64;
    let (v, u) = if b >= 1e9 {
        (b / 1e9, "Go")
    } else if b >= 1e6 {
        (b / 1e6, "Mo")
    } else {
        (b / 1e3, "Ko")
    };
    if v >= 100.0 {
        format!("{v:.0} {u}")
    } else {
        format!("{v:.1} {u}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_files_are_read() {
        let stat =
            "1234 (devhub bedrock) S 1 1 1 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 9 0 100 1000 200";
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        assert_eq!(cpu_secs(stat), Some(300.0 / hz));
        assert_eq!(
            rss_mb("Name:\tx\nVmRSS:\t   20480 kB\nThreads: 9\n"),
            Some(20.0)
        );
        // Our own process: something sensible.
        let me = std::fs::read_to_string("/proc/self/stat").unwrap();
        assert!(cpu_secs(&me).is_some());
    }

    #[test]
    fn sizes_read_in_french() {
        assert_eq!(size(300), "0.3 Ko");
        assert_eq!(size(12_400), "12.4 Ko");
        assert_eq!(size(980_000), "980 Ko");
        assert_eq!(speed(2_500_000.0), "2.5 Mo/s");
    }

    #[tokio::test]
    async fn java_connections_are_counted_and_timed() {
        let before = JAVA.joins.load(Ordering::Relaxed);
        let busy = JAVA.busy_ns.load(Ordering::Relaxed);
        let inside = java(async {
            let mut x = 0u64;
            for i in 0..200_000u64 {
                x = x.wrapping_add(std::hint::black_box(i));
            }
            assert!(JAVA.players.load(Ordering::Relaxed) >= 1);
            x
        })
        .await;
        assert!(inside > 0);
        assert!(JAVA.joins.load(Ordering::Relaxed) > before);
        assert!(JAVA.busy_ns.load(Ordering::Relaxed) > busy);
    }
}
