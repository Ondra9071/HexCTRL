//! Background sampling for the PC and Claude pages.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::claude::{self, Usage};
use crate::config::{PageKind, Settings};
use crate::speedtest::Speed;

#[derive(Default, Clone)]
pub struct PcStats {
    /// Percent, 0..100.
    pub cpu: f32,
    pub cpu_temp: Option<f32>,
    pub gpu: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub ram_used: u64,
    pub ram_total: u64,
    /// Filled in by the engine once the first measurement is done.
    pub speed: Option<Speed>,
}

#[derive(Default, Clone)]
pub struct Monitor {
    pub pc: PcStats,
    /// `None` until first checked.
    pub claude_running: Option<bool>,
    pub claude: Option<Usage>,
}

/// Claude Code is running (the desktop app of the same name does not count).
fn claude_running(system: &mut System) -> bool {
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet)
            .without_tasks(),
    );
    system.processes().values().any(|p| {
        let name = p.name().to_string_lossy();
        let exe = p.exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let desktop_app = exe.contains("AnthropicClaude") || exe.contains("WindowsApps");
        (name == "claude" || name.eq_ignore_ascii_case("claude.exe")) && !desktop_app
            // Installed through npm it runs under node.
            || name.starts_with("node") && p.cmd().iter().any(|a| a.to_string_lossy().contains("claude-code"))
    })
}

pub fn spawn(settings: Arc<Mutex<Settings>>) -> Arc<Mutex<Monitor>> {
    let out = Arc::new(Mutex::new(Monitor::default()));
    let shared = out.clone();
    std::thread::spawn(move || {
        let Ok(mut system) = System::new() else {
            log::warn!("System statistics are not available here");
            return;
        };
        let mut sensors = sensors::Sensors::default();
        loop {
            let enabled = |kind| settings.lock().unwrap().pages.iter().any(|p| p.kind == kind && p.enabled);
            if enabled(PageKind::Pc) {
                system.refresh_cpu_usage();
                system.refresh_memory();
                let (cpu_temp, gpu, gpu_temp) = sensors.read();
                shared.lock().unwrap().pc = PcStats {
                    cpu: system.global_cpu_usage(),
                    cpu_temp,
                    gpu,
                    gpu_temp,
                    ram_used: system.used_memory(),
                    ram_total: system.total_memory(),
                    speed: None,
                };
            }
            if enabled(PageKind::Claude) {
                let running = claude_running(&mut system);
                let usage = claude::load();
                let mut m = shared.lock().unwrap();
                m.claude_running = Some(running);
                m.claude = usage;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    out
}

/// NVIDIA cards on both systems, through the tool that comes with the driver.
fn nvidia() -> Option<(Option<f32>, Option<f32>)> {
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args(["--query-gpu=utilization.gpu,temperature.gpu", "--format=csv,noheader,nounits"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().ok().filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut fields = text.lines().next()?.split(',').map(|v| v.trim().parse().ok());
    Some((fields.next()?, fields.next()?))
}

#[cfg(unix)]
mod sensors {
    use std::fs;
    use std::path::{Path, PathBuf};

    #[derive(Default)]
    pub struct Sensors {
        found: bool,
        cpu: Option<PathBuf>,
        /// hwmon directory of the AMD card with the most memory.
        amd: Option<PathBuf>,
        nvidia: bool,
    }

    fn number(path: &Path) -> Option<f32> {
        fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    impl Sensors {
        fn find(&mut self) {
            let mut vram = -1.0;
            for dir in fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten().map(|e| e.path()) {
                match fs::read_to_string(dir.join("name")).unwrap_or_default().trim() {
                    "k10temp" | "zenpower" | "coretemp" => self.cpu = Some(dir.join("temp1_input")),
                    "amdgpu" => {
                        let size = number(&dir.join("device/mem_info_vram_total")).unwrap_or(0.0);
                        if size > vram {
                            vram = size;
                            self.amd = Some(dir);
                        }
                    }
                    _ => {}
                }
            }
            self.nvidia = self.amd.is_none() && super::nvidia().is_some();
            self.found = true;
        }

        /// (CPU °C, GPU %, GPU °C)
        pub fn read(&mut self) -> (Option<f32>, Option<f32>, Option<f32>) {
            if !self.found {
                self.find();
            }
            let cpu = self.cpu.as_deref().and_then(number).map(|v| v / 1000.0);
            if let Some(dir) = &self.amd {
                let load = number(&dir.join("device/gpu_busy_percent"));
                return (cpu, load, number(&dir.join("temp1_input")).map(|v| v / 1000.0));
            }
            let (load, temp) = if self.nvidia { super::nvidia().unwrap_or_default() } else { (None, None) };
            (cpu, load, temp)
        }
    }
}

/// Windows has no driverless CPU temperature, so only NVIDIA values are available.
#[cfg(windows)]
mod sensors {
    #[derive(Default)]
    pub struct Sensors {
        no_nvidia: bool,
    }

    impl Sensors {
        pub fn read(&mut self) -> (Option<f32>, Option<f32>, Option<f32>) {
            if self.no_nvidia {
                return (None, None, None);
            }
            match super::nvidia() {
                Some((load, temp)) => (None, load, temp),
                None => {
                    self.no_nvidia = true;
                    (None, None, None)
                }
            }
        }
    }
}
