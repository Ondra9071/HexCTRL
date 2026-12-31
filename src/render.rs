//! Drawing the 480×480 frame for the round display (tiny-skia + ab_glyph, Inter font).

use std::time::Duration;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, VariableFont, point};
use anyhow::{Result, anyhow};
use chrono::{NaiveDateTime, Timelike};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LinearGradient, LineCap, LineJoin, Paint, Path, PathBuilder, Pattern,
    Pixmap, PixmapPaint, Point, Rect, SpreadMode, Stroke, Transform,
};

use crate::claude::Usage;
use crate::config::{ClockFace, PcFace};
use crate::monitor::PcStats;
use crate::speedtest::Speed;
use crate::theme::{COVER_SIZE, RING_R, SIZE, Theme, fallback_background};

const C: f32 = SIZE as f32 / 2.0;
const RING_W: f32 = 10.0;
const TEXT_MAX_W: f32 = 350.0;
const COVER_X: f32 = C - COVER_SIZE as f32 / 2.0;
const COVER_Y: f32 = 60.0;
const COVER_RADIUS: f32 = 22.0;

pub static INTER: &[u8] = include_bytes!("../assets/Inter.ttf");

#[derive(Clone, Copy)]
enum Weight {
    Medium,
    SemiBold,
    Bold,
}

pub struct PlayView<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub progress_ms: u64,
    pub duration_ms: u64,
    pub is_playing: bool,
    pub theme: &'a Theme,
}

pub struct ClockView<'a> {
    pub now: NaiveDateTime,
    /// Temperature and humidity, if a city is set.
    pub weather: Option<&'a str>,
    pub face: ClockFace,
    /// Highlight colour.
    pub color: [u8; 3],
    pub twelve_hour: bool,
}

impl ClockView<'_> {
    fn hour(&self) -> u32 {
        if self.twelve_hour { self.now.hour12().1 } else { self.now.hour() }
    }

    fn time(&self) -> String {
        format!("{}:{:02}", self.hour(), self.now.minute())
    }

    /// "AM" or "PM" with the 12-hour clock.
    fn half(&self) -> Option<&'static str> {
        self.twelve_hour.then(|| if self.now.hour12().0 { "PM" } else { "AM" })
    }

    fn accent(&self) -> Color {
        self.tint(0.0)
    }

    /// The highlight colour mixed with white; `pale` goes 0..1.
    fn tint(&self, pale: f32) -> Color {
        let [r, g, b] = self.color.map(|c| (c as f32 + (255.0 - c as f32) * pale) as u8);
        Color::from_rgba8(r, g, b, 255)
    }
}

pub enum Scene<'a> {
    Clock(ClockView<'a>),
    Pc(&'a PcStats, PcFace),
    Claude { usage: Option<&'a Usage>, linked: bool, twelve_hour: bool },
    /// The media page with nothing stored: just a play symbol.
    NoMedia,
    /// The stored picture; `None` when the device draws it itself and only the window needs a frame.
    Stored(Option<&'a Pixmap>),
    Playing(PlayView<'a>),
    Idle { message: Option<&'a str> },
}

pub struct Renderer {
    medium: FontRef<'static>,
    semibold: FontRef<'static>,
    bold: FontRef<'static>,
    idle_bg: Pixmap,
    clock_bg: Pixmap,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        let font = |wght: f32| -> Result<FontRef<'static>> {
            let mut f = FontRef::try_from_slice(INTER).map_err(|e| anyhow!("Inter font: {e}"))?;
            f.set_variation(b"wght", wght);
            Ok(f)
        };
        Ok(Self { medium: font(500.0)?, semibold: font(600.0)?, bold: font(700.0)?, idle_bg: fallback_background(), clock_bg: clock_background() })
    }

    fn font(&self, w: Weight) -> &FontRef<'static> {
        match w {
            Weight::Medium => &self.medium,
            Weight::SemiBold => &self.semibold,
            Weight::Bold => &self.bold,
        }
    }

    /// `dots` = (current page, page count), drawn for a moment after switching.
    pub fn render(&self, scene: &Scene, dots: Option<(usize, usize)>) -> Pixmap {
        let mut pm = Pixmap::new(SIZE, SIZE).expect("dimensions > 0");
        match scene {
            Scene::Clock(v) => self.clock(&mut pm, v),
            Scene::Pc(stats, face) => self.pc(&mut pm, stats, *face),
            Scene::Claude { usage, linked, twelve_hour } => self.claude(&mut pm, *usage, *linked, *twelve_hour),
            Scene::NoMedia => self.no_media(&mut pm),
            Scene::Stored(picture) => match picture {
                Some(p) => pm.draw_pixmap(0, 0, p.as_ref(), &PixmapPaint::default(), Transform::identity(), None),
                None => pm.fill(Color::BLACK),
            },
            Scene::Playing(v) => self.playing(&mut pm, v),
            Scene::Idle { message } => self.idle(&mut pm, *message),
        }
        if let Some((current, count)) = dots {
            draw_dots(&mut pm, current, count);
        }
        mask_circle(&mut pm);
        pm
    }

    // ------------------------------------------------------------ scenes

    fn clock(&self, pm: &mut Pixmap, v: &ClockView) {
        pm.draw_pixmap(0, 0, self.clock_bg.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        match v.face {
            ClockFace::Dial => self.clock_dial(pm, v),
            ClockFace::Analog => self.clock_analog(pm, v),
            ClockFace::Big => self.clock_big(pm, v),
            ClockFace::Rings => self.clock_rings(pm, v),
            ClockFace::Minimal => self.clock_minimal(pm, v),
        }
    }

    fn clock_analog(&self, pm: &mut Pixmap, v: &ClockView) {
        let white = Color::from_rgba8(255, 255, 255, 255);
        let grey = Color::from_rgba8(255, 255, 255, 170);
        for i in 0..60u32 {
            let major = i % 5 == 0;
            let color = Color::from_rgba8(255, 255, 255, if major { 200 } else { 60 });
            let inner = if major { 206.0 } else { 218.0 };
            line(pm, i as f32 / 60.0, inner, 228.0, color, if major { 5.0 } else { 2.0 });
        }
        for (hour, frac) in [(12, 0.0), (3, 0.25), (6, 0.5), (9, 0.75)] {
            let (x, y) = polar(frac, 176.0);
            self.text_at(pm, &hour.to_string(), Weight::SemiBold, 40.0, x, y + 13.0, white, false);
        }
        self.text_centered(pm, &v.now.format("%-d %b").to_string(), Weight::Medium, 27.0, 334.0, grey, false);
        if let Some(weather) = v.weather {
            self.text_centered(pm, weather, Weight::Medium, 23.0, 162.0, grey, false);
        }
        let minutes = v.now.minute() as f32 + v.now.second() as f32 / 60.0;
        let hours = (v.now.hour() % 12) as f32 + minutes / 60.0;
        line(pm, hours / 12.0, -18.0, 108.0, white, 12.0);
        line(pm, minutes / 60.0, -22.0, 172.0, white, 8.0);
        let accent = v.accent();
        line(pm, v.now.second() as f32 / 60.0, -34.0, 196.0, accent, 3.5);
        let hub = PathBuilder::from_circle(C, C, 10.0).expect("circle");
        pm.fill_path(&hub, &paint(accent), FillRule::Winding, Transform::identity(), None);
    }

    fn clock_big(&self, pm: &mut Pixmap, v: &ClockView) {
        let white = Color::from_rgba8(255, 255, 255, 255);
        let accent = v.accent();
        let grey = Color::from_rgba8(255, 255, 255, 170);
        self.text_centered(pm, &format!("{:02}", v.hour()), Weight::Bold, 215.0, 226.0, white, true);
        self.text_centered(pm, &format!("{:02}", v.now.minute()), Weight::Bold, 215.0, 390.0, accent, true);
        let mut date = v.now.format("%a %-d %b").to_string();
        if let Some(half) = v.half() {
            date = format!("{date} · {half}");
        }
        self.text_centered(pm, &date, Weight::SemiBold, 25.0, 54.0, grey, false);
    }

    fn clock_rings(&self, pm: &mut Pixmap, v: &ClockView) {
        let second = v.now.second() as f32 / 60.0;
        let minute = (v.now.minute() as f32 + second) / 60.0;
        let hour = ((v.now.hour() % 12) as f32 + minute) / 12.0;
        // The same colour, paler towards the inside.
        for (radius, frac, pale) in [(224.0, hour, 0.0), (203.0, minute, 0.35), (182.0, second, 0.65)] {
            draw_gauge(pm, radius, frac, v.tint(pale));
        }
        let white = Color::from_rgba8(255, 255, 255, 255);
        let grey = Color::from_rgba8(255, 255, 255, 180);
        let time = v.time();
        self.text_centered(pm, &time, Weight::Bold, 104.0, 262.0, white, true);
        self.text_centered(pm, &long_date(&v.now), Weight::Medium, 25.0, 312.0, grey, false);
        if let Some(half) = v.half() {
            self.text_centered(pm, half, Weight::SemiBold, 22.0, 352.0, v.accent(), false);
        }
        if let Some(weather) = v.weather {
            self.text_centered(pm, weather, Weight::Medium, 25.0, 156.0, grey, false);
        }
    }

    fn clock_minimal(&self, pm: &mut Pixmap, v: &ClockView) {
        // Pure black instead of the gradient.
        pm.fill(Color::BLACK);
        let white = Color::from_rgba8(255, 255, 255, 255);
        let parts = [(v.hour().to_string(), white), (":".into(), v.accent()), (format!("{:02}", v.now.minute()), white)];
        let width = |text: &str| self.width(text, Weight::Medium, 158.0, true);
        let mut x = C - parts.iter().map(|(text, _)| width(text)).sum::<f32>() / 2.0;
        for (text, color) in &parts {
            self.draw_text(pm, text, Weight::Medium, 158.0, x, 288.0, *color, true);
            x += width(text);
        }
        if let Some(half) = v.half() {
            self.text_centered(pm, half, Weight::SemiBold, 28.0, 344.0, v.accent(), false);
        }
    }

    fn clock_dial(&self, pm: &mut Pixmap, v: &ClockView) {
        // Dial: one tick per second, the elapsed part of the minute is lit.
        for i in 0..60u32 {
            let a = (i as f32 * 6.0 - 90.0).to_radians();
            let (outer, major) = (228.0, i % 5 == 0);
            let inner = outer - if major { 21.0 } else { 12.0 };
            let mut pb = PathBuilder::new();
            pb.move_to(C + inner * a.cos(), C + inner * a.sin());
            pb.line_to(C + outer * a.cos(), C + outer * a.sin());
            let color = if i <= v.now.second() {
                v.accent()
            } else {
                Color::from_rgba8(255, 255, 255, if major { 62 } else { 36 })
            };
            stroke(pm, &pb.finish().expect("tick"), color, if major { 4.5 } else { 3.5 }, LineCap::Round);
        }

        let white = Color::from_rgba8(255, 255, 255, 255);
        let grey = Color::from_rgba8(255, 255, 255, 190);
        if let Some(weather) = v.weather {
            self.text_centered(pm, weather, Weight::Medium, 29.0, 128.0, grey, false);
        }
        let time = v.time();
        self.text_centered(pm, &time, Weight::Bold, 120.0, 272.0, white, true);
        self.text_centered(pm, &long_date(&v.now), Weight::Medium, 29.0, 332.0, grey, false);
        if let Some(half) = v.half() {
            self.text_centered(pm, half, Weight::SemiBold, 22.0, 376.0, v.accent(), false);
        }
    }

    fn pc(&self, pm: &mut Pixmap, s: &PcStats, face: PcFace) {
        match face {
            PcFace::Arcs => self.pc_arcs(pm, s),
            PcFace::Rings => self.pc_rings(pm, s),
            PcFace::Bars => self.pc_bars(pm, s),
            PcFace::Minimal => self.pc_minimal(pm, s),
        }
    }

    /// CPU on the left edge, GPU on the right, both filling from the bottom.
    fn pc_arcs(&self, pm: &mut Pixmap, s: &PcStats) {
        let (cyan, pink) = (rgb(56, 217, 255), rgb(255, 95, 162));
        vertical_gradient(pm, [14, 24, 44], [5, 6, 14]);
        let track = Color::from_rgba8(255, 255, 255, 26);
        // Fractions of a turn from 12 o'clock; the right arc runs anticlockwise.
        for (from, to, frac, color) in [(0.58, 0.92, s.cpu / 100.0, cyan), (0.42, 0.08, s.gpu.unwrap_or(0.0) / 100.0, pink)] {
            stroke(pm, &span(218.0, from, to), track, 14.0, LineCap::Round);
            if frac >= 0.005 {
                let arc = span(218.0, from, from + (to - from) * frac.min(1.0));
                stroke(pm, &arc, with_alpha(color, 0.2), 24.0, LineCap::Round);
                stroke(pm, &arc, color, 14.0, LineCap::Round);
            }
        }
        for (x, name, color, temp, load) in
            [(C - 84.0, "CPU", cyan, s.cpu_temp, Some(s.cpu)), (C + 84.0, "GPU", pink, s.gpu_temp, s.gpu)]
        {
            self.text_at(pm, name, Weight::Bold, 27.0, x, 136.0, color, false);
            self.text_at(pm, &fmt_temp(temp), Weight::Bold, 80.0, x, 218.0, rgb(255, 255, 255), true);
            self.text_at(pm, &fmt_load(load), Weight::SemiBold, 28.0, x, 258.0, grey(), true);
        }
        self.text_centered(pm, &fmt_ram(s), Weight::Medium, 24.0, 308.0, rgb(255, 255, 255), true);
        bar(pm, C - 100.0, 322.0, 200.0, 9.0, ram_fraction(s), rgb(150, 130, 255));
        self.speed(pm, s.speed, 384.0, cyan, pink);
    }

    fn pc_rings(&self, pm: &mut Pixmap, s: &PcStats) {
        let (lime, amber) = (rgb(120, 230, 130), rgb(255, 184, 76));
        vertical_gradient(pm, [16, 30, 26], [4, 8, 8]);
        for (x, name, color, temp, load) in
            [(C - 101.0, "CPU", lime, s.cpu_temp, Some(s.cpu)), (C + 101.0, "GPU", amber, s.gpu_temp, s.gpu)]
        {
            let cy = 178.0;
            let circle = PathBuilder::from_circle(x, cy, 82.0).expect("circle");
            stroke(pm, &circle, Color::from_rgba8(255, 255, 255, 24), 13.0, LineCap::Butt);
            let frac = load.unwrap_or(0.0) / 100.0;
            if frac >= 0.005 {
                let arc = arc_at(x, cy, 82.0, 0.0, frac.min(1.0));
                stroke(pm, &arc, with_alpha(color, 0.2), 22.0, LineCap::Round);
                stroke(pm, &arc, color, 13.0, LineCap::Round);
            }
            self.text_at(pm, name, Weight::Bold, 21.0, x, cy - 26.0, color, false);
            self.text_at(pm, &fmt_temp(temp), Weight::Bold, 54.0, x, cy + 26.0, rgb(255, 255, 255), true);
            self.text_at(pm, &fmt_load(load), Weight::SemiBold, 27.0, x, cy + 120.0, grey(), true);
        }
        self.text_centered(pm, &fmt_ram(s), Weight::Medium, 24.0, 326.0, rgb(255, 255, 255), true);
        bar(pm, C - 110.0, 338.0, 220.0, 9.0, ram_fraction(s), rgb(90, 210, 200));
        self.speed(pm, s.speed, 386.0, lime, amber);
    }

    fn pc_bars(&self, pm: &mut Pixmap, s: &PcStats) {
        let (orange, violet, teal) = (rgb(255, 140, 80), rgb(172, 140, 255), rgb(70, 215, 190));
        vertical_gradient(pm, [30, 20, 40], [10, 8, 14]);
        let with_temp = |t: Option<f32>, l: Option<f32>| match t {
            Some(t) => format!("{t:.0}°  ·  {}", fmt_load(l)),
            None => fmt_load(l),
        };
        let gib = |b: u64| format!("{:.1}", b as f64 / (1u64 << 30) as f64);
        let rows = [
            ("CPU", orange, with_temp(s.cpu_temp, Some(s.cpu)), s.cpu / 100.0),
            ("GPU", violet, with_temp(s.gpu_temp, s.gpu), s.gpu.unwrap_or(0.0) / 100.0),
            ("RAM", teal, format!("{} GB", gib(s.ram_used)), ram_fraction(s)),
        ];
        let (left, width) = (84.0, 312.0);
        for (i, (name, color, value, frac)) in rows.into_iter().enumerate() {
            let y = 116.0 + i as f32 * 84.0;
            self.draw_text(pm, name, Weight::Bold, 30.0, left, y, color, false);
            let x = left + width - self.width(&value, Weight::SemiBold, 32.0, true);
            self.draw_text(pm, &value, Weight::SemiBold, 32.0, x, y, rgb(255, 255, 255), true);
            bar(pm, left, y + 14.0, width, 18.0, frac, color);
        }
        self.speed(pm, s.speed, 376.0, orange, teal);
    }

    /// Black, two big temperatures and nothing else that moves.
    fn pc_minimal(&self, pm: &mut Pixmap, s: &PcStats) {
        pm.fill(Color::BLACK);
        let white = rgb(255, 255, 255);
        let dim = Color::from_rgba8(255, 255, 255, 110);
        for (x, name, temp, load) in [(C - 95.0, "CPU", s.cpu_temp, Some(s.cpu)), (C + 95.0, "GPU", s.gpu_temp, s.gpu)] {
            self.text_at(pm, name, Weight::Medium, 25.0, x, 158.0, dim, false);
            self.text_at(pm, &fmt_temp(temp), Weight::Medium, 96.0, x, 254.0, white, true);
            self.text_at(pm, &fmt_load(load), Weight::Medium, 27.0, x, 298.0, dim, true);
        }
        line_between(pm, (C, 168.0), (C, 296.0), Color::from_rgba8(255, 255, 255, 40), 2.0);
        self.speed(pm, s.speed, 380.0, white, white);
    }

    /// Download and upload, popping in once measured; nothing before that.
    fn speed(&self, pm: &mut Pixmap, speed: Option<Speed>, baseline: f32, down: Color, up: Color) {
        let Some(speed) = speed else { return };
        let t = (speed.at.elapsed().as_secs_f32() / POP.as_secs_f32()).min(1.0);
        // Overshoots a little past full size and settles.
        let u = t - 1.0;
        let scale = (1.0 + 2.7 * u * u * u + 1.7 * u * u).max(0.05);
        let alpha = (t * 2.5).min(1.0);
        let size = 32.0 * scale;
        let parts = [
            ("↓ ".to_string(), down),
            (format!("{:.0}", speed.down), rgb(255, 255, 255)),
            ("   ↑ ".to_string(), up),
            (format!("{:.0}", speed.up), rgb(255, 255, 255)),
        ];
        let total: f32 = parts.iter().map(|(text, _)| self.width(text, Weight::Bold, size, true)).sum();
        let mut x = C - total / 2.0;
        for (text, color) in parts {
            self.draw_text(pm, &text, Weight::Bold, size, x, baseline, with_alpha(color, alpha), true);
            x += self.width(&text, Weight::Bold, size, true);
        }
        let unit = Color::from_rgba8(255, 255, 255, (120.0 * alpha) as u8);
        self.text_centered(pm, "Mbit/s", Weight::Medium, 18.0 * scale, baseline + 26.0, unit, false);
    }

    fn claude(&self, pm: &mut Pixmap, usage: Option<&Usage>, linked: bool, twelve_hour: bool) {
        let orange = Color::from_rgba8(217, 126, 88, 255);
        let (white, grey) = (Color::from_rgba8(255, 255, 255, 255), Color::from_rgba8(255, 255, 255, 185));
        let faint = Color::from_rgba8(255, 255, 255, 130);
        self.gauge_background(pm);
        let five = usage.and_then(|u| u.five_hour);
        let week = usage.and_then(|u| u.seven_day);
        draw_gauge(pm, RING_R, five.map_or(0.0, |l| l.percent() / 100.0), orange);
        draw_gauge(pm, RING_R - 21.0, week.map_or(0.0, |l| l.percent() / 100.0), Color::from_rgba8(235, 235, 235, 255));

        let model = usage.map(|u| u.model.as_str()).filter(|m| !m.is_empty()).unwrap_or("Claude");
        self.text_centered(pm, model, Weight::SemiBold, 34.0, 142.0, orange, false);
        let Some(five) = five else {
            let lines = if linked {
                ["Waiting for data", "send Claude a message"]
            } else {
                ["Not linked", "link it in the app"]
            };
            self.text_centered(pm, lines[0], Weight::SemiBold, 36.0, 250.0, white, false);
            self.text_centered(pm, lines[1], Weight::Medium, 24.0, 296.0, grey, false);
            return;
        };
        self.text_centered(pm, &format!("{:.0} %", five.percent()), Weight::Bold, 118.0, 262.0, white, true);
        self.text_centered(pm, &format!("5h limit · reset {}", fmt_reset(five.resets_at, false, twelve_hour)), Weight::Medium, 27.0, 320.0, white, false);
        if let Some(week) = week {
            let line = format!("Week {:.0} % · reset {}", week.percent(), fmt_reset(week.resets_at, true, twelve_hour));
            self.text_centered(pm, &line, Weight::Medium, 23.0, 362.0, faint, false);
        }
    }

    fn no_media(&self, pm: &mut Pixmap) {
        self.gauge_background(pm);
        let dim = paint(Color::from_rgba8(255, 255, 255, 110));
        let mut pb = PathBuilder::new();
        pb.move_to(C - 36.0, C - 60.0);
        pb.line_to(C + 64.0, C);
        pb.line_to(C - 36.0, C + 60.0);
        pb.close();
        pm.fill_path(&pb.finish().expect("triangle"), &dim, FillRule::Winding, Transform::identity(), None);
    }

    fn gauge_background(&self, pm: &mut Pixmap) {
        pm.draw_pixmap(0, 0, self.clock_bg.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }

    fn playing(&self, pm: &mut Pixmap, v: &PlayView) {
        pm.draw_pixmap(0, 0, v.theme.bg.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        let accent = Color::from_rgba8(v.theme.accent[0], v.theme.accent[1], v.theme.accent[2], 255);
        let frac = if v.duration_ms > 0 { (v.progress_ms as f32 / v.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 };

        draw_scrim(pm);
        draw_ring(pm, frac, accent, v.is_playing);
        draw_cover(pm, v.theme, v.is_playing);

        let white = Color::from_rgba8(255, 255, 255, 255);
        let soft = Color::from_rgba8(255, 255, 255, 215);
        let title = self.fit(&v.title_or_dash(), Weight::Bold, 36.0, TEXT_MAX_W);
        self.text_centered(pm, &title, Weight::Bold, 36.0, 312.0, white, false);
        if !v.artist.is_empty() {
            let artist = self.fit(v.artist, Weight::Medium, 25.0, TEXT_MAX_W);
            self.text_centered(pm, &artist, Weight::Medium, 25.0, 352.0, soft, false);
        }
        let time = format!("{} / {}", fmt_time(v.progress_ms), fmt_time(v.duration_ms));
        self.text_centered(pm, &time, Weight::SemiBold, 22.0, 398.0, soft, true);
    }

    fn idle(&self, pm: &mut Pixmap, message: Option<&str>) {
        pm.draw_pixmap(0, 0, self.idle_bg.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        let dim = Color::from_rgba8(255, 255, 255, 40);
        stroke(pm, &PathBuilder::from_circle(C, C, RING_R).unwrap(), dim, RING_W, LineCap::Butt);

        // Nothing playing: a note in the middle, moved up to make room for a message.
        draw_note(pm, if message.is_some() { C - 40.0 } else { C });
        if let Some(msg) = message {
            let mut y = C + 54.0;
            for line in self.wrap(msg, Weight::Medium, 21.0, 330.0).iter().take(4) {
                self.text_centered(pm, line, Weight::Medium, 21.0, y, Color::from_rgba8(255, 190, 120, 230), false);
                y += 28.0;
            }
        }
    }

    // ------------------------------------------------------------ text

    fn advance(&self, font: &FontRef, scale: PxScale, c: char, tabular: bool) -> f32 {
        let sf = font.as_scaled(scale);
        // Digits get equal width so the time does not jitter while ticking.
        let c = if tabular && c.is_ascii_digit() { '0' } else { c };
        sf.h_advance(font.glyph_id(c))
    }

    fn width(&self, text: &str, w: Weight, size: f32, tabular: bool) -> f32 {
        let (font, scale) = (self.font(w), PxScale::from(size));
        text.chars().map(|c| self.advance(font, scale, c, tabular)).sum()
    }

    /// Truncates text to `max_w` with an ellipsis.
    fn fit(&self, text: &str, w: Weight, size: f32, max_w: f32) -> String {
        if self.width(text, w, size, false) <= max_w {
            return text.to_string();
        }
        let mut chars: Vec<char> = text.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let candidate: String = chars.iter().collect::<String>().trim_end().to_string() + "…";
            if self.width(&candidate, w, size, false) <= max_w {
                return candidate;
            }
        }
        "…".into()
    }

    fn wrap(&self, text: &str, w: Weight, size: f32, max_w: f32) -> Vec<String> {
        let mut lines = vec![];
        let mut cur = String::new();
        for word in text.split_whitespace() {
            let trial = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if self.width(&trial, w, size, false) <= max_w || cur.is_empty() {
                cur = trial;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur = word.to_string();
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        lines.into_iter().map(|l| self.fit(&l, w, size, max_w)).collect()
    }

    /// Horizontally centred; `baseline` is the y of the text baseline. Drawn with a shadow for legibility on light backgrounds.
    fn text_centered(&self, pm: &mut Pixmap, text: &str, w: Weight, size: f32, baseline: f32, color: Color, tabular: bool) {
        self.text_at(pm, text, w, size, C, baseline, color, tabular);
    }

    fn text_at(&self, pm: &mut Pixmap, text: &str, w: Weight, size: f32, center: f32, baseline: f32, color: Color, tabular: bool) {
        let x = center - self.width(text, w, size, tabular) / 2.0;
        self.draw_text(pm, text, w, size, x, baseline + 2.0, Color::from_rgba8(0, 0, 0, 140), tabular);
        self.draw_text(pm, text, w, size, x, baseline, color, tabular);
    }

    fn draw_text(&self, pm: &mut Pixmap, text: &str, w: Weight, size: f32, x: f32, baseline: f32, color: Color, tabular: bool) {
        let (font, scale) = (self.font(w), PxScale::from(size));
        let (width, height) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        let [sr, sg, sb] = [color.red(), color.green(), color.blue()].map(|v| v * 255.0);
        let mut pen = x;
        for ch in text.chars() {
            // A narrow digit sits in the middle of its equal-width cell.
            let cell = self.advance(font, scale, ch, tabular);
            let inset = (cell - font.as_scaled(scale).h_advance(font.glyph_id(ch))) / 2.0;
            let glyph = font.glyph_id(ch).with_scale_and_position(scale, point(pen + inset, baseline));
            pen += cell;
            let Some(outlined) = font.outline_glyph(glyph) else { continue };
            let b = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let (px, py) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                if px < 0 || py < 0 || px >= width || py >= height {
                    return;
                }
                // Overlapping contours (the variable font's "4") give coverage above 1.
                let a = cov.min(1.0) * color.alpha();
                let i = ((py * width + px) * 4) as usize;
                let px_data = &mut data[i..i + 4];
                px_data[0] = (sr * a + px_data[0] as f32 * (1.0 - a)) as u8;
                px_data[1] = (sg * a + px_data[1] as f32 * (1.0 - a)) as u8;
                px_data[2] = (sb * a + px_data[2] as f32 * (1.0 - a)) as u8;
                px_data[3] = (255.0 * a + px_data[3] as f32 * (1.0 - a)) as u8;
            });
        }
    }
}

impl PlayView<'_> {
    fn title_or_dash(&self) -> String {
        if self.title.is_empty() { "—".into() } else { self.title.to_string() }
    }
}

fn fmt_time(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn long_date(d: &NaiveDateTime) -> String {
    d.format("%A %-d %B").to_string()
}

fn clock_background() -> Pixmap {
    let mut pm = Pixmap::new(SIZE, SIZE).expect("dimensions > 0");
    for (i, px) in pm.data_mut().chunks_exact_mut(4).enumerate() {
        let t = (i as u32 / SIZE) as f32 / SIZE as f32;
        let mix = |a: f32, b: f32| (a + (b - a) * t) as u8;
        px.copy_from_slice(&[mix(22.0, 8.0), mix(21.0, 8.0), mix(32.0, 12.0), 255]);
    }
    pm
}

/// Two beamed eighth notes, about 100×100, centred at (C, `cy`).
fn draw_note(pm: &mut Pixmap, cy: f32) {
    // Opaque, so the overlapping parts do not show.
    let color = paint(Color::from_rgba8(180, 180, 188, 255));
    let mut fill = |path: Path| pm.fill_path(&path, &color, FillRule::Winding, Transform::identity(), None);
    for (x, y) in [(C - 52.0, cy + 22.0), (C + 18.0, cy + 10.0)] {
        fill(PathBuilder::from_oval(Rect::from_xywh(x, y, 34.0, 28.0).expect("note head")).expect("oval"));
    }
    // Stems and the beam joining them, as one outline.
    let mut pb = PathBuilder::new();
    pb.move_to(C - 27.0, cy - 38.0);
    pb.line_to(C + 52.0, cy - 50.0);
    pb.line_to(C + 52.0, cy + 24.0);
    pb.line_to(C + 43.0, cy + 24.0);
    pb.line_to(C + 43.0, cy - 27.0);
    pb.line_to(C - 18.0, cy - 17.7);
    pb.line_to(C - 18.0, cy + 36.0);
    pb.line_to(C - 27.0, cy + 36.0);
    pb.close();
    fill(pb.finish().expect("beam"));
}

/// Page indicator: a pill for the current page, small dots for the others.
fn draw_dots(pm: &mut Pixmap, current: usize, count: usize) {
    const DOT: f32 = 9.0;
    const PILL: f32 = 24.0;
    const GAP: f32 = 9.0;
    let mut x = C - (PILL + (count.saturating_sub(1)) as f32 * (DOT + GAP)) / 2.0;
    for i in 0..count {
        let (w, alpha) = if i == current { (PILL, 255) } else { (DOT, 100) };
        let shape = rounded_rect(x, 424.0, w, DOT, DOT / 2.0);
        pm.fill_path(&shape, &paint(Color::from_rgba8(255, 255, 255, alpha)), FillRule::Winding, Transform::identity(), None);
        x += w + GAP;
    }
}

/// How long the speed result takes to pop in.
pub const POP: Duration = Duration::from_millis(600);

/// A switched-off screen.
pub fn blank() -> Pixmap {
    let mut pm = Pixmap::new(SIZE, SIZE).expect("dimensions > 0");
    pm.fill(Color::BLACK);
    pm
}

/// A short slide with a fade from one page to the next; `t` goes 0..1, `direction` is ±1.
pub fn transition(from: &Pixmap, to: &Pixmap, t: f32, direction: f32) -> Pixmap {
    const SLIDE: f32 = 48.0;
    let t = t.clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    let mut pm = Pixmap::new(SIZE, SIZE).expect("dimensions > 0");
    pm.fill(Color::BLACK);
    for (frame, offset, opacity) in [(from, -eased, 1.0 - eased), (to, 1.0 - eased, eased)] {
        let paint = PixmapPaint { opacity, quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
        let shift = Transform::from_translate(direction * SLIDE * offset, 0.0);
        pm.draw_pixmap(0, 0, frame.as_ref(), &paint, shift, None);
    }
    mask_circle(&mut pm);
    pm
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

fn grey() -> Color {
    Color::from_rgba8(255, 255, 255, 185)
}

fn fmt_temp(t: Option<f32>) -> String {
    t.map_or("—".into(), |t| format!("{t:.0}°"))
}

fn fmt_load(l: Option<f32>) -> String {
    l.map_or("—".into(), |l| format!("{l:.0} %"))
}

fn fmt_ram(s: &PcStats) -> String {
    let gib = |b: u64| b as f64 / (1u64 << 30) as f64;
    format!("RAM {} of {:.0} GB", format!("{:.1}", gib(s.ram_used)), gib(s.ram_total))
}

fn ram_fraction(s: &PcStats) -> f32 {
    if s.ram_total == 0 { 0.0 } else { s.ram_used as f32 / s.ram_total as f32 }
}

/// Rounded progress bar.
fn bar(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, frac: f32, color: Color) {
    let mut fill = |w: f32, color: Color| {
        pm.fill_path(&rounded_rect(x, y, w, h, h / 2.0), &paint(color), FillRule::Winding, Transform::identity(), None);
    };
    fill(w, Color::from_rgba8(255, 255, 255, 26));
    if frac >= 0.005 {
        fill((w * frac.min(1.0)).max(h), color);
    }
}

fn line_between(pm: &mut Pixmap, a: (f32, f32), b: (f32, f32), color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(a.0, a.1);
    pb.line_to(b.0, b.1);
    stroke(pm, &pb.finish().expect("line"), color, width, LineCap::Round);
}

fn vertical_gradient(pm: &mut Pixmap, top: [u8; 3], bottom: [u8; 3]) {
    for (i, px) in pm.data_mut().chunks_exact_mut(4).enumerate() {
        let t = (i as u32 / SIZE) as f32 / SIZE as f32;
        let mix = |c: usize| (top[c] as f32 + (bottom[c] as f32 - top[c] as f32) * t) as u8;
        px.copy_from_slice(&[mix(0), mix(1), mix(2), 255]);
    }
}

/// Local time of a reset, with the weekday for the weekly limit.
fn fmt_reset(unix: u64, with_day: bool, twelve_hour: bool) -> String {
    let Some(t) = chrono::DateTime::from_timestamp(unix as i64, 0) else { return "—".into() };
    let t = t.with_timezone(&chrono::Local);
    let time = t.format(if twelve_hour { "%-I:%M %p" } else { "%H:%M" }).to_string();
    if !with_day {
        return time;
    }
    format!("{} {time}", t.format("%a"))
}

/// Ring with a dim track and a coloured arc.
fn draw_gauge(pm: &mut Pixmap, radius: f32, frac: f32, color: Color) {
    const WIDTH: f32 = 9.0;
    let track = PathBuilder::from_circle(C, C, radius).expect("circle");
    stroke(pm, &track, Color::from_rgba8(255, 255, 255, 30), WIDTH, LineCap::Butt);
    if frac < 0.005 {
        return;
    }
    let Some(arc) = arc_path(radius, frac.min(1.0)) else { return };
    stroke(pm, &arc, with_alpha(color, 0.18), WIDTH + 8.0, LineCap::Round);
    stroke(pm, &arc, color, WIDTH, LineCap::Round);
}

/// Point at `frac` of a full turn from 12 o'clock.
fn polar(frac: f32, radius: f32) -> (f32, f32) {
    let a = (frac * 360.0 - 90.0).to_radians();
    (C + radius * a.cos(), C + radius * a.sin())
}

/// Radial line: a tick or a clock hand (negative `from` reaches past the centre).
fn line(pm: &mut Pixmap, frac: f32, from: f32, to: f32, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    let (a, b) = (polar(frac, from), polar(frac, to));
    pb.move_to(a.0, a.1);
    pb.line_to(b.0, b.1);
    stroke(pm, &pb.finish().expect("line"), color, width, LineCap::Round);
}

// ---------------------------------------------------------------- shapes

fn paint(color: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color);
    p.anti_alias = true;
    p
}

fn stroke(pm: &mut Pixmap, path: &Path, color: Color, width: f32, cap: LineCap) {
    let s = Stroke { width, line_cap: cap, line_join: LineJoin::Round, ..Stroke::default() };
    pm.stroke_path(path, &paint(color), &s, Transform::identity(), None);
}

fn with_alpha(c: Color, a: f32) -> Color {
    Color::from_rgba(c.red(), c.green(), c.blue(), (c.alpha() * a).clamp(0.0, 1.0)).unwrap()
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let k = 0.552_284_75 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish().expect("valid path")
}

/// Arc from 12 o'clock clockwise, `frac` 0..1.
fn arc_path(radius: f32, frac: f32) -> Option<Path> {
    Some(arc_at(C, C, radius, 0.0, frac))
}

/// Arc around the display centre between two fractions of a turn, in either direction.
fn span(radius: f32, from: f32, to: f32) -> Path {
    arc_at(C, C, radius, from, to)
}

fn arc_at(cx: f32, cy: f32, radius: f32, from: f32, to: f32) -> Path {
    let steps = (((to - from).abs() * 480.0).ceil() as usize).max(2);
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let a = ((from + (to - from) * i as f32 / steps as f32) * 360.0 - 90.0).to_radians();
        let (x, y) = (cx + radius * a.cos(), cy + radius * a.sin());
        if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
    }
    pb.finish().expect("arc")
}

fn draw_ring(pm: &mut Pixmap, frac: f32, accent: Color, playing: bool) {
    let accent = if playing { accent } else { with_alpha(accent, 0.55) };
    // Dark underlay: separates the ring from any background colour.
    stroke(pm, &PathBuilder::from_circle(C, C, RING_R).unwrap(), Color::from_rgba8(0, 0, 0, 80), RING_W + 8.0, LineCap::Butt);
    // Track
    stroke(pm, &PathBuilder::from_circle(C, C, RING_R).unwrap(), Color::from_rgba8(255, 255, 255, 46), RING_W, LineCap::Butt);
    if frac < 0.002 {
        return;
    }
    let Some(arc) = arc_path(RING_R, frac) else { return };
    // Glow: several wider translucent strokes under the sharp one.
    for (extra, alpha) in [(16.0, 0.08), (10.0, 0.12), (5.0, 0.2)] {
        stroke(pm, &arc, with_alpha(accent, alpha), RING_W + extra, LineCap::Round);
    }
    stroke(pm, &arc, accent, RING_W, LineCap::Round);
}

/// Soft dark gradient under the text block, so white text stays readable on any cover.
fn draw_scrim(pm: &mut Pixmap) {
    let top = 255.0;
    let stops = vec![
        GradientStop::new(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.0).unwrap()),
        GradientStop::new(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.42).unwrap()),
    ];
    let Some(shader) = LinearGradient::new(
        Point::from_xy(0.0, top),
        Point::from_xy(0.0, 345.0),
        stops,
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    let mut p = Paint::default();
    p.shader = shader;
    if let Some(rect) = Rect::from_xywh(0.0, top, SIZE as f32, SIZE as f32 - top) {
        pm.fill_rect(rect, &p, Transform::identity(), None);
    }
}

fn draw_cover(pm: &mut Pixmap, theme: &Theme, playing: bool) {
    let (x, y, s) = (COVER_X, COVER_Y, COVER_SIZE as f32);
    // Shadow
    for (grow, alpha) in [(14.0, 0.05), (9.0, 0.07), (5.0, 0.09), (2.0, 0.12)] {
        let shadow = rounded_rect(x - grow, y - grow + 8.0, s + 2.0 * grow, s + 2.0 * grow, COVER_RADIUS + grow);
        pm.fill_path(&shadow, &paint(Color::from_rgba(0.0, 0.0, 0.0, alpha).unwrap()), FillRule::Winding, Transform::identity(), None);
    }
    let shape = rounded_rect(x, y, s, s, COVER_RADIUS);
    match &theme.cover {
        Some(cover) => {
            let mut p = Paint::default();
            p.anti_alias = true;
            p.shader = Pattern::new(cover.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, Transform::from_translate(x, y));
            pm.fill_path(&shape, &p, FillRule::Winding, Transform::identity(), None);
        }
        None => {
            let [r, g, b] = theme.accent;
            pm.fill_path(&shape, &paint(Color::from_rgba8(r, g, b, 90)), FillRule::Winding, Transform::identity(), None);
            // simple music note
            let white = Color::from_rgba8(255, 255, 255, 200);
            let note = PathBuilder::from_circle(x + s * 0.40, y + s * 0.70, s * 0.10).unwrap();
            pm.fill_path(&note, &paint(white), FillRule::Winding, Transform::identity(), None);
            let stem = rounded_rect(x + s * 0.47, y + s * 0.26, s * 0.045, s * 0.46, 2.0);
            pm.fill_path(&stem, &paint(white), FillRule::Winding, Transform::identity(), None);
        }
    }
    if !playing {
        pm.fill_path(&shape, &paint(Color::from_rgba(0.0, 0.0, 0.0, 0.5).unwrap()), FillRule::Winding, Transform::identity(), None);
        let white = paint(Color::from_rgba8(255, 255, 255, 235));
        let (bw, bh, gap) = (16.0, 56.0, 14.0);
        for dx in [-(gap / 2.0 + bw), gap / 2.0] {
            let bar = rounded_rect(C + dx, y + s / 2.0 - bh / 2.0, bw, bh, 4.0);
            pm.fill_path(&bar, &white, FillRule::Winding, Transform::identity(), None);
        }
    }
}

/// Black outside the display circle (there is a bezel there anyway; also shrinks the JPEG).
fn mask_circle(pm: &mut Pixmap) {
    let w = pm.width() as i32;
    let r2 = (C * C) as i32;
    let c = C as i32;
    for (i, px) in pm.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i as i32 % w - c, i as i32 / w - c);
        if x * x + y * y > r2 {
            px.copy_from_slice(&[0, 0, 0, 255]);
        }
    }
}

// ---------------------------------------------------------------- output

/// Baseline JPEG with 4:2:0 chroma subsampling (like Pillow in the original app; the display
/// will not show any other format), optionally rotated by a multiple of 90°.
pub fn encode_jpeg(pm: &Pixmap, rotation: u16, quality: u8) -> Result<Vec<u8>> {
    let mut rgb = image::RgbImage::new(pm.width(), pm.height());
    for (dst, src) in rgb.pixels_mut().zip(pm.data().chunks_exact(4)) {
        *dst = image::Rgb([src[0], src[1], src[2]]);
    }
    let rgb = match rotation {
        90 => image::imageops::rotate90(&rgb),
        180 => image::imageops::rotate180(&rgb),
        270 => image::imageops::rotate270(&rgb),
        _ => rgb,
    };
    let mut out = Vec::with_capacity(48 * 1024);
    let mut enc = Encoder::new(&mut out, quality);
    enc.set_sampling_factor(SamplingFactor::F_2_2);
    enc.encode(rgb.as_raw(), rgb.width() as u16, rgb.height() as u16, ColorType::Rgb)
        .map_err(|e| anyhow!("JPEG: {e}"))?;
    renumber_components(&mut out);
    Ok(out)
}

/// The encoder numbers components 0,1,2; Pillow (and thus what the display has known so far) uses 1,2,3.
/// Changing the SOF0 and SOS headers leaves the image data untouched, it only unifies the format.
fn renumber_components(jpeg: &mut [u8]) {
    let mut i = 2;
    while i + 4 <= jpeg.len() && jpeg[i] == 0xFF {
        let marker = jpeg[i + 1];
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        match marker {
            0xC0 if jpeg.get(i + 9) == Some(&3) => (0..3).for_each(|c| jpeg[i + 10 + c * 3] = c as u8 + 1),
            0xDA if jpeg.get(i + 4) == Some(&3) => {
                (0..3).for_each(|c| jpeg[i + 5 + c * 2] = c as u8 + 1);
                return; // only entropy-coded data follows SOS
            }
            _ => {}
        }
        i += 2 + len;
    }
}

pub fn encode_png(pm: &Pixmap) -> Result<Vec<u8>> {
    pm.encode_png().map_err(|e| anyhow!("PNG: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_time() {
        assert_eq!(fmt_time(106_000), "1:46");
        assert_eq!(fmt_time(5_000), "0:05");
        assert_eq!(fmt_time(3_725_000), "1:02:05");
    }

    #[test]
    fn calendar() {
        let view = |hour, twelve_hour| {
            let now = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(hour, 5, 0).unwrap();
            ClockView { now, weather: None, face: ClockFace::Dial, color: [255; 3], twelve_hour }
        };
        assert_eq!((view(0, true).time(), view(0, true).half()), ("12:05".into(), Some("AM")));
        assert_eq!((view(15, true).time(), view(15, true).half()), ("3:05".into(), Some("PM")));
        assert_eq!((view(15, false).time(), view(15, false).half()), ("15:05".into(), None));
        let d = chrono::NaiveDate::from_ymd_opt(2026, 12, 22).unwrap().and_hms_opt(12, 16, 0).unwrap();
        assert_eq!(long_date(&d), "Tuesday 22 December");
    }

    #[test]
    fn long_text_gets_ellipsis() {
        let r = Renderer::new().unwrap();
        let s = r.fit(&"Very long song title ".repeat(5), Weight::Bold, 36.0, TEXT_MAX_W);
        assert!(s.ends_with('…'));
        assert!(r.width(&s, Weight::Bold, 36.0, false) <= TEXT_MAX_W);
        assert_eq!(r.fit("Oheň", Weight::Bold, 36.0, TEXT_MAX_W), "Oheň");
    }

    /// `PREVIEW=dir cargo test pc_faces` also saves the pictures.
    #[test]
    fn pc_faces_render_with_and_without_speed() {
        let r = Renderer::new().unwrap();
        let mut stats = PcStats {
            cpu: 37.0,
            cpu_temp: Some(54.0),
            gpu: Some(68.0),
            gpu_temp: Some(61.0),
            ram_used: 13 << 30,
            ram_total: 32 << 30,
            speed: None,
        };
        for face in PcFace::ALL {
            let without = r.render(&Scene::Pc(&stats, face), None);
            stats.speed = Some(Speed { down: 548.0, up: 361.0, at: std::time::Instant::now() - POP });
            let with = r.render(&Scene::Pc(&stats, face), Some((2, 5)));
            assert!(without.data() != with.data());
            if let Ok(dir) = std::env::var("PREVIEW") {
                with.save_png(format!("{dir}/pc-{face:?}.png")).unwrap();
            }
            stats.speed = None;
        }
    }

    #[test]
    fn jpeg_is_baseline_480() {
        let pm = Renderer::new().unwrap().render(&Scene::Idle { message: None }, None);
        let jpeg = encode_jpeg(&pm, 90, 88).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        assert!(!jpeg.windows(2).any(|w| w == [0xFF, 0xC2]), "progressive JPEG");
        // SOF0: precision 8, height 480, width 480, 3 components, Y sampled 2x2 (0x22) = 4:2:0
        let sof = jpeg.windows(2).position(|w| w == [0xFF, 0xC0]).expect("SOF0");
        assert_eq!(&jpeg[sof + 4..sof + 14], &[8, 0x01, 0xE0, 0x01, 0xE0, 3, 1, 0x22, 0, 2]);
        let sos = jpeg.windows(2).position(|w| w == [0xFF, 0xDA]).expect("SOS");
        assert_eq!(&jpeg[sos + 4..sos + 11], &[3, 1, 0x00, 2, 0x11, 3, 0x11]);
        assert_eq!(&jpeg[jpeg.len() - 2..], &[0xFF, 0xD9]);
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use crate::theme::Theme;

    #[test]
    #[ignore]
    fn frame_cost() {
        let img = image::open(std::env::var("COVER").unwrap()).unwrap().to_rgba8();
        let t = std::time::Instant::now();
        let theme = Theme::build("x".into(), Some(&img));
        println!("Theme::build (once per track): {:?}", t.elapsed());
        let r = Renderer::new().unwrap();
        let n = 200;
        let (mut draw, mut enc, mut size) = (std::time::Duration::ZERO, std::time::Duration::ZERO, 0);
        for i in 0..n {
            let t = std::time::Instant::now();
            let pm = r.render(&Scene::Playing(PlayView { title: "Oheň", artist: "Calin", progress_ms: 1000 * i, duration_ms: 240_000, is_playing: true, theme: &theme }), None);
            draw += t.elapsed();
            let t = std::time::Instant::now();
            size = encode_jpeg(&pm, 0, 88).unwrap().len();
            enc += t.elapsed();
        }
        println!("drawing {:?}/frame, JPEG {:?}/frame, {} kB", draw / n as u32, enc / n as u32, size / 1024);
    }
}
