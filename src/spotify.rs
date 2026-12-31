//! Spotify Web API: login (OAuth Authorization Code + PKCE, no client secret),
//! token refresh and what is playing.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{REDIRECT_URI, token_path};
use crate::music::{Failure, Playback, Poll, Track, agent};

const AUTH_URL: &str = "https://accounts.spotify.com/authorize";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const PLAYING_URL: &str = "https://api.spotify.com/v1/me/player/currently-playing";
const SCOPES: &str = "user-read-currently-playing user-read-playback-state";

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------- tokens

#[derive(Serialize, Deserialize, Clone)]
struct Token {
    access_token: String,
    refresh_token: String,
    /// UNIX time (s) at which the access token expires.
    expires_at: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

pub struct Auth {
    agent: ureq::Agent,
    pub client_id: String,
    path: PathBuf,
    token: Option<Token>,
}

impl Auth {
    pub fn new(client_id: &str, token_path: &Path) -> Self {
        Self { agent: agent(), client_id: client_id.into(), path: token_path.into(), token: None }
    }

    fn load(&mut self) -> Result<(), Failure> {
        if self.token.is_some() {
            return Ok(());
        }
        let text = fs::read_to_string(&self.path).map_err(|_| {
            Failure::NeedLogin("Sign in to Spotify in the app".into())
        })?;
        self.token = Some(
            serde_json::from_str(&text)
                .map_err(|_| Failure::NeedLogin("Damaged token – sign in again".into()))?,
        );
        Ok(())
    }

    fn save(&self) -> Result<()> {
        let token = self.token.as_ref().context("no token")?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(token)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// A valid access token; refreshes it when needed.
    pub fn access_token(&mut self) -> Result<String, Failure> {
        // Logout deletes the file; a new login replaces it.
        if !self.path.exists() {
            self.token = None;
        }
        self.load()?;
        let token = self.token.as_ref().expect("loaded");
        if token.expires_at > unix_now() + 60 {
            return Ok(token.access_token.clone());
        }
        self.refresh()
    }

    pub fn refresh(&mut self) -> Result<String, Failure> {
        self.load()?;
        let refresh = self.token.as_ref().expect("loaded").refresh_token.clone();
        let mut resp = self
            .agent
            .post(TOKEN_URL)
            .send_form([
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.as_str()),
                ("client_id", self.client_id.as_str()),
            ])
            .map_err(|e| Failure::Temporary(format!("Spotify is unreachable: {e}")))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        if status == 400 || status == 401 {
            // invalid_grant = token revoked / expired, invalid_client = wrong SPOTIFY_CLIENT_ID
            self.token = None;
            return Err(Failure::NeedLogin(format!(
                "The login expired, sign in again ({})",
                body.chars().take(80).collect::<String>()
            )));
        }
        if status != 200 {
            return Err(Failure::Temporary(format!("Token refresh failed (HTTP {status})")));
        }
        let parsed: TokenResponse = serde_json::from_str(&body)
            .map_err(|e| Failure::Temporary(format!("Unexpected Spotify response: {e}")))?;
        self.token = Some(Token {
            access_token: parsed.access_token.clone(),
            refresh_token: parsed.refresh_token.unwrap_or(refresh),
            expires_at: unix_now() + parsed.expires_in,
        });
        if let Err(e) = self.save() {
            log::warn!("Could not save the token: {e:#}");
        }
        log::debug!("Access token refreshed");
        Ok(parsed.access_token)
    }
}

// ---------------------------------------------------------------- login

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| anyhow!("random: {e}"))?;
    Ok(buf)
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        match bytes[i] {
            b'%' if s.is_char_boundary(i + 1) && s.is_char_boundary((i + 3).min(s.len())) && bytes.len() >= i + 3 => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extracts `code` and `state` from the callback URL.
fn parse_callback(input: &str) -> Result<(String, Option<String>)> {
    let input = input.trim();
    let (_, query) = input.split_once('?').context("The URL has no query")?;
    let query = query.split('#').next().unwrap_or(query);
    let (mut code, mut state, mut error) = (None, None, None);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "code" => code = Some(url_decode(v)),
                "state" => state = Some(url_decode(v)),
                "error" => error = Some(url_decode(v)),
                _ => {}
            }
        }
    }
    if let Some(e) = error {
        bail!("Spotify returned an error: {e}");
    }
    Ok((code.ok_or_else(|| anyhow!("The URL has no code parameter"))?, state))
}

/// Browser login (PKCE): opens Spotify and waits for the redirect on 127.0.0.1:8888.
pub fn login(client_id: &str, cancel: &AtomicBool) -> Result<()> {
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes::<48>()?);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = URL_SAFE_NO_PAD.encode(random_bytes::<12>()?);
    let url = format!(
        "{AUTH_URL}?client_id={}&response_type=code&redirect_uri={}&scope={}&code_challenge_method=S256&code_challenge={challenge}&state={state}",
        url_encode(client_id),
        url_encode(REDIRECT_URI),
        url_encode(SCOPES),
    );
    let listener = TcpListener::bind("127.0.0.1:8888").context("Port 8888 is in use")?;
    listener.set_nonblocking(true)?;
    open::that_detached(&url).context("Could not open the browser")?;

    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        if cancel.load(Ordering::SeqCst) {
            bail!("Login cancelled");
        }
        if Instant::now() > deadline {
            bail!("Login timed out");
        }
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        if let Some(code) = handle_callback(stream, &state)? {
            break code;
        }
    };

    let mut resp = agent()
        .post(TOKEN_URL)
        .send_form([
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("client_id", client_id),
            ("code_verifier", verifier.as_str()),
        ])
        .context("Spotify is unreachable")?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if status != 200 {
        bail!("Exchanging the code for a token failed (HTTP {status}): {body}");
    }
    let parsed: TokenResponse = serde_json::from_str(&body).context("Unexpected Spotify response")?;
    let mut auth = Auth::new(client_id, &token_path());
    auth.token = Some(Token {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token.context("Spotify returned no refresh token")?,
        expires_at: unix_now() + parsed.expires_in,
    });
    auth.save()
}

/// One HTTP request on the callback port. `None` = not the callback (favicon, wrong state), keep waiting.
fn handle_callback(mut stream: TcpStream, state: &str) -> Result<Option<String>> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    if BufReader::new((&stream).take(8192)).read_line(&mut line).is_err() {
        return Ok(None);
    }
    let target = line.split_whitespace().nth(1).unwrap_or("");
    let result = match target.starts_with("/callback?").then(|| parse_callback(target)) {
        Some(Ok((code, Some(got)))) if got == state => Ok(Some(code)),
        // Only a callback carrying our state may abort the login.
        Some(Err(e)) if target.contains(&format!("state={state}")) => Err(e),
        _ => Ok(None),
    };
    let text = match &result {
        Ok(Some(_)) => "Done, you can close this tab.",
        Ok(None) => "Nothing here.",
        Err(_) => "Login failed, try again in the app.",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    );
    result
}

// ---------------------------------------------------------------- playback polling

#[derive(Deserialize)]
struct ApiResponse {
    is_playing: Option<bool>,
    progress_ms: Option<u64>,
    currently_playing_type: Option<String>,
    item: Option<ApiItem>,
}

#[derive(Deserialize)]
struct ApiItem {
    id: Option<String>,
    name: String,
    duration_ms: Option<u64>,
    uri: Option<String>,
    #[serde(default)]
    artists: Vec<ApiNamed>,
    album: Option<ApiAlbum>,
    show: Option<ApiShow>,
    #[serde(default)]
    images: Vec<ApiImage>,
}

#[derive(Deserialize)]
struct ApiNamed {
    name: String,
}

#[derive(Deserialize)]
struct ApiAlbum {
    #[serde(default)]
    images: Vec<ApiImage>,
}

#[derive(Deserialize)]
struct ApiShow {
    name: String,
    publisher: Option<String>,
    #[serde(default)]
    images: Vec<ApiImage>,
}

#[derive(Deserialize)]
struct ApiImage {
    url: String,
    width: Option<u32>,
}

/// The smallest image that is at least 300 px (enough for the display, saves bandwidth); otherwise the largest.
fn pick_image(images: &[ApiImage]) -> Option<String> {
    images
        .iter()
        .filter(|i| i.width.unwrap_or(0) >= 300)
        .min_by_key(|i| i.width)
        .or_else(|| images.iter().max_by_key(|i| i.width.unwrap_or(0)))
        .map(|i| i.url.clone())
}

fn into_track(item: ApiItem, kind: Option<&str>) -> Track {
    let artist = if !item.artists.is_empty() {
        item.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
    } else if let Some(show) = &item.show {
        show.publisher.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| show.name.clone())
    } else if kind == Some("ad") {
        "Advertisement".into()
    } else {
        String::new()
    };
    let cover_url = item
        .album
        .as_ref()
        .and_then(|a| pick_image(&a.images))
        .or_else(|| pick_image(&item.images))
        .or_else(|| item.show.as_ref().and_then(|s| pick_image(&s.images)));
    Track {
        id: item.id.or(item.uri).unwrap_or_else(|| item.name.clone()),
        title: item.name,
        artist,
        duration_ms: item.duration_ms.unwrap_or(0),
        cover_url,
    }
}

fn fetch_playing(agent: &ureq::Agent, token: &str) -> Result<Poll, Failure> {
    let mut resp = agent
        .get(PLAYING_URL)
        .query("additional_types", "episode")
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|e| Failure::Temporary(format!("Spotify is unreachable: {e}")))?;
    let fetched_at = Instant::now();
    match resp.status().as_u16() {
        204 => Ok(Poll::Nothing),
        200 => {
            let parsed: ApiResponse = resp
                .body_mut()
                .read_json()
                .map_err(|e| Failure::Temporary(format!("Unexpected Spotify response: {e}")))?;
            let Some(item) = parsed.item else { return Ok(Poll::Nothing) };
            let kind = parsed.currently_playing_type;
            Ok(Poll::Playing(Playback {
                track: into_track(item, kind.as_deref()),
                progress_ms: parsed.progress_ms.unwrap_or(0),
                is_playing: parsed.is_playing.unwrap_or(false),
                fetched_at,
            }))
        }
        401 => Err(Failure::NeedLogin("401".into())),
        429 => {
            let wait = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(5);
            Ok(Poll::RateLimited(Duration::from_secs(wait.clamp(1, 120))))
        }
        403 => Err(Failure::NeedLogin(
            "Spotify refused access (403) – add your account in the app dashboard".into(),
        )),
        s => Err(Failure::Temporary(format!("Spotify returned HTTP {s}"))),
    }
}

/// What is playing now; refreshes the token when needed.
pub fn poll(http: &ureq::Agent, auth: &mut Auth) -> Result<Poll, Failure> {
    let token = auth.access_token()?;
    match fetch_playing(http, &token) {
        // Token revoked by Spotify before it expired – one refresh attempt.
        Err(Failure::NeedLogin(m)) if m == "401" => fetch_playing(http, &auth.refresh()?),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_callback_url() {
        let (code, state) = parse_callback("http://127.0.0.1:8888/callback?code=AQD%2Fx&state=abc\n").unwrap();
        assert_eq!(code, "AQD/x");
        assert_eq!(state.as_deref(), Some("abc"));
        assert!(parse_callback("http://127.0.0.1:8888/callback?error=access_denied").is_err());
    }

    #[test]
    fn url_roundtrip() {
        let s = "a b/č?&=";
        assert_eq!(url_decode(&url_encode(s)), s);
    }

    #[test]
    fn picks_reasonable_cover() {
        let imgs = vec![
            ApiImage { url: "big".into(), width: Some(640) },
            ApiImage { url: "mid".into(), width: Some(300) },
            ApiImage { url: "small".into(), width: Some(64) },
        ];
        assert_eq!(pick_image(&imgs).as_deref(), Some("mid"));
    }
}
