//! Turns a picture or a video into what the display can store: 480×480 baseline JPEG or H.264 MP4.

use std::path::Path;
use std::process::Command;

use anyhow::{Context as _, Result, bail};
use image::imageops::FilterType;

use crate::config::config_dir;
use crate::render;

pub const IMAGE_TYPES: [&str; 5] = ["png", "jpg", "jpeg", "bmp", "webp"];
pub const VIDEO_TYPES: [&str; 6] = ["mp4", "mov", "mkv", "webm", "avi", "gif"];
const MAX_BYTES: u64 = 100 * 1024 * 1024;

/// Returns the extension on the device and the file contents, rotated for the mounting.
pub fn prepare(path: &Path, rotation: u16) -> Result<(&'static str, Vec<u8>)> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if IMAGE_TYPES.contains(&ext.as_str()) {
        Ok(("jpg", picture(path, rotation)?))
    } else if VIDEO_TYPES.contains(&ext.as_str()) {
        Ok(("mp4", video(path, rotation)?))
    } else {
        bail!("Unsupported file type: .{ext}")
    }
}

fn picture(path: &Path, rotation: u16) -> Result<Vec<u8>> {
    let img = image::open(path).context("Cannot open the picture")?;
    let img = img.resize_to_fill(480, 480, FilterType::Lanczos3).to_rgba8();
    let mut pm = tiny_skia::Pixmap::new(480, 480).context("pixmap")?;
    for (dst, src) in pm.data_mut().chunks_exact_mut(4).zip(img.pixels()) {
        // Transparent parts become black.
        let a = src[3] as u32;
        for c in 0..3 {
            dst[c] = (src[c] as u32 * a / 255) as u8;
        }
        dst[3] = 255;
    }
    render::encode_jpeg(&pm, rotation, 92)
}

fn ffmpeg() -> Command {
    #[cfg_attr(unix, allow(unused_mut))]
    let mut c = Command::new("ffmpeg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn video(path: &Path, rotation: u16) -> Result<Vec<u8>> {
    let mut filter = "scale=480:480:force_original_aspect_ratio=increase,crop=480:480".to_string();
    filter += match rotation {
        90 => ",transpose=1",
        180 => ",hflip,vflip",
        270 => ",transpose=2",
        _ => "",
    };
    // Not in the shared temp directory, where another user could plant a link under this name.
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("convert-{}.mp4", std::process::id()));
    let mut error = String::new();
    // Distributions without x264 ship OpenH264.
    for encoder in ["libx264", "libopenh264"] {
        let mut cmd = ffmpeg();
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-t", "60", "-i"])
            .arg(path)
            .args(["-an", "-vf", &filter, "-r", "30", "-pix_fmt", "yuv420p", "-b:v", "2M", "-c:v", encoder]);
        cmd.args(["-profile:v", if encoder == "libx264" { "baseline" } else { "constrained_baseline" }]);
        let result = cmd.arg(&out).output().context("Videos need ffmpeg to be installed")?;
        if result.status.success() {
            let size = std::fs::metadata(&out)?.len();
            let data = if size <= MAX_BYTES { std::fs::read(&out).map_err(Into::into) } else { Err(anyhow::anyhow!("The video is too large")) };
            let _ = std::fs::remove_file(&out);
            return data;
        }
        error = String::from_utf8_lossy(&result.stderr).lines().last().unwrap_or("").to_string();
    }
    let _ = std::fs::remove_file(&out);
    bail!("ffmpeg could not convert the video: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_and_video_are_converted() {
        let dir = std::env::temp_dir().join(format!("hexctrl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a.png");
        image::RgbImage::from_pixel(640, 360, image::Rgb([200, 40, 40])).save(&png).unwrap();
        let (ext, data) = prepare(&png, 90).unwrap();
        assert_eq!((ext, &data[..2]), ("jpg", &[0xFF, 0xD8][..]));
        // Video only where ffmpeg is installed.
        let gif = dir.join("a.gif");
        image::RgbImage::from_pixel(64, 48, image::Rgb([0, 200, 0])).save(&gif).unwrap();
        if ffmpeg().arg("-version").output().is_ok() {
            let (ext, data) = prepare(&gif, 270).unwrap();
            assert_eq!(ext, "mp4");
            assert_eq!(&data[4..8], b"ftyp");
        }
        assert!(prepare(&dir.join("a.txt"), 0).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
