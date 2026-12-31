//! What is playing: the state shared with the renderer and the thread that keeps
//! asking the chosen source (Spotify or Jellyfin).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::config::{MusicSource, PageKind, Settings, jellyfin_path, token_path};
use crate::theme::Theme;
use crate::{jellyfin, spotify};

const POLL_INTERVAL: Duration = Duration::from_secs(3);

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into()
}

// ---------------------------------------------------------------- state shared with the renderer

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Playback {
    pub track: Track,
    pub progress_ms: u64,
    pub is_playing: bool,
    pub fetched_at: Instant,
}

impl Playback {
    /// Estimated current position: last known + elapsed time (only while playing).
    pub fn progress_now(&self) -> u64 {
        let extra = if self.is_playing { self.fetched_at.elapsed().as_millis() as u64 } else { 0 };
        (self.progress_ms + extra).min(self.track.duration_ms.max(1))
    }
}

#[derive(Default)]
pub struct Shared {
    pub playback: Option<Playback>,
    pub theme: Option<Arc<Theme>>,
    /// Message for the display when there is nothing to show (login error etc.).
    pub message: Option<String>,
    poller: Option<std::thread::Thread>,
}

impl Shared {
    /// Poll again immediately (after login or logout).
    pub fn wake(&self) {
        if let Some(t) = &self.poller {
            t.unpark();
        }
    }
}

pub type SharedState = Arc<Mutex<Shared>>;

/// An error where it matters whether time alone will fix it or a new login is needed.
#[derive(Debug)]
pub enum Failure {
    NeedLogin(String),
    Temporary(String),
}

/// Result of one question to the source.
pub enum Poll {
    Nothing,
    Playing(Playback),
    /// The server asked us to slow down (HTTP 429).
    RateLimited(Duration),
}

fn download_cover(agent: &ureq::Agent, url: &str) -> Result<image::RgbaImage> {
    let mut resp = agent.get(url).call()?;
    if resp.status().as_u16() != 200 {
        bail!("HTTP {}", resp.status());
    }
    let bytes = resp.body_mut().with_config().limit(10 * 1024 * 1024).read_to_vec()?;
    Ok(image::load_from_memory(&bytes)?.to_rgba8())
}

/// Starts the thread that polls playback and fills `SharedState`.
pub fn spawn_poller(settings: Arc<Mutex<Settings>>) -> Result<SharedState> {
    let shared: SharedState = Arc::new(Mutex::new(Shared::default()));
    let state = shared.clone();

    std::thread::Builder::new().name("music".into()).spawn(move || {
        let http = agent();
        let mut spotify = spotify::Auth::new("", &token_path());
        let mut jellyfin = jellyfin::Client::new(&jellyfin_path());
        let mut last_message = String::new();
        let mut last_source = None;
        loop {
            let (source, client_id, enabled) = {
                let s = settings.lock().unwrap();
                let enabled = s.pages.iter().any(|p| p.kind == PageKind::Music && p.enabled);
                (s.music_source, s.spotify_client_id.trim().to_string(), enabled)
            };
            if client_id != spotify.client_id {
                spotify = spotify::Auth::new(&client_id, &token_path());
            }
            // Nothing from the previous source may stay on the display.
            if last_source.replace(source) != Some(source) {
                let mut s = state.lock().unwrap();
                s.playback = None;
                s.message = None;
                last_message.clear();
            }
            let missing = match source {
                MusicSource::Spotify => client_id.is_empty().then_some("Sign in to Spotify in the app"),
                MusicSource::Jellyfin => (!jellyfin_path().exists()).then_some(jellyfin::NEED_LOGIN),
            };
            let delay = if missing.is_some() || !enabled {
                let mut s = state.lock().unwrap();
                s.playback = None;
                s.message = missing.map(str::to_string);
                Duration::from_secs(1)
            } else {
                let result = match source {
                    MusicSource::Spotify => spotify::poll(&http, &mut spotify),
                    MusicSource::Jellyfin => jellyfin.poll(&http),
                };
                apply(&http, result, &state, &mut last_message)
            };
            // Parking lets a finished login wake the poller at once.
            std::thread::park_timeout(delay);
        }
    })
    .map(|handle| shared.lock().unwrap().poller = Some(handle.thread().clone()))?;
    Ok(shared)
}

fn set_message(state: &SharedState, last: &mut String, msg: &str, level: log::Level) {
    if last != msg {
        log::log!(level, "{msg}");
        *last = msg.to_string();
    }
    let mut s = state.lock().unwrap();
    s.message = Some(msg.to_string());
}

/// Stores one answer; returns how long to wait before the next question.
fn apply(
    http: &ureq::Agent,
    result: Result<Poll, Failure>,
    state: &SharedState,
    last_message: &mut String,
) -> Duration {
    const RETRY_LOGIN: Duration = Duration::from_secs(10);
    const RETRY_TEMP: Duration = Duration::from_secs(5);
    let interval = POLL_INTERVAL;

    match result {
        Err(Failure::NeedLogin(m)) => {
            state.lock().unwrap().playback = None;
            set_message(state, last_message, &m, log::Level::Warn);
            RETRY_LOGIN
        }
        Err(Failure::Temporary(m)) => {
            set_message(state, last_message, &m, log::Level::Warn);
            RETRY_TEMP
        }
        Ok(Poll::RateLimited(wait)) => {
            log::warn!("Rate limit, waiting {} s", wait.as_secs());
            wait
        }
        Ok(Poll::Nothing) => {
            last_message.clear();
            let mut s = state.lock().unwrap();
            s.playback = None;
            s.message = None;
            interval
        }
        Ok(Poll::Playing(playback)) => {
            last_message.clear();
            // The cover is downloaded outside the lock; playback and theme are then swapped together.
            let current_url = state.lock().unwrap().theme.as_ref().map(|t| t.url.clone());
            let wanted = playback.track.cover_url.clone().unwrap_or_default();
            let new_theme = if current_url.as_deref() != Some(wanted.as_str()) {
                let img = if wanted.is_empty() {
                    None
                } else {
                    download_cover(http, &wanted)
                        .map_err(|e| log::warn!("Could not download the cover: {e:#}"))
                        .ok()
                };
                Some(Arc::new(Theme::build(wanted, img.as_ref())))
            } else {
                None
            };

            let next = next_poll_delay(&playback, interval);
            let mut s = state.lock().unwrap();
            if s.playback.as_ref().map(|p| &p.track) != Some(&playback.track) {
                log::info!("Playing: {} – {}", playback.track.artist, playback.track.title);
            }
            s.playback = Some(playback);
            s.message = None;
            if let Some(t) = new_theme {
                s.theme = Some(t);
            }
            next
        }
    }
}

/// Near the end of a track we ask sooner, so the next track shows up right away.
fn next_poll_delay(p: &Playback, interval: Duration) -> Duration {
    if !p.is_playing || p.track.duration_ms == 0 {
        return interval;
    }
    let remaining = p.track.duration_ms.saturating_sub(p.progress_ms);
    interval.min(Duration::from_millis(remaining + 400)).max(Duration::from_millis(500))
}

