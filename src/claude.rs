//! Claude Code limits. Claude Code pipes them to its status line command, so the app
//! registers itself as that command and stores what it receives. No tokens are read.

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{config_dir, write_private};

pub const ARG: &str = "claude-statusline";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Limit {
    pub used_percentage: f32,
    /// UNIX seconds.
    pub resets_at: u64,
}

impl Limit {
    /// A window that has already reset is empty again.
    pub fn percent(&self) -> f32 {
        if self.resets_at <= now() { 0.0 } else { self.used_percentage }
    }
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
pub struct Usage {
    pub model: String,
    pub five_hour: Option<Limit>,
    pub seven_day: Option<Limit>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn data_path() -> PathBuf {
    config_dir().join("claude.json")
}

fn previous_path() -> PathBuf {
    config_dir().join("claude-previous-statusline.json")
}

fn settings_path() -> Option<PathBuf> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".claude")))?;
    Some(dir.join("settings.json"))
}

pub fn load() -> Option<Usage> {
    serde_json::from_str(&fs::read_to_string(data_path()).ok()?).ok()
}

/// Takes what is new from the status line input; a fresh session has no limits yet.
fn update(mut usage: Usage, input: &Value) -> Usage {
    if let Some(name) = input["model"]["display_name"].as_str() {
        usage.model = name.to_string();
    }
    let limit = |key: &str| Limit::deserialize(&input["rate_limits"][key]).ok();
    usage.five_hour = limit("five_hour").or(usage.five_hour);
    usage.seven_day = limit("seven_day").or(usage.seven_day);
    usage
}

/// The `claude-statusline` command: store the data, then show the user's own status line.
pub fn statusline() -> Result<()> {
    let mut input = String::new();
    std::io::stdin().take(1 << 20).read_to_string(&mut input)?;
    let value: Value = serde_json::from_str(&input).context("status line input")?;
    let usage = update(load().unwrap_or_default(), &value);

    fs::create_dir_all(config_dir())?;
    let tmp = data_path().with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(&usage)?)?;
    fs::rename(tmp, data_path())?;

    let previous: Option<Value> = fs::read_to_string(previous_path()).ok().and_then(|t| serde_json::from_str(&t).ok());
    if let Some(command) = previous.as_ref().and_then(|p| p["command"].as_str()) {
        let mut child = shell(command).stdin(Stdio::piped()).spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
        child.wait()?;
    } else {
        let mut line = usage.model.clone();
        if let Some(l) = usage.five_hour {
            line += &format!(" · 5h {:.0} %", l.percent());
        }
        if let Some(l) = usage.seven_day {
            line += &format!(" · week {:.0} %", l.percent());
        }
        println!("{line}");
    }
    Ok(())
}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", command]);
    c
}

#[cfg(windows)]
fn git_bash() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|base| ["Git/bin/bash.exe", "Programs/Git/bin/bash.exe"].map(|p| PathBuf::from(&base).join(p)))
        .find(|p| p.exists())
}

/// The same shell Claude Code would use.
#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt as _;
    let mut c = match git_bash() {
        Some(bash) => {
            let mut c = Command::new(bash);
            c.args(["-c", command]);
            c
        }
        None => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", command]);
            c
        }
    };
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// The command line Claude Code should run for us.
fn own_command() -> Result<String> {
    // Inside an AppImage the running binary is a temporary mount; APPIMAGE is the real file.
    let exe = match std::env::var_os("APPIMAGE") {
        Some(p) => PathBuf::from(p),
        None => std::env::current_exe()?,
    };
    let exe = exe.display().to_string();
    #[cfg(unix)]
    return Ok(format!("'{}' {ARG}", exe.replace('\'', r"'\''")));
    #[cfg(windows)]
    {
        let exe = exe.replace('\\', "/");
        // PowerShell needs the call operator in front of a quoted path.
        let call = if git_bash().is_some() { "" } else { "& " };
        Ok(format!("{call}\"{exe}\" {ARG}"))
    }
}

/// Points `statusLine` at us. Returns the entry that was there before, if it was not ours.
fn link_settings(settings: &mut Value, command: &str) -> Result<Option<Value>> {
    let Some(map) = settings.as_object_mut() else { bail!("settings.json is not an object") };
    let old = map.get("statusLine").cloned();
    let previous = old.clone().filter(|o| !o["command"].as_str().is_some_and(|c| c.contains(ARG)));
    let mut entry = old.filter(Value::is_object).unwrap_or_else(|| json!({}));
    entry["type"] = json!("command");
    entry["command"] = json!(command);
    map.insert("statusLine".into(), entry);
    Ok(previous)
}

fn read_settings() -> Result<(PathBuf, String, Value)> {
    let path = settings_path().context("No home directory")?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => return Err(e.into()),
    };
    let value = serde_json::from_str(&text).context("Cannot read Claude Code's settings.json, leaving it alone")?;
    Ok((path, text, value))
}

fn write_settings(path: &PathBuf, value: &Value) -> Result<()> {
    // Follow a symlinked settings file (dotfiles) instead of replacing the link.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
    // The file may hold API keys, so its permissions must not get any wider.
    write_private(&target, (serde_json::to_string_pretty(value)? + "\n").as_bytes())
}

pub fn is_linked() -> bool {
    read_settings().is_ok_and(|(_, _, v)| v["statusLine"]["command"].as_str().is_some_and(|c| c.contains(ARG)))
}

pub fn link() -> Result<()> {
    let (path, text, mut value) = read_settings()?;
    let previous = link_settings(&mut value, &own_command()?)?;
    fs::create_dir_all(config_dir())?;
    if let Some(previous) = previous {
        write_private(&previous_path(), &serde_json::to_vec(&previous)?)?;
    }
    if path.exists() {
        write_private(&path.with_extension("json.hexctrl-backup"), text.as_bytes())?;
    }
    write_settings(&path, &value)
}

/// Restores the status line that was there before.
pub fn unlink() -> Result<()> {
    let (path, _, mut value) = read_settings()?;
    // A status line the user has set up since then is left alone.
    if !value["statusLine"]["command"].as_str().is_some_and(|c| c.contains(ARG)) {
        return Ok(());
    }
    let previous: Option<Value> = fs::read_to_string(previous_path()).ok().and_then(|t| serde_json::from_str(&t).ok());
    if let Some(map) = value.as_object_mut() {
        match previous {
            Some(p) => map.insert("statusLine".into(), p),
            None => map.remove("statusLine"),
        };
    }
    write_settings(&path, &value)?;
    let _ = fs::remove_file(previous_path());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_limits_and_keeps_them_between_sessions() {
        let input = json!({"model": {"display_name": "Opus"}, "rate_limits": {
            "five_hour": {"used_percentage": 37.4, "resets_at": 4_000_000_000_u64},
            "seven_day": {"used_percentage": 16, "resets_at": 1}}});
        let usage = update(Usage::default(), &input);
        assert_eq!(usage.five_hour.unwrap().percent(), 37.4);
        assert_eq!(usage.seven_day.unwrap().percent(), 0.0);
        let fresh = update(usage.clone(), &json!({"model": {"display_name": "Sonnet"}}));
        assert_eq!(fresh.model, "Sonnet");
        assert_eq!(fresh.five_hour, usage.five_hour);
    }

    #[test]
    fn linking_keeps_other_settings_and_remembers_the_old_line() {
        let mut s = json!({"model": "opus", "statusLine": {"type": "command", "command": "mine.sh", "padding": 2}});
        let previous = link_settings(&mut s, "'/app' claude-statusline").unwrap().unwrap();
        assert_eq!(previous["command"], "mine.sh");
        assert_eq!(s["model"], "opus");
        assert_eq!(s["statusLine"]["padding"], 2);
        // Linking again must not treat our own entry as the user's.
        assert!(link_settings(&mut s, "'/new' claude-statusline").unwrap().is_none());
    }
}
