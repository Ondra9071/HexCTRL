// No console window on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod claude;
mod config;
mod dim;
mod display;
mod engine;
mod jellyfin;
mod media;
mod monitor;
mod music;
mod pages;
mod render;
mod speedtest;
mod spotify;
mod system;
mod theme;
mod ui;
mod weather;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};

use engine::{Cmd, Core, MainEvent, Status};

const USAGE: &str = "\
HexCTRL – clock, music and PC stats on the Cooler Master round display (2516:0222)

  hexctrl              open the app
  hexctrl --hidden     start in the background (tray) only
  hexctrl next | prev  switch the page of the running app (for your own shortcuts)
  hexctrl preview [cover] [folder]
                       draw sample screens as PNG";

/// Local port for "only one instance" and the next/prev commands.
const IPC_ADDR: &str = "127.0.0.1:47222";
const IPC_HELLO: &str = "hexctrl";

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,hexctrl=info")).init();
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "" | "--hidden" => run(arg == "--hidden"),
        "next" | "prev" => {
            if !ipc_send(&arg) {
                bail!("The app is not running");
            }
            Ok(())
        }
        "icon" => {
            let out = std::env::args().nth(2).unwrap_or_else(|| "hexctrl.png".into());
            system::icon(256).save_png(out)?;
            Ok(())
        }
        // Run by Claude Code, see claude.rs.
        claude::ARG => claude::statusline(),
        "preview" => preview(std::env::args().nth(2), std::env::args().nth(3)),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("Unknown command {other:?}\n\n{USAGE}"),
    }
}

/// Sample frames as PNG: check the look without a display or an account.
fn preview(cover: Option<String>, dir: Option<String>) -> Result<()> {
    use config::{ClockFace, PcFace};
    use render::{ClockView, PlayView, Renderer, Scene};
    let img = match &cover {
        Some(path) => Some(image::open(path)?.to_rgba8()),
        None => None,
    };
    let theme = theme::Theme::build(cover.unwrap_or_default(), img.as_ref());
    let renderer = Renderer::new()?;
    let dir = std::path::PathBuf::from(dir.unwrap_or_else(|| ".".into()));
    // A time that shows the hands apart.
    let now = chrono::Local::now().date_naive().and_hms_opt(10, 9, 36).expect("time");
    let pc = monitor::PcStats {
        cpu: 23.0,
        cpu_temp: Some(54.0),
        gpu: Some(7.0),
        gpu_temp: Some(48.0),
        ram_used: 13 << 30,
        ram_total: 32 << 30,
        speed: Some(speedtest::Speed { down: 548.0, up: 361.0, at: std::time::Instant::now() - render::POP }),
    };
    let later = chrono::Utc::now().timestamp() as u64 + 3600;
    let usage = claude::Usage {
        model: "Opus".into(),
        five_hour: Some(claude::Limit { used_percentage: 37.0, resets_at: later }),
        seven_day: Some(claude::Limit { used_percentage: 16.0, resets_at: later + 200_000 }),
    };
    let playing = |is_playing| {
        Scene::Playing(PlayView {
            title: "Northern Lights",
            artist: "Sample Artist, Another One",
            progress_ms: 127_000,
            duration_ms: 155_000,
            is_playing,
            theme: &theme,
        })
    };
    let color = config::CLOCK_COLORS[0].1;
    let clock = |face| {
        Scene::Clock(ClockView { now, weather: Some("22.4 °C · 61 %"), face, color, twelve_hour: false })
    };
    for (name, scene, dots) in [
        ("clock", clock(ClockFace::Dial), Some((0, 5))),
        ("clock-analog", clock(ClockFace::Analog), None),
        ("clock-big", clock(ClockFace::Big), None),
        ("clock-rings", clock(ClockFace::Rings), None),
        ("clock-minimal", clock(ClockFace::Minimal), None),
        ("music", playing(true), Some((1, 2))),
        ("paused", playing(false), None),
        ("pc", Scene::Pc(&pc, PcFace::Arcs), None),
        ("pc-rings", Scene::Pc(&pc, PcFace::Rings), None),
        ("pc-bars", Scene::Pc(&pc, PcFace::Bars), None),
        ("pc-minimal", Scene::Pc(&pc, PcFace::Minimal), None),
        ("claude", Scene::Claude { usage: Some(&usage), linked: true, twelve_hour: false }, None),
        ("media-empty", Scene::NoMedia, None),
        ("idle", Scene::Idle { message: Some("Sign in to Spotify in the app") }, None),
    ] {
        let path = dir.join(format!("{name}.png"));
        std::fs::write(&path, render::encode_png(&renderer.render(&scene, dots))?)?;
        println!("{}", path.display());
    }
    Ok(())
}

/// Sends a command to a running instance; `false` if there is none.
fn ipc_send(command: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect(IPC_ADDR) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut reply = String::new();
    writeln!(stream, "{command}").is_ok()
        && BufReader::new(stream).read_line(&mut reply).is_ok()
        && reply.trim() == IPC_HELLO
}

fn ipc_serve(listener: TcpListener, core: Arc<Core>) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let mut line = String::new();
        if BufReader::new((&stream).take(64)).read_line(&mut line).is_err() {
            continue;
        }
        match line.trim() {
            "next" => core.send(Cmd::Step(1)),
            "prev" => core.send(Cmd::Step(-1)),
            "show" => core.show_window(),
            _ => continue,
        }
        let _ = writeln!(stream, "{IPC_HELLO}");
    }
}

fn run(hidden: bool) -> Result<()> {
    let listener = match TcpListener::bind(IPC_ADDR) {
        Ok(l) => Some(l),
        Err(e) => {
            // Autostart with the app already running: nothing to do. Otherwise bring up its window.
            if hidden || ipc_send("show") {
                return Ok(());
            }
            log::warn!("Cannot open port {IPC_ADDR}, the next/prev commands will not work: {e}");
            None
        }
    };

    let settings = Arc::new(Mutex::new(config::Settings::load()));
    let (engine_tx, engine_rx) = mpsc::channel();
    let (main_tx, main_rx) = mpsc::channel();
    let (hotkey_tx, hotkey_rx) = mpsc::channel();
    let core = Arc::new(Core {
        music: music::spawn_poller(settings.clone())?,
        settings,
        status: Mutex::new(Status { connected: false, error: None, page: config::PageKind::Clock, claude_locked: false }),
        frame: Mutex::new((0, None)),
        window: Mutex::new(None),
        quitting: AtomicBool::new(false),
        login: Mutex::default(),
        login_cancel: AtomicBool::new(false),
        media: Mutex::default(),
        hotkey_error: Mutex::new(None),
        engine_tx,
        main_tx,
        hotkey_tx,
    });

    let engine = {
        let core = core.clone();
        std::thread::Builder::new().name("engine".into()).spawn(move || {
            if let Err(e) = engine::run(core.clone(), engine_rx) {
                log::error!("{e:#}");
                core.quit();
            }
        })?
    };
    {
        let core = core.clone();
        std::thread::Builder::new().name("system".into()).spawn(move || system::run(core, hotkey_rx))?;
    }
    if let Some(listener) = listener {
        let core = core.clone();
        std::thread::spawn(move || ipc_serve(listener, core));
    }

    let mut show = !hidden;
    while !core.quitting.load(Ordering::SeqCst) {
        if show {
            // Returns when the window is closed; the app keeps running in the tray.
            if let Err(e) = ui::open(core.clone()) {
                log::error!("Cannot open the window: {e}");
            }
            *core.window.lock().unwrap() = None;
        }
        if core.quitting.load(Ordering::SeqCst) {
            break;
        }
        show = matches!(main_rx.recv(), Ok(MainEvent::Show));
    }
    core.send(Cmd::Stop);
    let _ = engine.join();
    Ok(())
}
