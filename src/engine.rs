//! The background loop: picks the page, renders it, sends it to the display and publishes it for the window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui;
use tiny_skia::Pixmap;

use crate::config::{PageKind, Settings, config_dir};
use crate::{claude, dim, media, monitor, speedtest, theme};
use crate::display::Lcd;
use crate::pages::Pages;
use crate::render::{self, ClockView, PlayView, Renderer, Scene};
use crate::music::SharedState;
use crate::{jellyfin, spotify};
use crate::system::HotkeyCmd;

/// The one slot of the display the app stores into.
const SLOT: usize = 0;
const DOTS_TIME: Duration = Duration::from_secs(3);
const RECONNECT: Duration = Duration::from_secs(2);
/// How often the connection is checked, and how many times a silent display is greeted again.
const CHECK: Duration = Duration::from_secs(4);
const GREETINGS: u8 = 8;
const TRANSITION: Duration = Duration::from_millis(280);
/// Frame time while something is moving.
const ANIMATION_FRAME: Duration = Duration::from_millis(30);

pub enum Cmd {
    Step(isize),
    /// Jump to a page (the user opened its tab).
    Show(PageKind),
    /// Store a prepared file in the display, replacing what is there.
    Store { ext: &'static str, data: Vec<u8>, name: String },
    Clear,
    /// Settings changed, redraw now.
    Refresh,
    Stop,
}

pub enum MainEvent {
    Show,
    Quit,
}

#[derive(Clone)]
pub struct Status {
    pub connected: bool,
    pub error: Option<String>,
    pub page: PageKind,
    /// Claude Code is not running, so its page is left out.
    pub claude_locked: bool,
}

#[derive(Default)]
pub struct Login {
    pub running: bool,
    pub message: Option<String>,
}

#[derive(Default, Clone)]
pub struct Media {
    /// Filled slots, as reported by the device.
    pub slots: Option<Vec<bool>>,
    /// Running operation and its progress.
    pub busy: Option<(String, f32)>,
    pub message: Option<String>,
}

/// Everything shared between the engine, the window, the tray and the hotkeys.
pub struct Core {
    pub settings: Arc<Mutex<Settings>>,
    pub music: SharedState,
    pub status: Mutex<Status>,
    /// Last rendered frame (not rotated) and its sequence number.
    pub frame: Mutex<(u64, Option<Arc<Pixmap>>)>,
    pub window: Mutex<Option<egui::Context>>,
    pub quitting: AtomicBool,
    pub login: Mutex<Login>,
    pub login_cancel: AtomicBool,
    pub hotkey_error: Mutex<Option<String>>,
    pub media: Mutex<Media>,
    pub engine_tx: Sender<Cmd>,
    pub main_tx: Sender<MainEvent>,
    pub hotkey_tx: Sender<HotkeyCmd>,
}

impl Core {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.engine_tx.send(cmd);
    }

    /// Changes the settings, saves them and redraws.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) {
        {
            let mut s = self.settings.lock().unwrap();
            change(&mut s);
            if let Err(e) = s.save() {
                log::warn!("Cannot save the settings: {e:#}");
            }
        }
        self.send(Cmd::Refresh);
    }

    pub fn show_window(&self) {
        match &*self.window.lock().unwrap() {
            Some(ctx) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
            None => {
                let _ = self.main_tx.send(MainEvent::Show);
            }
        }
    }

    pub fn quit(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        if let Some(ctx) = &*self.window.lock().unwrap() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
        let _ = self.main_tx.send(MainEvent::Quit);
    }

    pub fn update_media(&self, change: impl FnOnce(&mut Media)) {
        change(&mut self.media.lock().unwrap());
        self.repaint();
    }

    pub fn repaint(&self) {
        if let Some(ctx) = &*self.window.lock().unwrap() {
            ctx.request_repaint();
        }
    }

    /// Converts the file in the background, then lets the engine upload it.
    pub fn upload(self: &Arc<Self>, path: std::path::PathBuf) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let rotation = self.settings.lock().unwrap().rotation;
        self.update_media(|m| {
            m.busy = Some((format!("Converting {name}…"), 0.0));
            m.message = None;
        });
        let core = self.clone();
        std::thread::spawn(move || match media::prepare(&path, rotation) {
            Ok((ext, data)) => core.send(Cmd::Store { ext, data, name }),
            Err(e) => core.update_media(|m| {
                m.busy = None;
                m.message = Some(format!("{e:#}"));
            }),
        });
    }

    pub fn start_login(self: &Arc<Self>) {
        let client_id = self.settings.lock().unwrap().spotify_client_id.trim().to_string();
        if client_id.is_empty() {
            return;
        }
        self.login_in_background("Confirm the login in your browser…", move |cancel| spotify::login(&client_id, cancel));
    }

    pub fn start_jellyfin_login(self: &Arc<Self>, password: String) {
        let (url, user) = {
            let s = self.settings.lock().unwrap();
            (s.jellyfin_url.clone(), s.jellyfin_user.clone())
        };
        self.login_in_background("Signing in…", move |_| jellyfin::login(&url, &user, &password));
    }

    fn login_in_background(
        self: &Arc<Self>,
        waiting: &str,
        login: impl FnOnce(&AtomicBool) -> Result<()> + Send + 'static,
    ) {
        {
            let mut l = self.login.lock().unwrap();
            if l.running {
                return;
            }
            *l = Login { running: true, message: Some(waiting.into()) };
        }
        self.login_cancel.store(false, Ordering::SeqCst);
        let core = self.clone();
        std::thread::spawn(move || {
            let message = match login(&core.login_cancel) {
                Ok(()) => "Signed in".to_string(),
                Err(e) => format!("{e:#}"),
            };
            *core.login.lock().unwrap() = Login { running: false, message: Some(message) };
            core.music.lock().unwrap().wake();
            if let Some(ctx) = &*core.window.lock().unwrap() {
                ctx.request_repaint();
            }
        });
    }
}

pub fn run(core: Arc<Core>, rx: Receiver<Cmd>) -> Result<()> {
    let renderer = Renderer::new()?;
    let weather = crate::weather::spawn(core.settings.clone());
    let monitor = monitor::spawn(core.settings.clone());
    let speed = speedtest::spawn(core.settings.clone());
    let locked = dim::watch_lock(core.settings.clone());
    // Streaming is off, the device plays its stored media.
    let mut standby = false;
    // Local copy of the stored picture; `None` = look it up again.
    let mut thumbnail: Option<Option<Pixmap>> = None;
    // The last frame and its page, to animate from when the page changes.
    let mut shown: Option<(PageKind, Pixmap)> = None;
    let mut transition: Option<(Pixmap, Instant)> = None;
    let mut direction = 1.0;
    let mut pages = {
        let s = core.settings.lock().unwrap();
        Pages::new(&s.pages, s.default_page)
    };
    let mut lcd: Option<Lcd> = None;
    let mut brightness = None;
    let mut next_connect = Instant::now();
    let mut checked = Instant::now();
    let mut greetings = GREETINGS;
    let mut last_error = String::new();

    loop {
        let started = Instant::now();
        let settings = core.settings.lock().unwrap().clone();
        let mut monitor = monitor.lock().unwrap().clone();
        monitor.pc.speed = *speed.lock().unwrap();
        if settings.fahrenheit {
            let convert = |t: Option<f32>| t.map(|c| c * 9.0 / 5.0 + 32.0);
            monitor.pc.cpu_temp = convert(monitor.pc.cpu_temp);
            monitor.pc.gpu_temp = convert(monitor.pc.gpu_temp);
        }
        let hour = chrono::Timelike::hour(&chrono::Local::now()) as u8;
        let dimmed = settings.dim_at_night && dim::is_night(hour, settings.night_from, settings.night_to)
            || settings.dim_on_lock && locked.load(Ordering::Relaxed);
        let level = if dimmed { settings.brightness.min(settings.dim_brightness) } else { settings.brightness };
        // Switched off: a black frame is sent, in case the panel still glows at zero brightness.
        let off = dimmed && level == 0;
        let claude_locked = monitor.claude_running == Some(false);
        pages.configure(&settings.pages, claude_locked.then_some(PageKind::Claude));
        // Reading Claude's settings is only needed while its page waits for data.
        let linked = pages.current() != PageKind::Claude || monitor.claude.is_some() || claude::is_linked();
        // Unknown slots count as filled: the device knows better than we do.
        let slots = core.media.lock().unwrap().slots.clone();
        let has_media = slots.as_ref().is_none_or(|s| s.contains(&true));
        // A picture with a local copy can be streamed like any page. Handing the screen to the
        // device instead makes it blink, so that is left for videos and files stored by others.
        let ours_only = slots.is_some_and(|s| s.iter().enumerate().all(|(i, filled)| *filled == (i == SLOT)));
        let picture = (pages.current() == PageKind::Media && ours_only)
            .then(|| thumbnail.get_or_insert_with(load_thumbnail).as_ref())
            .flatten();
        let showing_stored = !off && pages.current() == PageKind::Media && has_media && picture.is_none();
        let pixmap = {
            let state = core.music.lock().unwrap();
            let playing = state
                .playback
                .as_ref()
                // Data that stopped updating (network down) does not count as playing.
                .is_some_and(|p| p.is_playing && p.fetched_at.elapsed() < Duration::from_secs(60));
            let return_after = Duration::from_secs(settings.return_after_secs);
            pages.playback(playing, settings.auto_music, return_after, started);

            let dots = pages
                .switched_at
                .filter(|t| !showing_stored && t.elapsed() < DOTS_TIME && pages.position().1 > 1)
                .map(|_| pages.position());
            let weather = weather.lock().unwrap().clone();
            let scene = match (pages.current(), &state.playback, &state.theme) {
                (PageKind::Clock, ..) => {
                    Scene::Clock(ClockView {
                        now: chrono::Local::now().naive_local(),
                        weather: weather.as_deref(),
                        face: settings.clock_face,
                        color: settings.clock_color,
                        twelve_hour: settings.clock_12h,
                    })
                }
                (PageKind::Music, Some(p), Some(theme)) => Scene::Playing(PlayView {
                    title: &p.track.title,
                    artist: &p.track.artist,
                    progress_ms: p.progress_now(),
                    duration_ms: p.track.duration_ms,
                    is_playing: p.is_playing,
                    theme,
                }),
                (PageKind::Music, ..) => Scene::Idle { message: state.message.as_deref() },
                (PageKind::Pc, ..) => Scene::Pc(&monitor.pc, settings.pc_face),
                (PageKind::Claude, ..) => {
                    Scene::Claude { usage: monitor.claude.as_ref(), linked, twelve_hour: settings.clock_12h }
                }
                (PageKind::Media, ..) if has_media => Scene::Stored(picture),
                (PageKind::Media, ..) => Scene::NoMedia,
            };
            renderer.render(&scene, dots)
        };

        let page = pages.current();
        match &shown {
            // The device draws stored videos itself, there is nothing to animate into.
            _ if showing_stored => transition = None,
            Some((old, frame)) if *old != page => transition = Some((frame.clone(), Instant::now())),
            _ => {}
        }
        transition = transition.filter(|(_, since)| since.elapsed() < TRANSITION);
        let pixmap = match &transition {
            Some((from, since)) => {
                render::transition(from, &pixmap, since.elapsed().as_secs_f32() / TRANSITION.as_secs_f32(), direction)
            }
            None => pixmap,
        };
        shown = Some((page, pixmap.clone()));
        let pixmap = if off { render::blank() } else { pixmap };
        let popping = page == PageKind::Pc && monitor.pc.speed.is_some_and(|s| s.at.elapsed() < render::POP);
        let animating = !off && (transition.is_some() || popping);

        {
            let mut frame = core.frame.lock().unwrap();
            if frame.1.as_ref().is_none_or(|old| old.data() != pixmap.data()) {
                *frame = (frame.0 + 1, Some(Arc::new(pixmap.clone())));
                if let Some(ctx) = &*core.window.lock().unwrap() {
                    ctx.request_repaint();
                }
            }
        }

        if let Some(l) = &mut lcd
            && checked.elapsed() >= CHECK
        {
            checked = Instant::now();
            if core.media.lock().unwrap().slots.is_none() {
                // Freshly plugged in, the display is still booting and drops the greeting
                // without any error. Open it again until it answers.
                if greetings > 0 {
                    greetings -= 1;
                    lcd = None;
                    next_connect = Instant::now();
                }
            } else if standby && let Err(e) = l.slots() {
                // Nothing is sent while the device plays on its own, so ask to notice unplugging.
                report(&core, &mut last_error, format!("{e:#}"));
                lcd = None;
                next_connect = Instant::now() + RECONNECT;
            }
        }

        if lcd.is_none() && Instant::now() >= next_connect {
            next_connect = Instant::now() + RECONNECT;
            match Lcd::open() {
                Ok(l) => {
                    log::info!("Display connected");
                    lcd = Some(l);
                    brightness = None;
                    last_error.clear();
                    standby = false;
                    checked = Instant::now();
                    refresh_slots(&core, lcd.as_mut());
                }
                Err(e) => {
                    greetings = GREETINGS;
                    report(&core, &mut last_error, format!("{e:#}"));
                }
            }
        }
        if let Some(l) = &mut lcd {
            // The display needs a steady stream, so unchanged frames are sent too.
            let sent = (|| -> Result<()> {
                if brightness != Some(level) {
                    l.set_brightness(level)?;
                    brightness = Some(level);
                }
                // The media page hands the screen to the device at once.
                if showing_stored {
                    if !standby {
                        l.standby()?;
                        standby = true;
                    }
                    return Ok(());
                }
                standby = false;
                l.send_jpeg(&render::encode_jpeg(&pixmap, settings.rotation, settings.jpeg_quality)?)
            })();
            if let Err(e) = sent {
                report(&core, &mut last_error, format!("{e:#}"));
                greetings = GREETINGS;
                lcd = None;
                next_connect = Instant::now() + RECONNECT;
            }
        }
        {
            let mut status = core.status.lock().unwrap();
            let connected = lcd.is_some();
            let error = (!connected).then(|| last_error.clone()).filter(|e| !e.is_empty());
            let changed = status.connected != connected || status.error != error || status.page != pages.current()
                || status.claude_locked != claude_locked;
            *status = Status { connected, error, page: pages.current(), claude_locked };
            if changed && let Some(ctx) = &*core.window.lock().unwrap() {
                ctx.request_repaint();
            }
        }

        let frame_time = if animating { ANIMATION_FRAME } else { Duration::from_secs_f32(1.0 / settings.fps) };
        let mut wait = frame_time.saturating_sub(started.elapsed());
        loop {
            match rx.recv_timeout(wait) {
                Ok(Cmd::Step(d)) => {
                    direction = d.signum() as f32;
                    pages.step(d, Instant::now());
                }
                Ok(Cmd::Show(page)) => {
                    direction = 1.0;
                    pages.show(page, Instant::now());
                }
                Ok(Cmd::Refresh) => {}
                Ok(Cmd::Store { ext, data, name }) => {
                    let rotation = core.settings.lock().unwrap().rotation;
                    let done = match &mut lcd {
                        None => Err(anyhow::anyhow!("The display is not connected")),
                        Some(l) => {
                            let label = format!("Uploading {name}…");
                            // Anything else stored would take turns with the new file.
                            clear_filled(&core, l, Some(SLOT)).and_then(|()| {
                                l.store(SLOT, ext, &data, &mut |p| core.update_media(|m| m.busy = Some((label.clone(), p))))
                            })
                        }
                    };
                    if done.is_ok() {
                        save_thumbnail((ext == "jpg").then_some(data.as_slice()), rotation);
                    }
                    finish_media(&core, &mut lcd, done.map(|()| name));
                    thumbnail = None;
                    standby = false;
                }
                Ok(Cmd::Clear) => {
                    let done = match &mut lcd {
                        None => Err(anyhow::anyhow!("The display is not connected")),
                        Some(l) => clear_filled(&core, l, None),
                    };
                    if done.is_ok() {
                        save_thumbnail(None, 0);
                    }
                    finish_media(&core, &mut lcd, done.map(|()| String::new()));
                    thumbnail = None;
                    standby = false;
                }
                Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => break,
            }
            wait = Duration::ZERO;
        }
    }
}

fn thumbnail_path() -> std::path::PathBuf {
    config_dir().join(format!("slot-{SLOT}.jpg"))
}

/// Keeps a copy of an uploaded picture (the device cannot be asked for it); `None` removes it.
fn save_thumbnail(jpeg: Option<&[u8]>, rotation: u16) {
    let path = thumbnail_path();
    let result = match jpeg {
        Some(data) => image::load_from_memory(data).and_then(|img| {
            // The upload is already rotated for the mounting; the preview is not.
            let upright = match rotation {
                90 => img.rotate270(),
                180 => img.rotate180(),
                270 => img.rotate90(),
                _ => img,
            };
            upright.save(&path)
        }),
        None => {
            let _ = std::fs::remove_file(&path);
            Ok(())
        }
    };
    if let Err(e) = result {
        log::warn!("Preview of the stored picture: {e}");
    }
}

fn load_thumbnail() -> Option<Pixmap> {
    let img = image::open(thumbnail_path()).ok()?;
    Some(theme::to_pixmap(&img.to_rgba8()))
}

fn refresh_slots(core: &Core, lcd: Option<&mut Lcd>) {
    let slots = lcd.and_then(|l| l.slots().map_err(|e| log::warn!("{e:#}")).ok());
    core.update_media(|m| m.slots = slots);
}

/// Empties every filled slot of the display except `keep`.
fn clear_filled(core: &Core, lcd: &mut Lcd, keep: Option<usize>) -> Result<()> {
    let slots = core.media.lock().unwrap().slots.clone().unwrap_or_default();
    for (slot, filled) in slots.into_iter().enumerate() {
        if filled && Some(slot) != keep {
            lcd.clear_slot(slot)?;
        }
    }
    Ok(())
}

/// `name` = what is stored now (empty after deleting).
fn finish_media(core: &Core, lcd: &mut Option<Lcd>, result: Result<String>) {
    let message = match result {
        Ok(name) => {
            let done = if name.is_empty() { "Deleted" } else { "Uploaded" };
            core.update_settings(|s| s.media_name = name);
            done.to_string()
        }
        Err(e) => format!("{e:#}"),
    };
    refresh_slots(core, lcd.as_mut());
    core.update_media(|m| {
        m.busy = None;
        m.message = Some(message);
    });
}

fn report(core: &Core, last: &mut String, msg: String) {
    if *last != msg {
        log::warn!("{msg}");
        *last = msg;
    }
    if let Some(ctx) = &*core.window.lock().unwrap() {
        ctx.request_repaint();
    }
}
