//! Client for the Cooler Master LCD (VID:PID 2516:0222), protocol from KastanEr/atmos-lcd.
//!
//!  - Handshake: HID SET_REPORT (output) `[0x02, 0x04]`, otherwise the device ignores everything.
//!  - Commands: report 0x1E, responses: report 0x20, data blocks (JPEG): report 0x1F.
//!  - Reports are 1024 bytes (ID + 1023).
//!
//! The protocol lives here, the USB access is per platform (libusb on Linux, native HID on Windows).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};

#[cfg(windows)]
#[allow(dead_code)]
mod hid_windows;
#[cfg(windows)]
#[path = "transport_windows.rs"]
mod transport;
#[cfg(unix)]
#[path = "transport_unix.rs"]
mod transport;

#[cfg(unix)]
const VID: u16 = 0x2516;
#[cfg(unix)]
const PID: u16 = 0x0222;
const REPORT_SIZE: usize = 1024;
const CHUNK_PAYLOAD: usize = 1000;
/// After ~5 s without a keepalive the device falls back to its stored media.
const KEEPALIVE_PERIOD: Duration = Duration::from_secs(4);

const REPORT_CMD: u8 = 0x1E;
const REPORT_DATA: u8 = 0x1F;

/// Builds a 1024-byte 0x1E report.
///
/// `[0x1E][0x5A][len hi][len lo][text][checksum][0x5A][pad 0]`,
/// `len = len(text) + 5`, `checksum = sum(bytes from len hi to end of text) & 0xFF`.
fn build_command(method: &str, name: &str, seq: u32, body: &str) -> Result<Vec<u8>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let text = format!(
        "{method} {name} 1\r\nSeqNumber={seq}\r\nDate={now}\r\nContentType=json\r\nContentLength={}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes();
    frame_command(&text)
}

fn frame_command(text: &[u8]) -> Result<Vec<u8>> {
    let length = text.len() + 5;
    let mut core = vec![(length >> 8) as u8, (length & 0xFF) as u8];
    core.extend_from_slice(text);
    let checksum = core.iter().fold(0u8, |a, b| a.wrapping_add(*b));

    let mut frame = vec![REPORT_CMD, 0x5A];
    frame.extend_from_slice(&core);
    frame.push(checksum);
    frame.push(0x5A);
    if frame.len() > REPORT_SIZE {
        bail!("The command is too long ({} B)", frame.len());
    }
    frame.resize(REPORT_SIZE, 0);
    Ok(frame)
}

/// Text of a 0x20 report. The firmware inserts a stray control byte every 128
/// body bytes that no length field counts, so those are skipped.
fn decode_response(r: &[u8]) -> Option<String> {
    if r.len() < 4 || r[0] != 0x20 || r[1] != 0x5A {
        return None;
    }
    let want = (u16::from_be_bytes([r[2], r[3]]) as usize).checked_sub(5)?;
    let text: Vec<u8> = r[4..].iter().copied().filter(|&b| b >= 0x20 || b == b'\r' || b == b'\n').take(want).collect();
    Some(String::from_utf8_lossy(&text).into_owned())
}

fn expect_success(reply: &str) -> Result<()> {
    if !reply.contains("\"success\"") {
        bail!("The display rejected the file: {}", reply.lines().last().unwrap_or(""));
    }
    Ok(())
}

fn parse_slots(params: &str) -> Option<Vec<bool>> {
    let (list, _) = params.split_once("\"suspendMediaActive\":[")?.1.split_once(']')?;
    Some(list.split(',').map(|v| v.trim() == "1").collect())
}

/// Splits a JPEG into 0x1F reports.
///
/// `[0]=0x1F [1]=0x5C [2..3]=payload+20 BE [4]=session [5..6]=block count
/// [7..8]=block index [9]=flag (1 realtime) [10..23]=0 [24..]=payload`
fn build_data_chunks(data: &[u8], session: u8, flag: u8) -> Vec<Vec<u8>> {
    let total = data.chunks(CHUNK_PAYLOAD).count().max(1) as u16;
    data.chunks(CHUNK_PAYLOAD)
        .enumerate()
        .map(|(index, piece)| {
            let mut report = vec![0u8; REPORT_SIZE];
            report[0] = REPORT_DATA;
            report[1] = 0x5C;
            report[2..4].copy_from_slice(&((piece.len() + 20) as u16).to_be_bytes());
            report[4] = session;
            report[5..7].copy_from_slice(&total.to_be_bytes());
            report[7..9].copy_from_slice(&(index as u16).to_be_bytes());
            report[9] = flag;
            report[24..24 + piece.len()].copy_from_slice(piece);
            report
        })
        .collect()
}

pub struct Lcd {
    usb: transport::Transport,
    seq: u32,
    session: u8,
    last_keepalive: Option<Instant>,
}

impl Lcd {
    /// Finds the display, opens it and performs the handshake.
    pub fn open() -> Result<Self> {
        Ok(Self { usb: transport::Transport::open()?, seq: 42, session: 0, last_keepalive: None })
    }

    fn command(&mut self, method: &str, name: &str, body: &str) -> Result<()> {
        let report = build_command(method, name, self.seq, body)?;
        self.seq += 1;
        self.usb.write(&report)?;
        // Read the answer so it does not pile up; its content is not needed.
        self.usb.read(Duration::from_millis(100));
        Ok(())
    }

    fn discard_pending(&self) {
        for _ in 0..64 {
            if self.usb.read(Duration::from_millis(5)).is_none() {
                break;
            }
        }
    }

    /// Writes a report and returns the text of the answer.
    fn exchange(&mut self, report: &[u8], timeout: Duration) -> Result<String> {
        self.discard_pending();
        self.usb.write(report)?;
        let answer = self.usb.read(timeout).context("The display did not answer")?;
        decode_response(&answer).context("Unreadable answer from the display")
    }

    fn request(&mut self, name: &str, body: &str) -> Result<String> {
        let report = build_command("POST", name, self.seq, body)?;
        self.seq += 1;
        // Storage commands can wait while the device writes to flash.
        self.exchange(&report, Duration::from_secs(30))
    }

    /// Which of the stored-media slots hold a file.
    pub fn slots(&mut self) -> Result<Vec<bool>> {
        let report = frame_command(b"POST param 1\r\n")?;
        let params = self.exchange(&report, Duration::from_secs(2))?;
        parse_slots(&params).context("The display did not send its slot list")
    }

    /// Removes whatever is in a slot (a slot holds either a JPEG or an MP4).
    pub fn clear_slot(&mut self, slot: usize) -> Result<()> {
        for ext in ["mp4", "jpg"] {
            self.request("delMedia", &format!("{{\"fileName\":\"suspend_{slot}.{ext}\",\"type\":\"suspend\"}}"))?;
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    /// Stores a file in a slot: `transport`, the data, then `transported`.
    pub fn store(&mut self, slot: usize, ext: &str, data: &[u8], progress: &mut dyn FnMut(f32)) -> Result<()> {
        self.clear_slot(slot)?;
        let name = format!("suspend_{slot}.{ext}");
        let announce = format!("{{\"fileName\":\"{name}\",\"fileSize\":{},\"type\":\"suspend\"}}", data.len());
        expect_success(&self.request("transport", &announce)?)?;
        std::thread::sleep(Duration::from_millis(300));
        self.session = (self.session + 1) % 60;
        let chunks = build_data_chunks(data, self.session, 0);
        for (i, chunk) in chunks.iter().enumerate() {
            self.usb.write(chunk)?;
            if i % 64 == 0 || i + 1 == chunks.len() {
                progress((i + 1) as f32 / chunks.len() as f32);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        // "AckNumber=0" without a status.
        self.usb.read(Duration::from_secs(5));
        // The original software always sends this placeholder checksum.
        expect_success(&self.request("transported", &format!("{{\"fileName\":\"{name}\",\"md5\":1111111}}"))?)
    }

    /// Leaves realtime mode, so the device plays its stored media right away.
    pub fn standby(&mut self) -> Result<()> {
        self.last_keepalive = None;
        self.command("POST", "realtimeDisplay", "{\"enable\":false}")
    }

    pub fn set_brightness(&mut self, value: u8) -> Result<()> {
        self.command("POST", "brightness", &format!("{{\"value\":{}}}", value.min(100)))
    }

    /// `STATE timestamp` + `POST realtimeDisplay`; send every ~4 s.
    fn keepalive(&mut self) -> Result<()> {
        let ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        self.command("STATE", "timestamp", &format!("{{\"timestamp\":{ms}}}"))?;
        self.command("POST", "realtimeDisplay", "{\"enable\":true}")?;
        self.last_keepalive = Some(Instant::now());
        Ok(())
    }

    /// Sends one realtime frame (baseline JPEG 480×480); handles the keepalive automatically.
    pub fn send_jpeg(&mut self, jpeg: &[u8]) -> Result<()> {
        if self.last_keepalive.is_none_or(|t| t.elapsed() >= KEEPALIVE_PERIOD) {
            self.keepalive()?;
        }
        self.session = (self.session + 1) % 60;
        for chunk in build_data_chunks(jpeg, self.session, 1) {
            self.usb.write(&chunk)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_frame_layout() {
        let f = build_command("POST", "brightness", 42, "{\"value\":1}").unwrap();
        assert_eq!(f.len(), REPORT_SIZE);
        assert_eq!(&f[..2], &[0x1E, 0x5A]);
        let text_len = ((f[2] as usize) << 8 | f[3] as usize) - 5;
        assert!(f[4..4 + text_len].starts_with(b"POST brightness 1\r\nSeqNumber=42\r\n"));
        let core = &f[2..4 + text_len];
        assert_eq!(f[4 + text_len], core.iter().fold(0u8, |a, b| a.wrapping_add(*b)));
        assert_eq!(f[5 + text_len], 0x5A);
    }

    #[test]
    fn reads_slot_list_from_a_response() {
        let text = b"1 200\r\n\r\n{\"suspendMediaActive\":[1,0,1,0,0]}";
        let mut r = vec![0x20, 0x5A];
        r.extend(((text.len() + 5) as u16).to_be_bytes());
        r.extend_from_slice(&text[..10]);
        r.push(0x07); // stray byte
        r.extend_from_slice(&text[10..]);
        r.resize(REPORT_SIZE, 0);
        let reply = decode_response(&r).unwrap();
        assert_eq!(parse_slots(&reply).unwrap(), [true, false, true, false, false]);
    }

    #[test]
    fn data_chunks_layout() {
        let data = vec![7u8; 2500];
        let chunks = build_data_chunks(&data, 9, 1);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|c| c.len() == REPORT_SIZE && c[0] == 0x1F && c[1] == 0x5C));
        assert_eq!(u16::from_be_bytes([chunks[2][2], chunks[2][3]]), 500 + 20);
        assert_eq!(u16::from_be_bytes([chunks[1][5], chunks[1][6]]), 3);
        assert_eq!(u16::from_be_bytes([chunks[1][7], chunks[1][8]]), 1);
    }
}
