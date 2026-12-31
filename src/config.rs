//! Settings stored as JSON in the user's config directory.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

pub const REDIRECT_URI: &str = "http://127.0.0.1:8888/callback";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageKind {
    Clock,
    #[serde(alias = "spotify")]
    Music,
    Pc,
    Claude,
    /// The device plays its stored pictures and videos.
    Media,
}

impl PageKind {
    pub const ALL: [PageKind; 5] =
        [PageKind::Clock, PageKind::Music, PageKind::Pc, PageKind::Claude, PageKind::Media];

    pub fn name(self) -> &'static str {
        match self {
            PageKind::Clock => "Clock",
            PageKind::Music => "Music",
            PageKind::Pc => "PC",
            PageKind::Claude => "Claude",
            PageKind::Media => "Media",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MusicSource {
    Spotify,
    Jellyfin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockFace {
    Dial,
    Analog,
    Big,
    Rings,
    Minimal,
}

impl ClockFace {
    pub const ALL: [ClockFace; 5] =
        [ClockFace::Dial, ClockFace::Analog, ClockFace::Big, ClockFace::Rings, ClockFace::Minimal];

    pub fn name(self) -> &'static str {
        match self {
            ClockFace::Dial => "Seconds",
            ClockFace::Analog => "Analog",
            ClockFace::Big => "Big digits",
            ClockFace::Rings => "Rings",
            ClockFace::Minimal => "Minimal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PcFace {
    Arcs,
    Rings,
    Bars,
    Minimal,
}

impl PcFace {
    pub const ALL: [PcFace; 4] = [PcFace::Arcs, PcFace::Rings, PcFace::Bars, PcFace::Minimal];

    pub fn name(self) -> &'static str {
        match self {
            PcFace::Arcs => "Arcs",
            PcFace::Rings => "Rings",
            PcFace::Bars => "Bars",
            PcFace::Minimal => "Minimal",
        }
    }
}

/// Ready-made highlight colours of the clock; any other can be picked too.
pub const CLOCK_COLORS: [(&str, [u8; 3]); 7] = [
    ("Orange", [255, 165, 62]),
    ("Red", [255, 90, 95]),
    ("Pink", [255, 110, 180]),
    ("Violet", [167, 139, 250]),
    ("Blue", [70, 160, 255]),
    ("Teal", [64, 214, 190]),
    ("Green", [130, 220, 100]),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageSetting {
    pub kind: PageKind,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub brightness: u8,
    /// Clockwise: 0, 90, 180, 270.
    pub rotation: u16,
    pub jpeg_quality: u8,
    pub fps: f32,
    pub pages: Vec<PageSetting>,
    /// Page shown after start.
    pub default_page: PageKind,
    pub clock_face: ClockFace,
    /// Highlight colour of the clock faces.
    pub clock_color: [u8; 3],
    pub pc_face: PcFace,
    pub clock_12h: bool,
    pub fahrenheit: bool,
    /// Hours between internet speed measurements; 0 = never.
    pub speed_every_hours: u32,
    pub dim_at_night: bool,
    /// Night starts and ends at these full hours.
    pub night_from: u8,
    pub night_to: u8,
    pub dim_on_lock: bool,
    /// Brightness while dimmed; 0 = screen off.
    pub dim_brightness: u8,
    pub hotkey_prev: String,
    pub hotkey_next: String,
    /// Jump to the music page when music starts.
    #[serde(alias = "auto_spotify")]
    pub auto_music: bool,
    /// Seconds of silence after which the display returns to the previous page.
    pub return_after_secs: u64,
    pub music_source: MusicSource,
    pub spotify_client_id: String,
    /// Only for the login form; the token lives in its own file.
    pub jellyfin_url: String,
    pub jellyfin_user: String,
    /// City for temperature and humidity on the clock; empty = no weather.
    pub weather_city: String,
    /// Name of the file this app stored in the display (the device does not report it).
    pub media_name: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            brightness: 80,
            rotation: 0,
            jpeg_quality: 88,
            fps: 4.0,
            pages: PageKind::ALL.map(|kind| PageSetting { kind, enabled: true }).to_vec(),
            default_page: PageKind::Clock,
            clock_face: ClockFace::Dial,
            clock_color: CLOCK_COLORS[0].1,
            pc_face: PcFace::Arcs,
            clock_12h: false,
            fahrenheit: false,
            speed_every_hours: 24,
            dim_at_night: false,
            night_from: 22,
            night_to: 7,
            dim_on_lock: false,
            dim_brightness: 0,
            hotkey_prev: "Ctrl+Alt+ArrowLeft".into(),
            hotkey_next: "Ctrl+Alt+ArrowRight".into(),
            auto_music: true,
            return_after_secs: 30,
            music_source: MusicSource::Spotify,
            spotify_client_id: String::new(),
            jellyfin_url: String::new(),
            jellyfin_user: String::new(),
            weather_city: String::new(),
            media_name: String::new(),
        }
    }
}

impl Settings {
    /// Fixes values a hand-edited file may get wrong.
    fn sanitized(mut self) -> Self {
        self.brightness = self.brightness.min(100);
        self.dim_brightness = self.dim_brightness.min(100);
        self.night_from = self.night_from.min(23);
        self.night_to = self.night_to.min(23);
        self.rotation = self.rotation / 90 % 4 * 90;
        self.jpeg_quality = self.jpeg_quality.clamp(30, 100);
        self.fps = if self.fps.is_finite() { self.fps.clamp(1.0, 20.0) } else { 4.0 };
        let mut seen = Vec::new();
        self.pages.retain(|p| !seen.contains(&p.kind) && {
            seen.push(p.kind);
            true
        });
        for kind in PageKind::ALL {
            if !seen.contains(&kind) {
                self.pages.push(PageSetting { kind, enabled: true });
            }
        }
        if !self.pages.iter().any(|p| p.enabled) {
            self.pages[0].enabled = true;
        }
        self
    }

    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(config_dir().join("config.json")) else { return Self::default() };
        match serde_json::from_str::<Self>(&text) {
            Ok(s) => s.sanitized(),
            Err(e) => {
                log::warn!("config.json is damaged, using the defaults: {e}");
                Self::default()
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let dir = config_dir();
        fs::create_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
        let tmp = dir.join("config.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, dir.join("config.json"))?;
        Ok(())
    }
}

/// `~/.config/hexctrl` or `%APPDATA%\hexctrl\config`.
pub fn config_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "hexctrl")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Replaces a file holding secrets. On Unix the new file gets the permissions of the old one,
/// or is readable by the owner only; it is never more open than that, not even while written.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().context("no file name")?.to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let _ = fs::remove_file(&tmp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(data)?;
    #[cfg(unix)]
    if let Ok(old) = fs::metadata(path) {
        file.set_permissions(old.permissions())?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn token_path() -> PathBuf {
    config_dir().join("token.json")
}

pub fn jellyfin_path() -> PathBuf {
    config_dir().join("jellyfin.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_values_are_fixed() {
        let s: Settings = serde_json::from_str(r#"{"rotation":450,"pages":[{"kind":"spotify","enabled":false}]}"#).unwrap();
        let s = s.sanitized();
        assert_eq!(s.rotation, 90);
        assert_eq!(s.pages.len(), 5);
        assert!(s.pages.iter().any(|p| p.enabled));
    }

    #[cfg(unix)]
    #[test]
    fn private_files_stay_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("hexctrl-private-{}", std::process::id()));
        let path = dir.join("secret.json");
        let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        write_private(&path, b"1").unwrap();
        assert_eq!(mode(), 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        write_private(&path, b"2").unwrap();
        assert_eq!((mode(), fs::read(&path).unwrap()), (0o640, b"2".to_vec()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_of_the_first_version_still_load() {
        let s: Settings = serde_json::from_str(r#"{"slot_names":["a","","","",""],"brightness":40}"#).unwrap();
        assert_eq!((s.brightness, s.speed_every_hours, s.clock_12h), (40, 24, false));
    }

    #[test]
    fn old_spotify_settings_still_load() {
        let s: Settings = serde_json::from_str(r#"{"auto_spotify":false,"default_page":"spotify"}"#).unwrap();
        assert!(!s.auto_music);
        assert_eq!(s.default_page, PageKind::Music);
        assert_eq!(s.music_source, MusicSource::Spotify);
    }
}
