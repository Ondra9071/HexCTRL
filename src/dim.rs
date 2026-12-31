//! When the display should be dimmed: at night and while the computer is locked.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::config::Settings;

/// Whether `hour` lies between `from` and `to`, which may wrap around midnight.
pub fn is_night(hour: u8, from: u8, to: u8) -> bool {
    if from <= to { (from..to).contains(&hour) } else { hour >= from || hour < to }
}

/// Background thread keeping track of the lock screen, only while the setting asks for it.
pub fn watch_lock(settings: Arc<Mutex<Settings>>) -> Arc<AtomicBool> {
    let locked = Arc::new(AtomicBool::new(false));
    let shared = locked.clone();
    std::thread::spawn(move || {
        let mut before = false;
        loop {
            let now = settings.lock().unwrap().dim_on_lock && is_locked();
            // Twice in a row, so that a short permission prompt on Windows does not count.
            shared.store(now && before, Ordering::Relaxed);
            before = now;
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    locked
}

/// Asks logind, which KDE and GNOME keep informed.
#[cfg(unix)]
fn is_locked() -> bool {
    fn loginctl(args: &[&str]) -> Option<String> {
        let out = std::process::Command::new("loginctl").args(args).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
    }
    let session = std::env::var("XDG_SESSION_ID").ok().or_else(|| {
        let user = std::env::var("USER").ok()?;
        loginctl(&["show-user", &user, "-p", "Display", "--value"])
    });
    session.and_then(|id| loginctl(&["show-session", &id, "-p", "LockedHint", "--value"])).is_some_and(|v| v == "yes")
}

/// The input desktop cannot be opened while the lock screen is shown.
#[cfg(windows)]
fn is_locked() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_SWITCHDESKTOP, OpenInputDesktop};
    // SAFETY: no pointers are passed; a returned handle is closed right away.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if desktop.is_null() {
            return true;
        }
        CloseDesktop(desktop);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_may_wrap_around_midnight() {
        assert!(is_night(23, 22, 7) && is_night(0, 22, 7) && is_night(6, 22, 7));
        assert!(!is_night(7, 22, 7) && !is_night(12, 22, 7));
        assert!(is_night(2, 1, 5) && !is_night(5, 1, 5));
        assert!(!is_night(3, 3, 3));
    }
}
