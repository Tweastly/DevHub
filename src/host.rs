//! The server itself: CPU, memory, disk, uptime. /proc/stat, /proc/meminfo and
//! /proc/uptime are not namespaced, so they describe the whole VPS even from inside
//! the DevHub container; the disk is measured on the data directory (a host bind mount).

use bollard::Docker;

#[derive(Clone, Default)]
pub struct Host {
    pub name: String,
    pub ncpu: i64,
    pub cpu_pct: f64,
    pub mem_used_mb: i64,
    pub mem_total_mb: i64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub uptime_secs: i64,
    pub images_bytes: i64,
}

impl Host {
    pub fn disk_pct(&self) -> f64 {
        if self.disk_total == 0 {
            0.0
        } else {
            self.disk_used as f64 / self.disk_total as f64 * 100.0
        }
    }
}

/// Keeps the previous /proc/stat sample to compute CPU usage between two reads.
#[derive(Default)]
pub struct Sampler {
    prev: Option<(CpuTimes, std::time::Instant)>,
    /// Last Docker info/df read.
    slow: Option<std::time::Instant>,
}

/// The aggregate `cpu` line of /proc/stat, in ticks (USER_HZ).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CpuTimes {
    /// user + nice + system + irq + softirq + steal (guest time is already in user/nice).
    pub busy: u64,
    /// idle + iowait.
    pub idle: u64,
    /// Online CPUs (`cpuN` lines).
    pub ncpu: u64,
}

/// Parses /proc/stat.
pub fn parse_stat(s: &str) -> Option<CpuTimes> {
    let mut lines = s.lines();
    let first = lines.next()?;
    let mut f = first.split_whitespace();
    if f.next()? != "cpu" {
        return None;
    }
    let v: Vec<u64> = f.filter_map(|x| x.parse().ok()).collect();
    let at = |i: usize| v.get(i).copied().unwrap_or(0);
    let ncpu = lines
        .take_while(|l| l.starts_with("cpu"))
        .filter(|l| l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        .count() as u64;
    Some(CpuTimes {
        busy: at(0) + at(1) + at(2) + at(5) + at(6) + at(7),
        idle: v.get(3)? + at(4),
        ncpu: ncpu.max(1),
    })
}

fn cpu_times() -> Option<CpuTimes> {
    parse_stat(&std::fs::read_to_string("/proc/stat").ok()?)
}

/// Ticks per second of /proc/stat.
fn user_hz() -> f64 {
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz > 0 {
        hz as f64
    } else {
        100.0
    }
}

/// Share of the server's CPU time spent working between two samples, in %.
///
/// The busy time is weighed against what the CPUs could do in the elapsed time, never
/// against the idle counter: on some kernels (tickless idle, virtual machines) the idle
/// and iowait counters of /proc/stat stall or step back, so `1 - idle / total` read 100 %
/// on a server htop showed at 20 %. The idle counter only serves when it moved normally
/// and the clock is unusable.
pub fn usage(prev: CpuTimes, now: CpuTimes, elapsed_secs: f64, hz: f64) -> Option<f64> {
    let busy = now.busy.checked_sub(prev.busy)? as f64;
    let capacity = elapsed_secs * hz * now.ncpu as f64;
    let pct = if capacity > 0.0 {
        busy / capacity * 100.0
    } else {
        let idle = now.idle.checked_sub(prev.idle)? as f64;
        if busy + idle <= 0.0 {
            return None;
        }
        busy / (busy + idle) * 100.0
    };
    Some(pct.clamp(0.0, 100.0))
}

fn meminfo() -> (i64, i64) {
    let s = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let field = |k: &str| {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
            / 1024
    };
    let total = field("MemTotal:");
    (total - field("MemAvailable:"), total)
}

fn disk(path: &str) -> (u64, u64) {
    let Ok(c) = std::ffi::CString::new(path) else {
        return (0, 0);
    };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return (0, 0);
    }
    let total = s.f_blocks as u64 * s.f_frsize as u64;
    let free = s.f_bavail as u64 * s.f_frsize as u64;
    (total - free, total)
}

impl Sampler {
    /// Refreshes `h`. Cheap reads every call; Docker info/df only every 5 min.
    pub async fn sample(&mut self, d: &Docker, data_dir: &str, h: &mut Host) {
        if let Some(now) = cpu_times() {
            let at = std::time::Instant::now();
            if let Some((prev, then)) = self.prev {
                let secs = at.duration_since(then).as_secs_f64();
                if let Some(pct) = usage(prev, now, secs, user_hz()) {
                    h.cpu_pct = pct;
                }
            }
            self.prev = Some((now, at));
        }
        (h.mem_used_mb, h.mem_total_mb) = meminfo();
        (h.disk_used, h.disk_total) = disk(data_dir);
        h.uptime_secs = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split('.').next().and_then(|x| x.parse().ok()))
            .unwrap_or(0);
        if self
            .slow
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(300))
        {
            self.slow = Some(std::time::Instant::now());
            if let Ok(i) = d.info().await {
                h.name = i.name.unwrap_or_else(|| "serveur".into());
                h.ncpu = i.ncpu.unwrap_or(1);
            }
            if let Ok(df) = crate::docker::disk_usage().await {
                h.images_bytes = df.images_bytes;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  100 5 50 1000 20 3 2 10 7 0\ncpu0 50 2 25 500 10 1 1 5 3 0\ncpu1 50 3 25 500 10 2 1 5 4 0\nintr 12345\nctxt 999\n";

    #[test]
    fn parses_busy_idle_and_cpus() {
        let t = parse_stat(STAT).unwrap();
        // user+nice+system+irq+softirq+steal; guest (7) is already in user.
        assert_eq!(t.busy, 100 + 5 + 50 + 3 + 2 + 10);
        assert_eq!(t.idle, 1020);
        assert_eq!(t.ncpu, 2);
        assert_eq!(parse_stat("intr 1\n"), None);
    }

    #[test]
    fn usage_follows_busy_time_over_the_clock() {
        let a = CpuTimes {
            busy: 1000,
            idle: 5000,
            ncpu: 4,
        };
        // 4 cores × 100 ticks/s × 5 s = 2000 ticks; 400 busy = 20 %.
        let b = CpuTimes {
            busy: 1400,
            idle: 6600,
            ncpu: 4,
        };
        assert_eq!(usage(a, b, 5.0, 100.0), Some(20.0));
    }

    #[test]
    fn stalled_or_backward_idle_counter_is_not_100_percent() {
        // The bug seen in production: idle+iowait did not move (or stepped back),
        // and 1 - idle/total read 100 %.
        let a = CpuTimes {
            busy: 1000,
            idle: 5000,
            ncpu: 4,
        };
        let stalled = CpuTimes {
            busy: 1400,
            idle: 5000,
            ncpu: 4,
        };
        let back = CpuTimes {
            busy: 1400,
            idle: 4000,
            ncpu: 4,
        };
        assert_eq!(usage(a, stalled, 5.0, 100.0), Some(20.0));
        assert_eq!(usage(a, back, 5.0, 100.0), Some(20.0));
    }

    #[test]
    fn usage_is_bounded_and_skips_counter_resets() {
        let a = CpuTimes {
            busy: 1000,
            idle: 5000,
            ncpu: 1,
        };
        let b = CpuTimes {
            busy: 3000,
            idle: 5000,
            ncpu: 1,
        };
        assert_eq!(usage(a, b, 1.0, 100.0), Some(100.0));
        assert_eq!(usage(b, a, 1.0, 100.0), None);
        // No clock: the idle counter, when it moved.
        let c = CpuTimes {
            busy: 1100,
            idle: 5300,
            ncpu: 1,
        };
        assert_eq!(usage(a, c, 0.0, 100.0), Some(25.0));
    }
}
