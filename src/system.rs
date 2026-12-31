//! Global hotkeys and the tray icon, on their own thread (Windows needs a message loop there).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap, Point, SpreadMode,
    Stroke, Transform,
};

use crate::engine::{Cmd, Core};

pub enum HotkeyCmd {
    /// (Re)register from the settings.
    Apply,
    /// Release the keys while the window is recording a new combination.
    Suspend,
}

/// App icon: a gradient hexagon (the pump head) with a control dial in it.
pub fn icon(size: u32) -> Pixmap {
    let mut pm = Pixmap::new(size, size).expect("size > 0");
    let s = size as f32;
    let c = s / 2.0;

    // Flat-topped hexagon; a thick round-joined outline in the same paint softens the corners.
    let (w, h) = (c * 0.91, c * 0.82);
    let mut hex = PathBuilder::new();
    hex.move_to(c - w * 0.52, c - h);
    for (x, y) in [(0.52, -1.0), (1.0, 0.0), (0.52, 1.0), (-0.52, 1.0), (-1.0, 0.0)] {
        hex.line_to(c + w * x, c + h * y);
    }
    hex.close();
    let hex = hex.finish().expect("hexagon");
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.shader = LinearGradient::new(
        Point::from_xy(s * 0.2, s * 0.1),
        Point::from_xy(s * 0.8, s * 0.9),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(56, 217, 255, 255)),
            GradientStop::new(1.0, Color::from_rgba8(167, 123, 250, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .expect("gradient");
    let soft = Stroke { width: s * 0.09, line_join: LineJoin::Round, ..Stroke::default() };
    pm.fill_path(&hex, &paint, FillRule::Winding, Transform::identity(), None);
    pm.stroke_path(&hex, &paint, &soft, Transform::identity(), None);

    // Dial: three quarters of a ring, open at the bottom, and a pointer from the middle.
    paint.set_color(Color::from_rgba8(14, 14, 24, 255));
    let at = |degrees: f32, radius: f32| {
        let a = (degrees - 90.0).to_radians();
        (c + radius * a.cos(), c + radius * a.sin())
    };
    let mut arc = PathBuilder::new();
    for i in 0..=54 {
        let (x, y) = at(225.0 + i as f32 * 5.0, s * 0.255);
        if i == 0 { arc.move_to(x, y) } else { arc.line_to(x, y) }
    }
    let mut pointer = PathBuilder::new();
    pointer.move_to(c, c);
    let (x, y) = at(45.0, s * 0.13);
    pointer.line_to(x, y);
    let mut ring = Stroke { width: s * 0.10, line_cap: LineCap::Round, ..Stroke::default() };
    pm.stroke_path(&arc.finish().expect("arc"), &paint, &ring, Transform::identity(), None);
    ring.width = s * 0.09;
    pm.stroke_path(&pointer.finish().expect("pointer"), &paint, &ring, Transform::identity(), None);
    let hub = PathBuilder::from_circle(c, c, s * 0.075).expect("circle");
    pm.fill_path(&hub, &paint, FillRule::Winding, Transform::identity(), None);
    pm
}

struct Hotkeys {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<(HotKey, isize)>,
}

impl Hotkeys {
    fn clear(&mut self) {
        if let Some(m) = &self.manager {
            for (key, _) in self.registered.drain(..) {
                let _ = m.unregister(key);
            }
        }
    }

    fn apply(&mut self, core: &Core) {
        self.clear();
        let (prev, next) = {
            let s = core.settings.lock().unwrap();
            (s.hotkey_prev.clone(), s.hotkey_next.clone())
        };
        let mut errors = Vec::new();
        for (text, delta) in [(prev, -1), (next, 1)] {
            let result = match &self.manager {
                None => Err("global shortcuts are not available here".to_string()),
                Some(m) => text
                    .parse::<HotKey>()
                    .map_err(|e| e.to_string())
                    .and_then(|key| m.register(key).map(|()| key).map_err(|e| e.to_string())),
            };
            match result {
                Ok(key) => self.registered.push((key, delta)),
                Err(e) => errors.push(format!("{text}: {e}")),
            }
        }
        if !errors.is_empty() {
            log::warn!("Shortcuts: {}", errors.join("; "));
        }
        *core.hotkey_error.lock().unwrap() = (!errors.is_empty()).then(|| errors.join("; "));
    }
}

pub fn run(core: Arc<Core>, rx: Receiver<HotkeyCmd>) {
    let manager = GlobalHotKeyManager::new().map_err(|e| log::warn!("Global shortcuts: {e}")).ok();
    let mut hotkeys = Hotkeys { manager, registered: Vec::new() };
    hotkeys.apply(&core);
    let tray = tray::Tray::new(core.clone());

    loop {
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(HotkeyCmd::Apply) => hotkeys.apply(&core),
            Ok(HotkeyCmd::Suspend) => hotkeys.clear(),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        tray.poll(&core);
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state == HotKeyState::Pressed
                && let Some((_, delta)) = hotkeys.registered.iter().find(|(k, _)| k.id() == event.id)
            {
                core.send(Cmd::Step(*delta));
            }
        }
    }
}

#[cfg(unix)]
mod tray {
    use std::sync::Arc;

    use ksni::blocking::TrayMethods as _;
    use ksni::menu::StandardItem;

    use crate::engine::{Cmd, Core};

    struct Menu(Arc<Core>);

    impl ksni::Tray for Menu {
        fn id(&self) -> String {
            "hexctrl".into()
        }
        fn title(&self) -> String {
            "HexCTRL".into()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let pm = super::icon(48);
            // ARGB32 in network byte order, not premultiplied.
            let data = pm
                .pixels()
                .iter()
                .flat_map(|p| {
                    let c = p.demultiply();
                    [c.alpha(), c.red(), c.green(), c.blue()]
                })
                .collect();
            vec![ksni::Icon { width: 48, height: 48, data }]
        }
        fn activate(&mut self, _x: i32, _y: i32) {
            self.0.show_window();
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            let item = |label: &str, run: fn(&Core)| {
                StandardItem { label: label.into(), activate: Box::new(move |m: &mut Self| run(&m.0)), ..Default::default() }
                    .into()
            };
            vec![
                item("Open", |c| c.show_window()),
                item("Previous page", |c| c.send(Cmd::Step(-1))),
                item("Next page", |c| c.send(Cmd::Step(1))),
                ksni::MenuItem::Separator,
                item("Quit", |c| c.quit()),
            ]
        }
    }

    pub struct Tray(#[allow(dead_code)] Option<ksni::blocking::Handle<Menu>>);

    impl Tray {
        pub fn new(core: Arc<Core>) -> Self {
            // The panel may not be up yet at login, so do not give up if there is no watcher.
            Self(Menu(core).assume_sni_available(true).spawn().map_err(|e| log::warn!("Tray: {e}")).ok())
        }
        pub fn poll(&self, _core: &Core) {}
    }
}

#[cfg(windows)]
mod tray {
    use std::sync::Arc;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};

    use crate::engine::{Cmd, Core};

    pub struct Tray(#[allow(dead_code)] Option<TrayIcon>);

    fn build() -> anyhow::Result<TrayIcon> {
        let menu = Menu::new();
        menu.append(&MenuItem::with_id("open", "Open", true, None))?;
        menu.append(&MenuItem::with_id("prev", "Previous page", true, None))?;
        menu.append(&MenuItem::with_id("next", "Next page", true, None))?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&MenuItem::with_id("quit", "Quit", true, None))?;
        let icon = Icon::from_rgba(super::icon(32).pixels().iter().flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        }).collect(), 32, 32)?;
        Ok(TrayIconBuilder::new()
            .with_tooltip("HexCTRL")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?)
    }

    impl Tray {
        pub fn new(_core: Arc<Core>) -> Self {
            Self(build().map_err(|e| log::warn!("Tray: {e:#}")).ok())
        }

        /// Pumps window messages (needed by the tray and the hotkeys) and handles menu clicks.
        pub fn poll(&self, core: &Core) {
            // SAFETY: plain message loop on the thread that created the tray and hotkey windows.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            while let Ok(e) = MenuEvent::receiver().try_recv() {
                match e.id.0.as_str() {
                    "open" => core.show_window(),
                    "prev" => core.send(Cmd::Step(-1)),
                    "next" => core.send(Cmd::Step(1)),
                    "quit" => core.quit(),
                    _ => {}
                }
            }
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                if matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                    core.show_window();
                }
            }
        }
    }
}
