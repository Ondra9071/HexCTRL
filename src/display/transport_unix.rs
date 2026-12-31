//! Linux: libusb on interface 0 (interrupt OUT 0x01 / IN 0x81).

use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use rusb::{Context, DeviceHandle, Direction, TransferType, UsbContext};

use super::{PID, REPORT_SIZE, VID};

const INTERFACE: u8 = 0;
const TIMEOUT: Duration = Duration::from_millis(1000);

fn describe(err: rusb::Error) -> String {
    match err {
        rusb::Error::Access => "No USB permission – install the udev rule (see README)".into(),
        rusb::Error::Busy => "Another program is using the display (is MasterCTRL running?)".into(),
        rusb::Error::NoDevice => "The display was unplugged or is restarting".into(),
        other => format!("USB error: {other}"),
    }
}

pub struct Transport {
    handle: DeviceHandle<Context>,
    ep_out: u8,
    ep_in: Option<u8>,
}

impl Transport {
    pub fn open() -> Result<Self> {
        let ctx = Context::new().map_err(|e| anyhow!(describe(e)))?;
        let device = ctx
            .devices()
            .map_err(|e| anyhow!(describe(e)))?
            .iter()
            .find(|d| d.device_descriptor().is_ok_and(|dd| dd.vendor_id() == VID && dd.product_id() == PID))
            .ok_or_else(|| anyhow!("Display {VID:04x}:{PID:04x} not found"))?;
        let handle = device.open().map_err(|e| anyhow!(describe(e)))?;
        // Libusb detaches the kernel driver on claim and reattaches it on release.
        let _ = handle.set_auto_detach_kernel_driver(true);
        handle.claim_interface(INTERFACE).map_err(|e| anyhow!(describe(e)))?;

        let config = device.active_config_descriptor().map_err(|e| anyhow!(describe(e)))?;
        let (mut ep_out, mut ep_in) = (None, None);
        for desc in config.interfaces().flat_map(|i| i.descriptors()) {
            if desc.interface_number() != INTERFACE {
                continue;
            }
            for ep in desc.endpoint_descriptors().filter(|e| e.transfer_type() == TransferType::Interrupt) {
                match ep.direction() {
                    Direction::Out => ep_out = ep_out.or(Some(ep.address())),
                    Direction::In => ep_in = ep_in.or(Some(ep.address())),
                }
            }
        }
        let t = Self { handle, ep_out: ep_out.context("No interrupt OUT endpoint")?, ep_in };
        // bmRequestType 0x21, SET_REPORT, wValue = Output report 0x02: enables the host protocol.
        t.handle
            .write_control(0x21, 0x09, 0x0202, INTERFACE as u16, &[0x02, 0x04], TIMEOUT)
            .map_err(|e| anyhow!("Handshake failed: {}", describe(e)))?;
        Ok(t)
    }

    pub fn write(&self, report: &[u8]) -> Result<()> {
        self.handle
            .write_interrupt(self.ep_out, report, TIMEOUT)
            .map_err(|e| anyhow!("USB write failed: {}", describe(e)))?;
        Ok(())
    }

    /// Next input report, if one arrives in time.
    pub fn read(&self, timeout: Duration) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; REPORT_SIZE];
        let n = self.handle.read_interrupt(self.ep_in?, &mut buf, timeout).ok()?;
        buf.truncate(n);
        Some(buf)
    }
}
