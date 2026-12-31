//! Internet speed measured against the nearest speedtest.net server, as often as the settings say.
//! The last result is kept on disk, so a restart does not measure again.

use std::io::Read as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::{PageKind, Settings, config_dir};

const SERVERS: &str = "https://www.speedtest.net/api/js/servers?engine=js&limit=5";
const RETRY: Duration = Duration::from_secs(300);
const STREAMS: usize = 4;
/// The first part of a transfer is still speeding up and is not counted.
const WARMUP: Duration = Duration::from_secs(2);
const MEASURE: Duration = Duration::from_secs(8);
const UPLOAD_CHUNK: usize = 1_000_000;

#[derive(Clone, Copy)]
pub struct Speed {
    /// Megabits per second.
    pub down: f64,
    pub up: f64,
    /// When the result arrived, for the pop-in animation.
    pub at: Instant,
}

#[derive(Deserialize)]
struct Server {
    host: String,
}

fn nearest(agent: &ureq::Agent) -> Result<String> {
    let servers: Vec<Server> = agent.get(SERVERS).call()?.body_mut().read_json()?;
    servers
        .into_iter()
        .filter_map(|s| {
            let base = format!("http://{}", s.host);
            let started = Instant::now();
            agent.get(format!("{base}/download?size=1")).call().ok()?.body_mut().read_to_vec().ok()?;
            Some((started.elapsed(), base))
        })
        .min_by_key(|(latency, _)| *latency)
        .map(|(_, base)| base)
        .context("no server answers")
}

/// Runs `transfer` on several connections at once and returns Mbit/s after the warm-up.
fn measure(transfer: impl Fn(&AtomicU64, Instant) -> Result<()> + Sync) -> Result<f64> {
    let bytes = AtomicU64::new(0);
    let start = Instant::now();
    let end = start + WARMUP + MEASURE;
    let (before, counted_from) = std::thread::scope(|scope| {
        for _ in 0..STREAMS {
            scope.spawn(|| {
                while Instant::now() < end {
                    if let Err(e) = transfer(&bytes, end) {
                        log::debug!("Speedtest: {e:#}");
                        break;
                    }
                }
            });
        }
        std::thread::sleep(WARMUP);
        (bytes.load(Ordering::Relaxed), Instant::now())
    });
    let counted = bytes.load(Ordering::Relaxed) - before;
    if counted == 0 {
        bail!("nothing was transferred");
    }
    Ok(counted as f64 * 8.0 / 1e6 / counted_from.elapsed().as_secs_f64())
}

fn run(agent: &ureq::Agent) -> Result<Speed> {
    let base = nearest(agent)?;
    let down = measure(|bytes, end| {
        let mut response = agent.get(format!("{base}/download?size=25000000")).call()?;
        let mut reader = response.body_mut().as_reader();
        let mut buf = [0; 64 * 1024];
        while Instant::now() < end {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(())
    })?;
    let payload = vec![0u8; UPLOAD_CHUNK];
    let up = measure(|bytes, _| {
        agent.post(format!("{base}/upload")).send(&payload[..])?.body_mut().read_to_vec()?;
        bytes.fetch_add(UPLOAD_CHUNK as u64, Ordering::Relaxed);
        Ok(())
    })?;
    Ok(Speed { down, up, at: Instant::now() })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into()
}

#[derive(Serialize, Deserialize, Clone, Copy)]
struct Saved {
    down: f64,
    up: f64,
    /// UNIX seconds.
    measured_at: u64,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A result from the future means the clock was changed; measure again then.
fn is_due(measured_at: u64, now: u64, hours: u32) -> bool {
    now < measured_at || now - measured_at >= u64::from(hours) * 3600
}

/// Background thread; measures only while the PC page is enabled. `None` = nothing to show.
pub fn spawn(settings: Arc<Mutex<Settings>>) -> Arc<Mutex<Option<Speed>>> {
    let out = Arc::new(Mutex::new(None));
    let shared = out.clone();
    std::thread::spawn(move || {
        let agent = agent();
        let path = config_dir().join("speedtest.json");
        let mut last: Option<Saved> =
            std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok());
        let mut retry_at = Instant::now();
        loop {
            let (hours, page) = {
                let s = settings.lock().unwrap();
                (s.speed_every_hours, s.pages.iter().any(|p| p.kind == PageKind::Pc && p.enabled))
            };
            if hours == 0 {
                *shared.lock().unwrap() = None;
            } else {
                if let Some(saved) = last {
                    shared.lock().unwrap().get_or_insert(Speed { down: saved.down, up: saved.up, at: Instant::now() });
                }
                let due = last.is_none_or(|s| is_due(s.measured_at, unix_now(), hours));
                if page && due && Instant::now() >= retry_at {
                    match run(&agent) {
                        Ok(speed) => {
                            log::info!("Speedtest: ↓ {:.0} Mbit/s, ↑ {:.0} Mbit/s", speed.down, speed.up);
                            *shared.lock().unwrap() = Some(speed);
                            let saved = Saved { down: speed.down, up: speed.up, measured_at: unix_now() };
                            if let Ok(json) = serde_json::to_vec(&saved) {
                                let _ = std::fs::create_dir_all(config_dir()).and_then(|()| std::fs::write(&path, json));
                            }
                            last = Some(saved);
                        }
                        Err(e) => {
                            log::warn!("Speedtest: {e:#}");
                            retry_at = Instant::now() + RETRY;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_once_per_interval() {
        assert!(!is_due(1000, 1000 + 86_399, 24));
        assert!(is_due(1000, 1000 + 86_400, 24));
        assert!(is_due(1000, 500, 24));
    }

    #[test]
    #[ignore = "uses the network"]
    fn real_measurement() {
        let speed = run(&agent()).unwrap();
        println!("down {:.0} Mbit/s, up {:.0} Mbit/s", speed.down, speed.up);
        assert!(speed.down > 0.0 && speed.up > 0.0);
    }
}
