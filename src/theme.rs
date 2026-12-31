//! Colour theme derived from the album cover: blurred background and accent colour.

use image::{RgbaImage, imageops, imageops::FilterType};
use tiny_skia::Pixmap;

pub const SIZE: u32 = 480;
pub const COVER_SIZE: u32 = 184;
/// Radius of the progress ring centreline (also used to check accent contrast).
pub const RING_R: f32 = 226.0;
const MIN_ACCENT_CONTRAST: f32 = 4.5;
const BG_SOFT_CAP: f32 = 0.28;
const FALLBACK_ACCENT: [u8; 3] = [29, 185, 84]; // Spotify green

pub struct Theme {
    /// URL of the cover this theme was built for (key deciding whether to rebuild it).
    pub url: String,
    pub accent: [u8; 3],
    /// 480×480 background (opaque).
    pub bg: Pixmap,
    /// Square cover of `COVER_SIZE`² pixels, if it could be downloaded.
    pub cover: Option<Pixmap>,
}

impl Theme {
    pub fn build(url: String, img: Option<&RgbaImage>) -> Self {
        match img {
            Some(img) => {
                let square = center_square(img);
                let bg = blurred_background(&square);
                // The accent comes from the same cover as the background, so it must be pushed
                // away from the background until the ring is clearly visible against it.
                let accent = ensure_contrast(accent_color(&square), ring_luminance(&bg), MIN_ACCENT_CONTRAST);
                Self {
                    url,
                    accent,
                    bg,
                    cover: Some(to_pixmap(&imageops::resize(&square, COVER_SIZE, COVER_SIZE, FilterType::Lanczos3))),
                }
            }
            None => Self { url, accent: FALLBACK_ACCENT, bg: fallback_background(), cover: None },
        }
    }
}

fn center_square(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let side = w.min(h);
    imageops::crop_imm(img, (w - side) / 2, (h - side) / 2, side, side).to_image()
}

pub fn to_pixmap(img: &RgbaImage) -> Pixmap {
    let mut pm = Pixmap::new(img.width(), img.height()).expect("dimensions > 0");
    for (dst, src) in pm.data_mut().chunks_exact_mut(4).zip(img.pixels()) {
        let a = src[3] as u32;
        for c in 0..3 {
            dst[c] = ((src[c] as u32 * a + 127) / 255) as u8; // premultiplied alpha
        }
        dst[3] = src[3];
    }
    pm
}

// ---------------------------------------------------------------- colours

fn rgb_to_hsl([r, g, b]: [u8; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Dominant "vivid" colour of the cover: k-means on a small thumbnail, share × saturation wins.
fn accent_color(square: &RgbaImage) -> [u8; 3] {
    const K: usize = 6;
    let small = imageops::resize(square, 28, 28, FilterType::Triangle);
    let px: Vec<[f32; 3]> = small.pixels().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();

    let mut centers: Vec<[f32; 3]> = (0..K).map(|i| px[i * px.len() / K]).collect();
    let mut counts = [0usize; K];
    for _ in 0..10 {
        let mut sums = [[0f32; 3]; K];
        counts = [0; K];
        for p in &px {
            let best = (0..K)
                .min_by(|&a, &b| dist2(p, &centers[a]).total_cmp(&dist2(p, &centers[b])))
                .unwrap();
            counts[best] += 1;
            for c in 0..3 {
                sums[best][c] += p[c];
            }
        }
        for k in 0..K {
            if counts[k] > 0 {
                centers[k] = sums[k].map(|v| v / counts[k] as f32);
            }
        }
    }

    let best = (0..K)
        .filter(|&k| counts[k] > 0)
        .map(|k| {
            let rgb = centers[k].map(|v| v.round() as u8);
            let (_, s, l) = rgb_to_hsl(rgb);
            // Colours that are too dark or too light make poor accents.
            let usable = (1.0 - (l - 0.5).abs() * 1.4).clamp(0.1, 1.0);
            let score = (counts[k] as f32 / px.len() as f32).sqrt() * (0.15 + s) * usable;
            (score, rgb)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0));

    let Some((_, rgb)) = best else { return FALLBACK_ACCENT };
    let (h, s, l) = rgb_to_hsl(rgb);
    if s < 0.12 {
        // Grey / black-and-white cover: neutral light accent.
        return hsl_to_rgb(h, 0.0, 0.88);
    }
    hsl_to_rgb(h, s.max(0.55), l.clamp(0.58, 0.72))
}

/// WCAG relative luminance (0 black … 1 white).
pub fn rel_lum([r, g, b]: [u8; 3]) -> f32 {
    let lin = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// WCAG contrast ratio of two relative luminances (1 … 21).
pub fn contrast(a: f32, b: f32) -> f32 {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

/// Brightness of the background under the ring: 90th percentile over the circle, so the ring
/// stays visible even over the brightest part.
fn ring_luminance(bg: &Pixmap) -> f32 {
    let c = SIZE as f32 / 2.0;
    let mut lums: Vec<f32> = (0..360)
        .map(|deg| {
            let a = (deg as f32).to_radians();
            let (x, y) = ((c + RING_R * a.cos()) as u32, (c + RING_R * a.sin()) as u32);
            let px = bg.pixel(x.min(SIZE - 1), y.min(SIZE - 1)).map(|p| p.demultiply()).unwrap();
            rel_lum([px.red(), px.green(), px.blue()])
        })
        .collect();
    lums.sort_by(f32::total_cmp);
    lums[lums.len() * 9 / 10]
}

/// Lightens the colour (keeping its hue) until it reaches `min` contrast against `bg_lum`.
fn ensure_contrast(rgb: [u8; 3], bg_lum: f32, min: f32) -> [u8; 3] {
    let (h, s, mut l) = rgb_to_hsl(rgb);
    let mut out = rgb;
    while contrast(rel_lum(out), bg_lum) < min {
        l += 0.02;
        if l > 0.96 {
            return hsl_to_rgb(h, s * 0.4, 0.96);
        }
        out = hsl_to_rgb(h, s, l);
    }
    out
}

fn dist2(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

// ---------------------------------------------------------------- background

fn blurred_background(square: &RgbaImage) -> Pixmap {
    let small = imageops::resize(square, 24, 24, FilterType::Triangle);
    let small = imageops::blur(&small, 1.2);
    let mut big = imageops::resize(&small, SIZE, SIZE, FilterType::CatmullRom);

    // Mean brightness decides how much to darken, so white text always stays readable.
    let mean_l: f32 = small.pixels().map(|p| luma(p[0], p[1], p[2])).sum::<f32>() / (small.pixels().len() as f32);
    let scale = (0.36 / mean_l.max(0.02)).clamp(0.45, 1.25);

    let half = SIZE as f32 / 2.0;
    for (x, y, p) in big.enumerate_pixels_mut() {
        let (dx, dy) = (x as f32 - half, y as f32 - half);
        let vignette = 1.0 - 0.28 * ((dx * dx + dy * dy).sqrt() / half).powi(2);
        let l = luma(p[0], p[1], p[2]);
        // Soft ceiling: bright spots of the cover must not push the background up behind the white
        // text, otherwise some covers (pale, white, yellow) become unreadable.
        let v = l * scale;
        let target = if v > BG_SOFT_CAP { BG_SOFT_CAP + (v - BG_SOFT_CAP) * 0.2 } else { v };
        let k = if l > 1e-4 { target / l } else { 1.0 };
        for c in 0..3 {
            let ch = p[c] as f32 / 255.0;
            let saturated = l + (ch - l) * 1.25;
            p[c] = (saturated * k * vignette * 255.0).clamp(0.0, 255.0) as u8;
        }
        p[3] = 255;
    }
    to_pixmap(&big)
}

fn luma(r: u8, g: u8, b: u8) -> f32 {
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

pub fn fallback_background() -> Pixmap {
    let mut img = RgbaImage::new(SIZE, SIZE);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let t = (x + y) as f32 / (2.0 * SIZE as f32);
        let (a, b) = ([16.0, 18.0, 30.0], [38.0, 24.0, 52.0]);
        for c in 0..3 {
            p[c] = (a[c] + (b[c] - a[c]) * t) as u8;
        }
        p[3] = 255;
    }
    to_pixmap(&img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(rgb: [u8; 3]) -> RgbaImage {
        RgbaImage::from_pixel(64, 64, image::Rgba([rgb[0], rgb[1], rgb[2], 255]))
    }

    #[test]
    fn red_cover_gives_reddish_accent() {
        let a = accent_color(&solid([200, 30, 30]));
        assert!(a[0] > a[1] && a[0] > a[2], "{a:?}");
    }

    #[test]
    fn grey_cover_gives_neutral_accent() {
        let a = accent_color(&solid([90, 90, 90]));
        assert!(a[0].abs_diff(a[1]) < 3 && a[1].abs_diff(a[2]) < 3, "{a:?}");
    }

    #[test]
    fn hsl_roundtrip() {
        let rgb = [120, 60, 200];
        let (h, s, l) = rgb_to_hsl(rgb);
        let back = hsl_to_rgb(h, s, l);
        assert!((0..3).all(|i| back[i].abs_diff(rgb[i]) <= 1), "{back:?}");
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;
    use image::Rgba;

    /// Covers that are problematic in practice: pale, white, yellow, grey, harsh black/white, dark, colourful.
    fn covers() -> Vec<(&'static str, RgbaImage)> {
        let solid = |c: [u8; 3]| RgbaImage::from_pixel(120, 120, Rgba([c[0], c[1], c[2], 255]));
        let mut split = RgbaImage::new(120, 120);
        for (x, _, p) in split.enumerate_pixels_mut() {
            *p = if x < 60 { Rgba([255, 255, 255, 255]) } else { Rgba([10, 10, 10, 255]) };
        }
        let mut rainbow = RgbaImage::new(120, 120);
        for (x, y, p) in rainbow.enumerate_pixels_mut() {
            let [r, g, b] = hsl_to_rgb(x as f32 * 3.0, 0.9, 0.35 + y as f32 / 300.0);
            *p = Rgba([r, g, b, 255]);
        }
        vec![
            ("white", solid([255, 255, 255])),
            ("pale yellow", solid([255, 244, 170])),
            ("pastel pink", solid([250, 200, 215])),
            ("light grey", solid([200, 200, 200])),
            ("mid grey", solid([120, 120, 120])),
            ("saturated yellow", solid([255, 215, 0])),
            ("saturated blue", solid([20, 60, 220])),
            ("near black", solid([12, 12, 14])),
            ("black/white split", split),
            ("rainbow", rainbow),
        ]
    }

    #[test]
    fn ring_and_text_stay_readable_on_any_cover() {
        for (name, img) in covers() {
            let t = Theme::build("x".into(), Some(&img));
            let ring_bg = ring_luminance(&t.bg);
            let ring = contrast(rel_lum(t.accent), ring_bg);

            // Brightest background pixels in the text block (centre, below the cover), white text on them.
            let mut lums = vec![];
            for y in (285..420).step_by(3) {
                for x in (110..370).step_by(3) {
                    let px = t.bg.pixel(x, y).unwrap().demultiply();
                    lums.push(rel_lum([px.red(), px.green(), px.blue()]));
                }
            }
            lums.sort_by(f32::total_cmp);
            let text = contrast(1.0, lums[lums.len() * 95 / 100]);
            println!("{name:18} ring {ring:5.1}:1   text {text:5.1}:1   accent {:?}", t.accent);
            assert!(ring >= 4.4, "{name}: ring contrast {ring}");
            assert!(text >= 4.5, "{name}: text contrast {text}");
        }
    }
}
