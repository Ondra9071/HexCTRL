//! Windows: the built-in HID driver (no driver installation needed).

use std::sync::mpsc::Receiver;
use std::time::Duration;

use anyhow::{Result, anyhow};

use super::hid_windows::{self, HidDevice};
use super::REPORT_SIZE;

pub struct Transport {
    hid: HidDevice,
    responses: Receiver<Vec<u8>>,
}

impl Transport {
    pub fn open() -> Result<Self> {
        let path = hid_windows::device_paths()
            .into_iter()
            .find(|p| {
                let p = p.to_ascii_lowercase();
                p.contains("vid_2516&pid_0222") && p.contains("mi_00")
            })
            .ok_or_else(|| anyhow!("Display 2516:0222 not found"))?;
        let (hid, responses) = HidDevice::open(&path, REPORT_SIZE)
            .map_err(|e| anyhow!("Cannot open the display (is MasterCTRL running?): {e}"))?;
        hid.set_output_report(&[0x02, 0x04]).map_err(|e| anyhow!("Handshake failed: {e}"))?;
        Ok(Self { hid, responses })
    }

    pub fn write(&self, report: &[u8]) -> Result<()> {
        self.hid.write(report).map_err(|e| anyhow!("USB write failed: {e}"))
    }

    /// Next input report, if one arrives in time.
    pub fn read(&self, timeout: Duration) -> Option<Vec<u8>> {
        self.responses.recv_timeout(timeout).ok()
    }
}
