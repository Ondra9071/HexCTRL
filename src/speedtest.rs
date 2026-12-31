//! Internet speed measured against the nearest speedtest.net server: once after start, then hourly.

use std::io::Read as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;

use crate::config::{PageKind, Settings};

const SERVERS: &str = "https://www.speedtest.net/api/js/servers?engine=js&limit=5";
const EVERY: Duration = Duration::from_secs(3600);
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

/// Background thread; measures only while the PC page is enabled. `None` until the first result.
pub fn spawn(settings: Arc<Mutex<Settings>>) -> Arc<Mutex<Option<Speed>>> {
    let out = Arc::new(Mutex::new(None));
    let shared = out.clone();
    std::thread::spawn(move || {
        let agent = agent();
        let mut next = Instant::now();
        loop {
            let wanted = settings.lock().unwrap().pages.iter().any(|p| p.kind == PageKind::Pc && p.enabled);
            if wanted && Instant::now() >= next {
                match run(&agent) {
                    Ok(speed) => {
                        log::info!("Speedtest: ↓ {:.0} Mbit/s, ↑ {:.0} Mbit/s", speed.down, speed.up);
                        *shared.lock().unwrap() = Some(speed);
                        next = Instant::now() + EVERY;
                    }
                    Err(e) => {
                        log::warn!("Speedtest: {e:#}");
                        next = Instant::now() + RETRY;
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
    #[ignore = "uses the network"]
    fn real_measurement() {
        let speed = run(&agent()).unwrap();
        println!("down {:.0} Mbit/s, up {:.0} Mbit/s", speed.down, speed.up);
        assert!(speed.down > 0.0 && speed.up > 0.0);
    }
}
