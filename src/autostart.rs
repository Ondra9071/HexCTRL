//! "Start after login": an XDG autostart entry on Linux, the Run registry key on Windows.

use anyhow::Result;

#[cfg(unix)]
fn entry() -> Option<std::path::PathBuf> {
    directories::BaseDirs::new().map(|d| d.config_dir().join("autostart/hexctrl.desktop"))
}

#[cfg(unix)]
pub fn enabled() -> bool {
    entry().is_some_and(|p| p.exists())
}

#[cfg(unix)]
pub fn set(on: bool) -> Result<()> {
    use anyhow::Context as _;
    let path = entry().context("No home directory")?;
    if !on {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    // Inside an AppImage the running binary is a temporary mount; APPIMAGE is the real file.
    let exe = match std::env::var_os("APPIMAGE") {
        Some(p) => p.into(),
        None => std::env::current_exe()?,
    };
    let quoted = exe.display().to_string().replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%");
    std::fs::create_dir_all(path.parent().context("cesta")?)?;
    std::fs::write(
        path,
        format!("[Desktop Entry]\nType=Application\nName=HexCTRL\nExec=\"{quoted}\" --hidden\nX-GNOME-Autostart-enabled=true\n"),
    )?;
    Ok(())
}

#[cfg(windows)]
const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn reg(args: &[&str]) -> std::io::Result<bool> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Ok(std::process::Command::new("reg").args(args).creation_flags(CREATE_NO_WINDOW).output()?.status.success())
}

#[cfg(windows)]
pub fn enabled() -> bool {
    reg(&["query", KEY, "/v", "HexCTRL"]).unwrap_or(false)
}

#[cfg(windows)]
pub fn set(on: bool) -> Result<()> {
    let ok = if on {
        let value = format!("\"{}\" --hidden", std::env::current_exe()?.display());
        reg(&["add", KEY, "/v", "HexCTRL", "/t", "REG_SZ", "/d", &value, "/f"])?
    } else {
        !enabled() || reg(&["delete", KEY, "/v", "HexCTRL", "/f"])?
    };
    anyhow::ensure!(ok, "Could not write to the registry");
    Ok(())
}
