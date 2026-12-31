//! Which page is on the display: manual switching and the automatic jump to the music page.

use std::time::{Duration, Instant};

use crate::config::{PageKind, PageSetting};

const GAP: Duration = Duration::from_secs(5);

pub struct Pages {
    order: Vec<PageKind>,
    current: PageKind,
    /// Page to go back to after an automatic jump.
    return_to: Option<PageKind>,
    last_played: Option<Instant>,
    /// Time of the last manual switch, for the page dots.
    pub switched_at: Option<Instant>,
}

impl Pages {
    /// Starts on `default`, or on the first enabled page if that one is off.
    pub fn new(settings: &[PageSetting], default: PageKind) -> Self {
        let order = enabled(settings);
        let current = if order.contains(&default) { default } else { order[0] };
        Self { order, current, return_to: None, last_played: None, switched_at: None }
    }

    /// `locked` is a page that has nothing to show right now and is skipped.
    pub fn configure(&mut self, settings: &[PageSetting], locked: Option<PageKind>) {
        self.order = enabled(settings);
        self.order.retain(|p| Some(*p) != locked);
        if self.order.is_empty() {
            self.order.push(PageKind::Clock);
        }
        if !self.order.contains(&self.current) {
            self.current = self.order[0];
            self.return_to = None;
        }
    }

    pub fn current(&self) -> PageKind {
        self.current
    }

    /// Position of the current page and number of pages.
    pub fn position(&self) -> (usize, usize) {
        (self.order.iter().position(|p| *p == self.current).unwrap_or(0), self.order.len())
    }

    /// Moves by `delta` pages, wrapping around.
    pub fn step(&mut self, delta: isize, now: Instant) {
        let (i, n) = self.position();
        self.current = self.order[(i as isize + delta).rem_euclid(n as isize) as usize];
        self.return_to = None;
        self.switched_at = Some(now);
    }

    /// Jumps to a given page, if it is enabled.
    pub fn show(&mut self, page: PageKind, now: Instant) {
        if self.order.contains(&page) && page != self.current {
            self.current = page;
            self.return_to = None;
            self.switched_at = Some(now);
        }
    }

    pub fn playback(&mut self, playing: bool, auto: bool, return_after: Duration, now: Instant) {
        let silence = self.last_played.map(|t| now.duration_since(t));
        if playing {
            self.last_played = Some(now);
            // A short gap between tracks or while seeking is not a new start.
            let started = silence.is_none_or(|s| s > GAP);
            if started && auto && self.current != PageKind::Music && self.order.contains(&PageKind::Music) {
                self.return_to = Some(self.current);
                self.current = PageKind::Music;
                self.switched_at = Some(now);
            }
        } else if silence.is_none_or(|s| s >= return_after)
            && let Some(back) = self.return_to.take()
            && self.order.contains(&back)
        {
            self.current = back;
            self.switched_at = Some(now);
        }
    }
}

fn enabled(settings: &[PageSetting]) -> Vec<PageKind> {
    let v: Vec<_> = settings.iter().filter(|p| p.enabled).map(|p| p.kind).collect();
    if v.is_empty() { vec![PageKind::Clock] } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Pages {
        Pages::new(&PageKind::ALL.map(|kind| PageSetting { kind, enabled: true }), PageKind::Clock)
    }

    const WAIT: Duration = Duration::from_secs(30);

    #[test]
    fn music_opens_its_page_and_silence_returns() {
        let (mut p, t) = (pages(), Instant::now());
        p.playback(true, true, WAIT, t);
        assert_eq!(p.current(), PageKind::Music);
        p.playback(false, true, WAIT, t + Duration::from_secs(1));
        assert_eq!(p.current(), PageKind::Music);
        p.playback(false, true, WAIT, t + Duration::from_secs(32));
        assert_eq!(p.current(), PageKind::Clock);
    }

    #[test]
    fn manual_switch_wins_while_music_plays() {
        let (mut p, t) = (pages(), Instant::now());
        p.playback(true, true, WAIT, t);
        p.step(-1, t);
        p.playback(true, true, WAIT, t + Duration::from_secs(5));
        assert_eq!(p.current(), PageKind::Clock);
    }

    #[test]
    fn starts_on_the_default_page_if_it_is_enabled() {
        let mut settings = PageKind::ALL.map(|kind| PageSetting { kind, enabled: true });
        assert_eq!(Pages::new(&settings, PageKind::Pc).current(), PageKind::Pc);
        settings[2].enabled = false;
        assert_eq!(Pages::new(&settings, PageKind::Pc).current(), PageKind::Clock);
    }

    #[test]
    fn locked_page_is_skipped() {
        let (mut p, t) = (pages(), Instant::now());
        let settings = PageKind::ALL.map(|kind| PageSetting { kind, enabled: true });
        p.show(PageKind::Claude, t);
        p.configure(&settings, Some(PageKind::Claude));
        assert_eq!(p.current(), PageKind::Clock);
        assert_eq!(p.position().1, 4);
        p.show(PageKind::Claude, t);
        assert_eq!(p.current(), PageKind::Clock);
    }

    #[test]
    fn stepping_wraps() {
        let (mut p, t) = (pages(), Instant::now());
        p.step(-1, t);
        assert_eq!(p.current(), PageKind::Media);
        p.step(1, t);
        assert_eq!(p.current(), PageKind::Clock);
    }
}
