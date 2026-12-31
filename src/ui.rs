//! The settings window with a live preview of the display.

use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, Key, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2,
};

use crate::config::{CLOCK_COLORS, ClockFace, MusicSource, PageKind, PcFace, Settings, config_dir, jellyfin_path, token_path};
use crate::engine::{Cmd, Core};
use crate::system::HotkeyCmd;
use crate::{autostart, claude, media, render};

const BG: Color32 = Color32::from_rgb(10, 10, 10);
const CARD: Color32 = Color32::from_rgb(38, 38, 38);
const LINE: Color32 = Color32::from_rgb(36, 36, 36);
const MUTED: Color32 = Color32::from_rgb(150, 150, 150);
const GREEN: Color32 = Color32::from_rgb(74, 200, 100);
const ORANGE: Color32 = Color32::from_rgb(235, 140, 60);

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Display,
    Pages,
    /// Settings of one page of the display.
    Page(PageKind),
}

struct Window {
    core: Arc<Core>,
    tab: Tab,
    preview: Option<egui::TextureHandle>,
    preview_version: u64,
    /// Which hotkey is being recorded: -1 previous, 1 next.
    recording: Option<i8>,
    autostart: bool,
    claude_linked: bool,
    /// Media operation waiting for a second click: `true` = delete.
    confirm: Option<bool>,
    note: Option<String>,
    /// Typed Jellyfin password; never saved.
    password: String,
}

pub fn open(core: Arc<Core>) -> eframe::Result {
    let icon = crate::system::icon(64);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("HexCTRL")
            .with_app_id("hexctrl")
            .with_icon(egui::IconData {
                rgba: icon.pixels().iter().flat_map(|p| {
                    let c = p.demultiply();
                    [c.red(), c.green(), c.blue(), c.alpha()]
                }).collect(),
                width: 64,
                height: 64,
            })
            .with_inner_size([928.0, 678.0])
            .with_min_inner_size([820.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native(
        "hexctrl",
        options,
        Box::new(move |cc| {
            style(&cc.egui_ctx);
            *core.window.lock().unwrap() = Some(cc.egui_ctx.clone());
            let set_up = music_set_up(&core.settings.lock().unwrap());
            Ok(Box::new(Window {
                tab: if set_up { Tab::Pages } else { Tab::Page(PageKind::Music) },
                core,
                preview: None,
                preview_version: 0,
                recording: None,
                autostart: autostart::enabled(),
                claude_linked: claude::is_linked(),
                confirm: None,
                note: None,
                password: String::new(),
            }))
        }),
    )
}

fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("inter".into(), Arc::new(egui::FontData::from_static(render::INTER)));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "inter".into());
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = BG;
        s.visuals.override_text_color = Some(Color32::from_gray(235));
        s.visuals.selection.bg_fill = Color32::from_rgb(90, 90, 90);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.interaction.selectable_labels = false;
    });
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.record_hotkey(ui.ctx());
        let status = self.core.status.lock().unwrap().clone();

        let bar = egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(12, 10));
        egui::Panel::top("top").frame(bar).show(ui, |ui| {
            let width = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(RichText::new("HexCTRL").size(19.0).strong());
                ui.add_space((width / 2.0 - 330.0).max(8.0));
                let pages = PageKind::ALL.map(|k| (Tab::Page(k), k.name()));
                let tabs = [(Tab::Display, "Display"), (Tab::Pages, "Pages")].into_iter().chain(pages);
                for (tab, name) in tabs {
                    let locked = tab == Tab::Page(PageKind::Claude) && status.claude_locked;
                    let response = if locked {
                        locked_tab(ui, self.tab == tab, name)
                    } else {
                        ui.selectable_label(self.tab == tab, name)
                    };
                    if response.clicked() {
                        self.tab = tab;
                        self.confirm = None;
                        self.stop_recording();
                        // Opening a page's tab shows that page.
                        if let Tab::Page(kind) = tab {
                            self.core.send(Cmd::Show(kind));
                        }
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (text, color) = if status.connected { ("Connected", GREEN) } else { ("Disconnected", ORANGE) };
                    ui.label(RichText::new(text).size(13.0));
                    dot(ui, color);
                });
            });
        });
        egui::Panel::bottom("bottom").frame(bar).show(ui, |ui| {
            ui.horizontal(|ui| {
                let hotkeys = self.core.hotkey_error.lock().unwrap().clone();
                let problem = status.error.clone().or_else(|| self.note.clone()).or(hotkeys);
                dot(ui, if problem.is_some() { ORANGE } else { GREEN });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).color(MUTED).size(12.0));
                    if ui.button("Quit").clicked() {
                        self.core.quit();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let text = problem.unwrap_or_else(|| "Ready".into());
                        ui.add(egui::Label::new(RichText::new(text).color(MUTED).size(12.0)).truncate());
                    });
                });
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
            let area = ui.max_rect();
            ui.painter().line_segment([area.left_top(), area.right_top()], Stroke::new(1.0, LINE));
            let left = Rect::from_min_max(area.min + vec2(40.0, 16.0), pos2(area.min.x + 340.0, area.max.y - 8.0));
            let right = Rect::from_min_max(pos2(left.max.x, area.min.y), area.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                    Tab::Display => self.display_tab(ui),
                    Tab::Pages => self.pages_tab(ui),
                    Tab::Page(kind) => self.page_tab(ui, kind),
                });
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| self.preview(ui, status.page));
        });
    }
}

impl Window {
    fn preview(&mut self, ui: &mut egui::Ui, page: PageKind) {
        let (version, frame) = self.core.frame.lock().unwrap().clone();
        if let Some(pm) = frame
            && (version != self.preview_version || self.preview.is_none())
        {
            let size = [pm.width() as usize, pm.height() as usize];
            let mut rgba = pm.data().to_vec();
            // Transparent outside the round panel, so the bezel stays visible.
            let r = size[0] as f32 / 2.0;
            for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
                let (x, y) = ((i % size[0]) as f32 + 0.5 - r, (i / size[0]) as f32 + 0.5 - r);
                let alpha = (r - (x * x + y * y).sqrt()).clamp(0.0, 1.0);
                px.iter_mut().for_each(|c| *c = (*c as f32 * alpha) as u8);
            }
            let image = egui::ColorImage::from_rgba_premultiplied(size, &rgba);
            self.preview = Some(ui.ctx().load_texture("preview", image, egui::TextureOptions::LINEAR));
            self.preview_version = version;
        }

        let area = ui.max_rect();
        let scale = (area.width() / 480.0).min((area.height() - 100.0) / 400.0).min(1.0);
        let center = pos2(area.center().x, area.center().y - 36.0 * scale);
        hexagon(ui.painter(), center, vec2(230.0, 201.0) * scale, Color32::from_rgb(24, 24, 26), LINE);
        hexagon(ui.painter(), center, vec2(203.0, 178.0) * scale, Color32::from_rgb(2, 2, 3), Color32::from_gray(48));
        if let Some(t) = &self.preview {
            let rect = Rect::from_center_size(center, Vec2::splat(308.0 * scale));
            ui.painter().image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }

        let row = Rect::from_center_size(pos2(center.x, center.y + 228.0 * scale), vec2(220.0, 30.0));
        for (dx, label, delta) in [(-80.0, "‹", -1), (80.0, "›", 1)] {
            let rect = Rect::from_center_size(row.center() + vec2(dx, 0.0), vec2(34.0, 30.0));
            if ui.put(rect, egui::Button::new(RichText::new(label).size(20.0)).frame(false)).clicked() {
                self.core.send(Cmd::Step(delta));
            }
        }
        ui.painter().text(row.center(), egui::Align2::CENTER_CENTER, page.name(), egui::FontId::proportional(15.0), Color32::WHITE);
        ui.painter().text(
            row.center() + vec2(0.0, 32.0),
            egui::Align2::CENTER_CENTER,
            "USB 2516:0222 · 480 × 480 · realtime JPEG",
            egui::FontId::monospace(12.0),
            MUTED,
        );
    }

    fn pages_tab(&mut self, ui: &mut egui::Ui) {
        let settings = self.core.settings.lock().unwrap().clone();
        let count = settings.pages.len();
        let enabled = settings.pages.iter().filter(|p| p.enabled).count();
        for (i, page) in settings.pages.iter().enumerate() {
            card(ui, page.kind.name(), |ui| {
                ui.horizontal(|ui| {
                    let mut on = page.enabled;
                    // The last enabled page cannot be turned off.
                    ui.add_enabled_ui(!on || enabled > 1, |ui| toggle(ui, &mut on));
                    if on != page.enabled {
                        self.core.update_settings(|s| s.pages[i].enabled = on);
                    }
                    let default = settings.default_page == page.kind;
                    if ui.add_enabled(page.enabled, egui::Button::selectable(default, "Default")).clicked() {
                        self.core.update_settings(|s| s.default_page = page.kind);
                        self.core.send(Cmd::Show(page.kind));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(i + 1 < count, egui::Button::new("↓").frame(false)).clicked() {
                            self.core.update_settings(|s| s.pages.swap(i, i + 1));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("↑").frame(false)).clicked() {
                            self.core.update_settings(|s| s.pages.swap(i, i - 1));
                        }
                    });
                });
            });
        }

        card(ui, "Switch from anywhere", |ui| {
            for (which, name, value) in [(-1, "Previous", &settings.hotkey_prev), (1, "Next", &settings.hotkey_next)] {
                ui.horizontal(|ui| {
                    ui.label(name);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let recording = self.recording == Some(which);
                        let text = if recording { "Press the shortcut… (Esc)".to_string() } else { pretty(value) };
                        if ui.button(text).clicked() {
                            if recording {
                                self.stop_recording();
                            } else {
                                self.recording = Some(which);
                                let _ = self.core.hotkey_tx.send(HotkeyCmd::Suspend);
                            }
                        }
                    });
                });
            }
            if std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland") {
                ui.label(RichText::new("On Wayland, bind system shortcuts to the commands “hexctrl prev / next”.").color(MUTED).size(12.0));
            }
        });

    }

    fn display_tab(&mut self, ui: &mut egui::Ui) {
        let settings = self.core.settings.lock().unwrap().clone();
        card(ui, "Brightness", |ui| {
            let mut v = settings.brightness;
            if ui.add(egui::Slider::new(&mut v, 0..=100).suffix(" %")).changed() {
                self.core.update_settings(|s| s.brightness = v);
            }
        });
        card(ui, "Units", |ui| {
            let mut twelve = settings.clock_12h;
            if ui.checkbox(&mut twelve, "12-hour clock").changed() {
                self.core.update_settings(|s| s.clock_12h = twelve);
            }
            let mut fahrenheit = settings.fahrenheit;
            if ui.checkbox(&mut fahrenheit, "Temperatures in °F").changed() {
                self.core.update_settings(|s| s.fahrenheit = fahrenheit);
            }
        });
        card(ui, "Night and lock screen", |ui| {
            let mut night = settings.dim_at_night;
            if ui.checkbox(&mut night, "Dim at night").changed() {
                self.core.update_settings(|s| s.dim_at_night = night);
            }
            if night {
                let (mut from, mut to) = (settings.night_from, settings.night_to);
                ui.horizontal(|ui| {
                    ui.label("From");
                    fn hour(h: &mut u8) -> egui::DragValue<'_> {
                        egui::DragValue::new(h).range(0..=23).suffix(":00").speed(0.1)
                    }
                    let a = ui.add(hour(&mut from)).changed();
                    ui.label("to");
                    let b = ui.add(hour(&mut to)).changed();
                    if a || b {
                        self.core.update_settings(|s| (s.night_from, s.night_to) = (from, to));
                    }
                });
            }
            let mut lock = settings.dim_on_lock;
            if ui.checkbox(&mut lock, "Dim while the computer is locked").changed() {
                self.core.update_settings(|s| s.dim_on_lock = lock);
            }
            if night || lock {
                let mut level = settings.dim_brightness;
                ui.label("Brightness while dimmed (0 = off)");
                if ui.add(egui::Slider::new(&mut level, 0..=100).suffix(" %")).changed() {
                    self.core.update_settings(|s| s.dim_brightness = level);
                }
            }
        });
        card(ui, "Rotation (as mounted)", |ui| {
            ui.horizontal(|ui| {
                for deg in [0, 90, 180, 270] {
                    if ui.selectable_label(settings.rotation == deg, format!("{deg}°")).clicked() {
                        self.core.update_settings(|s| s.rotation = deg);
                    }
                }
            });
        });
        card(ui, "System", |ui| {
            let mut on = self.autostart;
            if ui.checkbox(&mut on, "Start after login").changed() {
                match autostart::set(on) {
                    Ok(()) => self.autostart = on,
                    Err(e) => self.note = Some(format!("Autostart: {e:#}")),
                }
            }
            if ui.button("Open the settings folder").clicked()
                && let Err(e) = open::that_detached(config_dir())
            {
                self.note = Some(e.to_string());
            }
        });
    }

    fn page_tab(&mut self, ui: &mut egui::Ui, kind: PageKind) {
        let settings = self.core.settings.lock().unwrap().clone();
        card(ui, kind.name(), |ui| {
            let Some(i) = settings.pages.iter().position(|p| p.kind == kind) else { return };
            let enabled = settings.pages.iter().filter(|p| p.enabled).count();
            ui.horizontal(|ui| {
                let mut on = settings.pages[i].enabled;
                ui.add_enabled_ui(!on || enabled > 1, |ui| toggle(ui, &mut on));
                if on != settings.pages[i].enabled {
                    self.core.update_settings(|s| s.pages[i].enabled = on);
                    if on {
                        self.core.send(Cmd::Show(kind));
                    }
                }
                ui.label("Show on the display");
            });
        });
        match kind {
            PageKind::Clock => self.clock_tab(ui),
            PageKind::Music => self.music_tab(ui),
            PageKind::Pc => self.pc_tab(ui),
            PageKind::Claude => self.claude_tab(ui),
            PageKind::Media => self.media_tab(ui),
        }
    }

    fn clock_tab(&mut self, ui: &mut egui::Ui) {
        let settings = self.core.settings.lock().unwrap().clone();
        let mut city = settings.weather_city;
        card(ui, "Face", |ui| {
            for face in ClockFace::ALL {
                if ui.radio(settings.clock_face == face, face.name()).clicked() {
                    self.core.update_settings(|s| s.clock_face = face);
                    self.core.send(Cmd::Show(PageKind::Clock));
                }
            }
        });
        card(ui, "Color", |ui| {
            let mut color = settings.clock_color;
            ui.horizontal_wrapped(|ui| {
                for (name, preset) in CLOCK_COLORS {
                    if swatch(ui, preset, color == preset).on_hover_text(name).clicked() {
                        color = preset;
                    }
                }
                ui.color_edit_button_srgb(&mut color).on_hover_text("Custom");
            });
            if color != settings.clock_color {
                self.core.update_settings(|s| s.clock_color = color);
                self.core.send(Cmd::Show(PageKind::Clock));
            }
        });
        card(ui, "Weather", |ui| {
            if ui.add(egui::TextEdit::singleline(&mut city).hint_text("City (empty = off)")).changed() {
                self.core.update_settings(|s| s.weather_city = city);
            }
            ui.label(RichText::new("The city name is sent to open-meteo.com.").color(MUTED).size(12.0));
        });
    }

    fn pc_tab(&mut self, ui: &mut egui::Ui) {
        let (current, every) = {
            let s = self.core.settings.lock().unwrap();
            (s.pc_face, s.speed_every_hours)
        };
        card(ui, "Style", |ui| {
            for face in PcFace::ALL {
                if ui.radio(current == face, face.name()).clicked() {
                    self.core.update_settings(|s| s.pc_face = face);
                    self.core.send(Cmd::Show(PageKind::Pc));
                }
            }
        });
        card(ui, "Internet speed test", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (hours, name) in [(0, "Off"), (1, "Hourly"), (6, "Every 6 h"), (24, "Daily")] {
                    if ui.radio(every == hours, name).clicked() {
                        self.core.update_settings(|s| s.speed_every_hours = hours);
                    }
                }
            });
            let note = "Measured against a nearby speedtest.net server. One test can transfer hundreds of MB.";
            ui.label(RichText::new(note).color(MUTED).size(12.0));
        });
        card(ui, "What is shown", |ui| {
            ui.label("CPU and GPU load and temperature, RAM and internet speed.");
            let note = if cfg!(windows) {
                "On Windows, GPU load and temperature work with NVIDIA only. CPU temperature needs a kernel driver there."
            } else {
                "GPU: AMD straight from the system, NVIDIA through nvidia-smi."
            };
            ui.label(RichText::new(note).color(MUTED).size(12.0));
        });
    }

    fn claude_tab(&mut self, ui: &mut egui::Ui) {
        let locked = self.core.status.lock().unwrap().claude_locked;
        card(ui, "Claude Code", |ui| {
            if locked {
                ui.label(RichText::new("Claude Code is not running, so the page is not shown on the display.").color(MUTED).size(12.0));
            }
            ui.label(if self.claude_linked { "Linked" } else { "Not linked" });
            let button = if self.claude_linked { "Unlink" } else { "Link with Claude Code" };
            if ui.button(button).clicked() {
                let result = if self.claude_linked { claude::unlink() } else { claude::link() };
                self.note = result.err().map(|e| format!("{e:#}"));
                self.claude_linked = claude::is_linked();
            }
            let help = "Linking sets the app as the status line of Claude Code (~/.claude/settings.json). \
                        Your current status line keeps working and the original file is backed up. \
                        Limits appear after the first reply, with a Pro or Max plan only.";
            ui.label(RichText::new(help).color(MUTED).size(12.0));
        });
    }

    fn media_tab(&mut self, ui: &mut egui::Ui) {
        let media = self.core.media.lock().unwrap().clone();
        let name = self.core.settings.lock().unwrap().media_name.clone();
        let connected = self.core.status.lock().unwrap().connected;
        let filled = media.slots.as_ref().map(|s| s.contains(&true));
        let ready = connected && media.busy.is_none();
        card(ui, "Picture or video in the display", |ui| {
            ui.label(RichText::new("It plays on the Media page, also when the app is not running. A picture, or a video up to 60 s (video needs ffmpeg).").color(MUTED).size(12.0));
            let text = match filled {
                Some(true) if name.is_empty() => "Something is stored",
                Some(true) => &name,
                Some(false) => "Nothing stored",
                None => "Unknown",
            };
            ui.add(egui::Label::new(text).truncate());
            ui.horizontal(|ui| {
                // Anything already there is lost, so ask by a second click.
                let asking = self.confirm == Some(false);
                let upload = if asking { "Really replace?" } else { "Upload…" };
                if ui.add_enabled(ready, egui::Button::new(upload)).clicked() {
                    if filled != Some(false) && !asking {
                        self.confirm = Some(false);
                    } else {
                        self.confirm = None;
                        self.pick_file();
                    }
                }
                let asking = self.confirm == Some(true);
                let delete = if asking { "Really delete?" } else { "Delete" };
                if ui.add_enabled(ready && filled != Some(false), egui::Button::new(delete)).clicked() {
                    if asking {
                        self.confirm = None;
                        self.core.update_media(|m| m.busy = Some(("Deleting…".into(), 0.0)));
                        self.core.send(Cmd::Clear);
                    } else {
                        self.confirm = Some(true);
                    }
                }
            });
            ui.label(RichText::new("Uploading replaces everything stored in the display, also files saved by other programs.").color(MUTED).size(12.0));
            if let Some((text, progress)) = &media.busy {
                ui.add(egui::ProgressBar::new(*progress).text(text.as_str()));
            } else if let Some(m) = &media.message {
                ui.label(RichText::new(m).size(12.0));
            }
            if !connected {
                ui.label(RichText::new("The display is not connected.").color(ORANGE).size(12.0));
            }
        });
    }

    fn pick_file(&self) {
        let core = self.core.clone();
        std::thread::spawn(move || {
            let types: Vec<&str> = media::IMAGE_TYPES.iter().chain(&media::VIDEO_TYPES).copied().collect();
            if let Some(path) = rfd::FileDialog::new().add_filter("Pictures and videos", &types).pick_file() {
                core.upload(path);
            }
        });
    }

    fn music_tab(&mut self, ui: &mut egui::Ui) {
        let settings = self.core.settings.lock().unwrap().clone();
        card(ui, "Automatic", |ui| {
            let mut auto = settings.auto_music;
            if ui.checkbox(&mut auto, "Open when music starts").changed() {
                self.core.update_settings(|s| s.auto_music = auto);
            }
            let mut secs = settings.return_after_secs;
            ui.label("Go back after a pause of");
            if ui.add_enabled(auto, egui::Slider::new(&mut secs, 0..=300).suffix(" s")).changed() {
                self.core.update_settings(|s| s.return_after_secs = secs);
            }
        });
        card(ui, "Source", |ui| {
            ui.horizontal(|ui| {
                for (source, name) in [(MusicSource::Spotify, "Spotify"), (MusicSource::Jellyfin, "Jellyfin")] {
                    if ui.radio(settings.music_source == source, name).clicked() && settings.music_source != source {
                        self.core.update_settings(|s| s.music_source = source);
                        self.core.music.lock().unwrap().wake();
                        // The last login message belongs to the other source.
                        let mut login = self.core.login.lock().unwrap();
                        if !login.running {
                            login.message = None;
                        }
                    }
                }
            });
        });
        match settings.music_source {
            MusicSource::Spotify => self.spotify_cards(ui),
            MusicSource::Jellyfin => self.jellyfin_cards(ui),
        }
    }

    fn spotify_cards(&mut self, ui: &mut egui::Ui) {
        let mut id = self.core.settings.lock().unwrap().spotify_client_id.clone();
        card(ui, "Client ID", |ui| {
            if ui.add(egui::TextEdit::singleline(&mut id).desired_width(f32::INFINITY)).changed() {
                self.core.update_settings(|s| s.spotify_client_id = id.trim().to_string());
            }
            ui.label(RichText::new("From developer.spotify.com/dashboard. Redirect URI:").color(MUTED).size(12.0));
            let uri = crate::config::REDIRECT_URI;
            if ui.button(RichText::new(uri).monospace().size(11.0)).on_hover_text("Click to copy").clicked() {
                ui.ctx().copy_text(uri.to_string());
            }
        });
        card(ui, "Account", |ui| {
            let (running, message) = {
                let l = self.core.login.lock().unwrap();
                (l.running, l.message.clone())
            };
            let logged_in = token_path().exists();
            ui.label(if logged_in { "Signed in" } else { "Not signed in" });
            ui.horizontal(|ui| {
                if running {
                    if ui.button("Cancel").clicked() {
                        self.core.login_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                } else {
                    let ready = !id.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Sign in with the browser")).clicked() {
                        self.core.start_login();
                    }
                    if logged_in && ui.button("Sign out").clicked() {
                        if let Err(e) = std::fs::remove_file(token_path()) {
                            self.note = Some(e.to_string());
                        }
                        self.core.music.lock().unwrap().wake();
                    }
                }
            });
            if let Some(m) = message {
                ui.label(RichText::new(m).color(MUTED).size(12.0));
            }
        });
    }

    fn jellyfin_cards(&mut self, ui: &mut egui::Ui) {
        let settings = self.core.settings.lock().unwrap().clone();
        let (mut url, mut user) = (settings.jellyfin_url, settings.jellyfin_user);
        card(ui, "Jellyfin", |ui| {
            fn field(text: &mut String) -> egui::TextEdit<'_> {
                egui::TextEdit::singleline(text).desired_width(f32::INFINITY)
            }
            if ui.add(field(&mut url).hint_text("Server address, e.g. http://192.168.1.10:8096")).changed() {
                self.core.update_settings(|s| s.jellyfin_url = url.clone());
            }
            if ui.add(field(&mut user).hint_text("Username")).changed() {
                self.core.update_settings(|s| s.jellyfin_user = user.clone());
            }
            ui.add(field(&mut self.password).password(true).hint_text("Password"));
            let note = "The password is not stored, only the access token. Over http:// it travels unencrypted.";
            ui.label(RichText::new(note).color(MUTED).size(12.0));
        });
        card(ui, "Account", |ui| {
            let (running, message) = {
                let l = self.core.login.lock().unwrap();
                (l.running, l.message.clone())
            };
            let logged_in = jellyfin_path().exists();
            ui.label(if logged_in { "Signed in" } else { "Not signed in" });
            ui.horizontal(|ui| {
                let ready = !running && !url.trim().is_empty() && !user.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Sign in")).clicked() {
                    self.core.start_jellyfin_login(std::mem::take(&mut self.password));
                }
                if logged_in && !running && ui.button("Sign out").clicked() {
                    if let Err(e) = std::fs::remove_file(jellyfin_path()) {
                        self.note = Some(e.to_string());
                    }
                    self.core.music.lock().unwrap().wake();
                }
            });
            if let Some(m) = message {
                ui.label(RichText::new(m).color(MUTED).size(12.0));
            }
        });
    }

    fn stop_recording(&mut self) {
        if self.recording.take().is_some() {
            let _ = self.core.hotkey_tx.send(HotkeyCmd::Apply);
        }
    }

    fn record_hotkey(&mut self, ctx: &egui::Context) {
        let Some(which) = self.recording else { return };
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        let Some((key, mods)) = pressed else { return };
        if key == Key::Escape {
            self.stop_recording();
            return;
        }
        let Some(text) = hotkey_string(key, mods) else {
            self.note = Some("A shortcut needs Ctrl, Alt or Shift (or an F1–F24 key)".into());
            return;
        };
        self.note = None;
        self.core.update_settings(|s| if which < 0 { s.hotkey_prev = text } else { s.hotkey_next = text });
        self.stop_recording();
    }
}

/// Whether the chosen music source has what it needs.
fn music_set_up(s: &Settings) -> bool {
    match s.music_source {
        MusicSource::Spotify => !s.spotify_client_id.is_empty(),
        MusicSource::Jellyfin => jellyfin_path().exists(),
    }
}

/// The text form understood by `global_hotkey`; `None` for keys that would be taken from normal typing.
fn hotkey_string(key: Key, mods: egui::Modifiers) -> Option<String> {
    let name = format!("{key:?}");
    let is_function = name.len() > 1 && name.starts_with('F') && name[1..].parse::<u8>().is_ok();
    if !(mods.ctrl || mods.alt || mods.shift || is_function) {
        return None;
    }
    let code = match name.as_str() {
        n if n.len() == 1 => format!("Key{n}"),
        n if n.starts_with("Num") => format!("Digit{}", &n[3..]),
        "OpenBracket" => "BracketLeft".into(),
        "CloseBracket" => "BracketRight".into(),
        "Equals" => "Equal".into(),
        "Backtick" => "Backquote".into(),
        "Plus" => "Equal".into(),
        _ => name,
    };
    let mut out = String::new();
    for (on, m) in [(mods.ctrl, "Ctrl+"), (mods.alt, "Alt+"), (mods.shift, "Shift+")] {
        if on {
            out.push_str(m);
        }
    }
    Some(out + &code)
}

fn pretty(hotkey: &str) -> String {
    hotkey
        .replace("ArrowLeft", "←")
        .replace("ArrowRight", "→")
        .replace("ArrowUp", "↑")
        .replace("ArrowDown", "↓")
        .replace("Key", "")
        .replace("Digit", "")
        .replace('+', " + ")
}

/// A round colour sample, ringed when selected.
fn swatch(ui: &mut egui::Ui, [r, g, b]: [u8; 3], selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    ui.painter().circle_filled(rect.center(), 8.0, Color32::from_rgb(r, g, b));
    if selected {
        ui.painter().circle_stroke(rect.center(), 10.5, Stroke::new(1.5, Color32::WHITE));
    }
    response
}

/// A greyed-out tab with a small padlock.
fn locked_tab(ui: &mut egui::Ui, selected: bool, name: &str) -> egui::Response {
    let grey = Color32::from_gray(110);
    // The trailing spaces keep room for the padlock.
    let response = ui.selectable_label(selected, RichText::new(format!("{name}     ")).color(grey));
    let c = pos2(response.rect.right() - 11.0, response.rect.center().y + 1.0);
    let painter = ui.painter();
    painter.circle_stroke(c - vec2(0.0, 3.0), 3.0, Stroke::new(1.5, grey));
    painter.rect_filled(Rect::from_center_size(c + vec2(0.0, 1.5), vec2(10.0, 8.0)), CornerRadius::same(2), grey);
    response.on_hover_text("Claude Code is not running")
}

fn card(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(CARD).corner_radius(CornerRadius::same(6)).inner_margin(12).show(ui, |ui| {
        ui.set_width(ui.available_width() - 8.0);
        ui.label(RichText::new(title).color(MUTED).size(12.0));
        content(ui);
    });
}

fn toggle(ui: &mut egui::Ui, on: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let (track, knob) = if *on { (Color32::WHITE, BG) } else { (Color32::from_gray(80), Color32::from_gray(200)) };
    ui.painter().rect_filled(rect, CornerRadius::same(10), track);
    let x = if *on { rect.right() - 10.0 } else { rect.left() + 10.0 };
    ui.painter().circle_filled(pos2(x, rect.center().y), 7.0, knob);
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// Flat-topped hexagon with rounded corners, like the pump head. `half` = half width and height.
fn hexagon(painter: &egui::Painter, c: Pos2, half: Vec2, fill: Color32, outline: Color32) {
    let (w, h) = (half.x, half.y);
    let corners = [
        c + vec2(-w * 0.52, -h),
        c + vec2(w * 0.52, -h),
        c + vec2(w, 0.0),
        c + vec2(w * 0.52, h),
        c + vec2(-w * 0.52, h),
        c + vec2(-w, 0.0),
    ];
    let radius = w * 0.14;
    let mut points = Vec::new();
    for i in 0..6 {
        let (prev, p, next) = (corners[(i + 5) % 6], corners[i], corners[(i + 1) % 6]);
        let a = p + (prev - p).normalized() * radius;
        let b = p + (next - p).normalized() * radius;
        for step in 0..=8 {
            let t = step as f32 / 8.0;
            points.push(a.lerp(p, t).lerp(p.lerp(b, t), t));
        }
    }
    painter.add(egui::Shape::convex_polygon(points, fill, Stroke::new(1.0, outline)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use global_hotkey::hotkey::HotKey;

    /// Every combination the recorder can produce must be accepted by the hotkey library.
    #[test]
    fn recorded_hotkeys_parse() {
        let mods = egui::Modifiers { ctrl: true, alt: true, ..Default::default() };
        for key in [
            Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::PageDown, Key::Home, Key::A, Key::Z, Key::Num0,
            Key::Num9, Key::F1, Key::F13, Key::F24, Key::Comma, Key::Period, Key::Minus, Key::Equals, Key::Slash,
            Key::Space, Key::Enter, Key::Tab, Key::Insert, Key::Delete, Key::Semicolon, Key::Backslash,
            Key::OpenBracket, Key::CloseBracket, Key::Backtick, Key::Quote,
        ] {
            let text = hotkey_string(key, mods).unwrap();
            assert!(text.parse::<HotKey>().is_ok(), "{text}");
        }
        assert_eq!(hotkey_string(Key::A, egui::Modifiers::default()), None);
        assert!(hotkey_string(Key::F13, egui::Modifiers::default()).is_some());
    }
}
