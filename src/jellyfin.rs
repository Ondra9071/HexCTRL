//! Jellyfin: password login (only the access token is kept) and what the user's
//! devices are playing, read from the server's session list.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::jellyfin_path;
use crate::music::{Failure, Playback, Poll, Track, agent};

pub const NEED_LOGIN: &str = "Sign in to Jellyfin in the app";

/// Jellyfin counts time in 100 ns ticks.
const TICKS_PER_MS: u64 = 10_000;

#[derive(Serialize, Deserialize)]
struct Login {
    url: String,
    token: String,
    user_id: String,
    device_id: String,
}

fn authorization(device_id: &str, token: Option<&str>) -> String {
    let mut header = format!(
        "MediaBrowser Client=\"HexCTRL\", Device=\"HexCTRL\", DeviceId=\"{device_id}\", Version=\"{}\"",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(token) = token {
        header.push_str(&format!(", Token=\"{token}\""));
    }
    header
}

/// The address as typed, with a scheme and without a trailing slash.
fn base_url(input: &str) -> String {
    let url = input.trim().trim_end_matches('/');
    if url.contains("://") { url.into() } else { format!("http://{url}") }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AuthResponse {
    access_token: String,
    user: User,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct User {
    id: String,
}

pub fn login(url: &str, user: &str, password: &str) -> Result<()> {
    let url = base_url(url);
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).map_err(|e| anyhow::anyhow!("random: {e}"))?;
    let device_id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let body = serde_json::to_vec(&serde_json::json!({ "Username": user.trim(), "Pw": password }))?;
    let mut resp = agent()
        .post(format!("{url}/Users/AuthenticateByName"))
        .header("Authorization", &authorization(&device_id, None))
        .header("Content-Type", "application/json")
        .send(&body[..])
        .context("Jellyfin is unreachable")?;
    match resp.status().as_u16() {
        200 => {}
        401 => bail!("Wrong username or password"),
        s => bail!("Login failed (HTTP {s})"),
    }
    let parsed: AuthResponse = serde_json::from_str(&resp.body_mut().read_to_string()?)
        .context("Unexpected response, is this a Jellyfin address?")?;
    save(&jellyfin_path(), &Login { url, token: parsed.access_token, user_id: parsed.user.id, device_id })
}

/// Writes the token readable by the owner only.
fn save(path: &Path, login: &Login) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(&tmp)?.write_all(&serde_json::to_vec_pretty(login)?)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Session {
    user_id: Option<String>,
    now_playing_item: Option<Item>,
    play_state: Option<PlayState>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    id: String,
    name: String,
    media_type: Option<String>,
    #[serde(default)]
    artists: Vec<String>,
    album_artist: Option<String>,
    run_time_ticks: Option<u64>,
    album_id: Option<String>,
    album_primary_image_tag: Option<String>,
    #[serde(default)]
    image_tags: HashMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PlayState {
    position_ticks: Option<u64>,
    is_paused: bool,
}

/// The user's audio session; one that is playing wins over a paused one.
fn pick(sessions: Vec<Session>, user_id: &str) -> Option<(Item, PlayState)> {
    sessions
        .into_iter()
        .filter(|s| s.user_id.as_deref() == Some(user_id))
        .filter_map(|s| Some((s.now_playing_item?, s.play_state.unwrap_or_default())))
        .filter(|(item, _)| item.media_type.as_deref() == Some("Audio"))
        .min_by_key(|(_, state)| state.is_paused)
}

fn cover_url(base: &str, item: &Item) -> Option<String> {
    let (id, tag) = match (&item.album_id, &item.album_primary_image_tag) {
        (Some(album), Some(tag)) => (album, tag),
        _ => (&item.id, item.image_tags.get("Primary")?),
    };
    Some(format!("{base}/Items/{id}/Images/Primary?tag={tag}&maxWidth=480&format=Jpg"))
}

pub struct Client {
    path: PathBuf,
    /// Track and position last reported by a player, and when it was first seen.
    reported: Option<(String, u64, Instant)>,
}

impl Client {
    pub fn new(path: &Path) -> Self {
        Self { path: path.into(), reported: None }
    }

    /// Players report the position only every few seconds; between reports it is counted here.
    fn position(&mut self, id: &str, position_ms: u64, paused: bool, now: Instant) -> u64 {
        match &self.reported {
            Some((old, pos, since)) if !paused && old == id && *pos == position_ms => {
                position_ms + now.duration_since(*since).as_millis() as u64
            }
            _ => {
                self.reported = Some((id.into(), position_ms, now));
                position_ms
            }
        }
    }

    pub fn poll(&mut self, http: &ureq::Agent) -> Result<Poll, Failure> {
        // Read every time: it is a tiny file and login or logout take effect at once.
        let login: Login = fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .ok_or_else(|| Failure::NeedLogin(NEED_LOGIN.into()))?;
        let unavailable = |e| Failure::Temporary(format!("Jellyfin is unreachable: {e}"));
        let mut resp = http
            .get(format!("{}/Sessions", login.url))
            .header("Authorization", &authorization(&login.device_id, Some(&login.token)))
            .call()
            .map_err(unavailable)?;
        match resp.status().as_u16() {
            200 => {}
            401 | 403 => return Err(Failure::NeedLogin(NEED_LOGIN.into())),
            s => return Err(Failure::Temporary(format!("Jellyfin returned HTTP {s}"))),
        }
        let sessions: Vec<Session> = resp.body_mut().read_json().map_err(unavailable)?;
        let Some((item, state)) = pick(sessions, &login.user_id) else { return Ok(Poll::Nothing) };
        let now = Instant::now();
        let reported = state.position_ticks.unwrap_or(0) / TICKS_PER_MS;
        let progress_ms = self.position(&item.id, reported, state.is_paused, now);
        let cover_url = cover_url(&login.url, &item);
        let artist = if item.artists.is_empty() {
            item.album_artist.unwrap_or_default()
        } else {
            item.artists.join(", ")
        };
        Ok(Poll::Playing(Playback {
            track: Track {
                id: item.id,
                title: item.name,
                artist,
                duration_ms: item.run_time_ticks.unwrap_or(0) / TICKS_PER_MS,
                cover_url,
            },
            progress_ms,
            is_playing: !state.is_paused,
            fetched_at: now,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn picks_own_playing_audio() {
        let sessions: Vec<Session> = serde_json::from_str(
            r#"[
            {"UserId":"other","NowPlayingItem":{"Id":"a","Name":"A","MediaType":"Audio"}},
            {"UserId":"me","NowPlayingItem":{"Id":"m","Name":"Film","MediaType":"Video"}},
            {"UserId":"me","NowPlayingItem":{"Id":"p","Name":"P","MediaType":"Audio"},"PlayState":{"IsPaused":true}},
            {"UserId":"me","NowPlayingItem":{"Id":"s","Name":"S","MediaType":"Audio","AlbumId":"al",
             "AlbumPrimaryImageTag":"t"},"PlayState":{"PositionTicks":50000000,"IsPaused":false}},
            {"UserId":"me"}]"#,
        )
        .unwrap();
        let (item, state) = pick(sessions, "me").unwrap();
        assert_eq!(item.id, "s");
        assert_eq!(state.position_ticks.unwrap() / TICKS_PER_MS, 5000);
        assert_eq!(cover_url("http://h", &item).unwrap(), "http://h/Items/al/Images/Primary?tag=t&maxWidth=480&format=Jpg");
    }

    #[test]
    fn position_runs_between_reports() {
        let mut c = Client::new(Path::new("unused"));
        let t = Instant::now();
        let later = t + Duration::from_secs(3);
        assert_eq!(c.position("a", 1000, false, t), 1000);
        assert_eq!(c.position("a", 1000, false, later), 4000);
        assert_eq!(c.position("a", 1000, true, later), 1000);
        assert_eq!(c.position("a", 9000, false, later), 9000);
    }

    #[test]
    fn completes_the_address() {
        assert_eq!(base_url(" nas:8096/ "), "http://nas:8096");
        assert_eq!(base_url("https://x.cz/jellyfin/"), "https://x.cz/jellyfin");
    }
}
