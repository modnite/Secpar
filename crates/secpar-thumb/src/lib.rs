//! Desktop preview thumbnails, shared by the Windows and Linux hosts.
//!
//! A host grabs the screen once at up to [`HD_WIDTH`] wide and encodes it per viewer:
//! * clients that ask for `thumb.sub` with `hd` get a sharp lossy WebP at that size
//!   (about 4x the pixels of the old preview in roughly 4x the bytes of the old JPEG, so it stays
//!   crisp when the client window is maximized);
//! * older clients keep getting the 320 px JPEG they understand.
//!
//! Both go out as `[0x02][image]`; the client tells the formats apart by their magic bytes.
//! A screen that did not change is not sent again until [`RESEND`] has passed, so an idle
//! desktop costs almost nothing.
use std::time::Duration;

/// Binary frame tag for a preview.
pub const TAG: u8 = 2;
/// Width the old clients expect.
pub const LEGACY_WIDTH: u32 = 320;
/// Width of the sharp preview: enough for a maximized window's large preview.
pub const HD_WIDTH: u32 = 1280;
/// WebP quality. With sharp RGB→YUV conversion, text and edges stay clean at this setting.
const WEBP_QUALITY: f32 = 72.;
/// JPEG quality for the old clients (was 60, which smeared text into blocks).
const JPEG_QUALITY: u8 = 70;
/// An unchanged screen is still sent this often, so idle relay links see traffic.
pub const RESEND: Duration = Duration::from_secs(30);

/// Which picture a viewer asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Format {
    /// 320 px JPEG, for clients from before the sharp preview.
    #[default]
    Jpeg,
    /// Up to 1280 px lossy WebP.
    Webp,
}

impl Format {
    pub fn from_hd(hd: bool) -> Self {
        if hd { Format::Webp } else { Format::Jpeg }
    }
}

/// `w`×`h` scaled to at most `max` wide, keeping the aspect ratio. Never upscales.
pub fn scaled_size(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (max.max(1), 1);
    }
    let tw = w.min(max);
    let th = ((h as f64 * tw as f64 / w as f64).round() as u32).max(1);
    (tw, th)
}

/// Where the colour channels sit in a source pixel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    /// 4 bytes, blue first (Windows DIBs).
    Bgra,
    /// 4 bytes, red first, last byte ignored (GStreamer RGBx).
    Rgbx,
    /// 3 bytes, red first.
    Rgb,
}

impl Layout {
    fn bytes(self) -> usize {
        match self {
            Layout::Rgb => 3,
            _ => 4,
        }
    }
    fn rgb(self, p: &[u8]) -> [u8; 3] {
        match self {
            Layout::Bgra => [p[2], p[1], p[0]],
            Layout::Rgbx | Layout::Rgb => [p[0], p[1], p[2]],
        }
    }
}

/// One grabbed screen, as tightly packed RGB.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Shot {
    pub rgb: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

impl Shot {
    /// Packs `src` (rows `pitch` bytes apart) as RGB, area-averaging it down to at most `max` wide.
    pub fn from_pixels(src: &[u8], w: u32, h: u32, pitch: usize, layout: Layout, max: u32) -> Option<Shot> {
        if w == 0 || h == 0 || pitch < w as usize * layout.bytes() || src.len() < pitch * (h as usize - 1) + w as usize * layout.bytes() {
            return None;
        }
        let (tw, th) = scaled_size(w, h, max);
        Some(Shot { rgb: area_average(src, w, h, pitch, layout, tw, th), w: tw, h: th })
    }

    /// The ready-to-send frame `[0x02][image]` in `format`.
    pub fn frame(&self, format: Format) -> Option<Vec<u8>> {
        let mut f = vec![TAG];
        match format {
            Format::Webp => f.extend(self.webp()?),
            Format::Jpeg => f.extend(self.legacy_jpeg()?),
        }
        Some(f)
    }

    fn webp(&self) -> Option<Vec<u8>> {
        let mut config = webp::WebPConfig::new().ok()?;
        config.quality = WEBP_QUALITY;
        // 3 of 0..6: most of the size win of the slow settings at about half their time.
        config.method = 3;
        // Keeps thin coloured text and UI edges from bleeding at 4:2:0.
        config.use_sharp_yuv = 1;
        let memory = webp::Encoder::from_rgb(&self.rgb, self.w, self.h).encode_advanced(&config).ok()?;
        Some(memory.to_vec())
    }

    fn legacy_jpeg(&self) -> Option<Vec<u8>> {
        let (tw, th) = scaled_size(self.w, self.h, LEGACY_WIDTH);
        let small = if (tw, th) == (self.w, self.h) {
            self.rgb.clone()
        } else {
            area_average(&self.rgb, self.w, self.h, self.w as usize * 3, Layout::Rgb, tw, th)
        };
        let mut buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, JPEG_QUALITY)
            .encode(&small, tw, th, image::ExtendedColorType::Rgb8)
            .ok()?;
        Some(buf)
    }
}

/// Box filter: every output pixel is the mean of the source pixels it covers.
pub fn area_average(src: &[u8], w: u32, h: u32, pitch: usize, layout: Layout, tw: u32, th: u32) -> Vec<u8> {
    let bpp = layout.bytes();
    let mut out = Vec::with_capacity((tw * th * 3) as usize);
    for ty in 0..th {
        let y0 = (ty as u64 * h as u64 / th as u64) as u32;
        let y1 = (((ty + 1) as u64 * h as u64 / th as u64) as u32).max(y0 + 1).min(h);
        for tx in 0..tw {
            let x0 = (tx as u64 * w as u64 / tw as u64) as u32;
            let x1 = (((tx + 1) as u64 * w as u64 / tw as u64) as u32).max(x0 + 1).min(w);
            let mut sum = [0u32; 3];
            for y in y0..y1 {
                let row = y as usize * pitch;
                for x in x0..x1 {
                    let p = row + x as usize * bpp;
                    let c = layout.rgb(&src[p..p + bpp]);
                    sum[0] += c[0] as u32;
                    sum[1] += c[1] as u32;
                    sum[2] += c[2] as u32;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)).max(1);
            out.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    out
}

/// Decides when a viewer gets the current screen again.
#[derive(Default)]
pub struct Repeat {
    last: Option<(u64, std::time::Instant)>,
}

impl Repeat {
    /// True if `shot` should be sent: it changed, or [`RESEND`] passed since the last send.
    pub fn due(&mut self, shot: &Shot) -> bool {
        self.due_at(shot, std::time::Instant::now())
    }

    /// Like [`Repeat::due`] for a screen whose [`fingerprint`] is already known.
    pub fn due_key(&mut self, key: u64) -> bool {
        self.due_key_at(key, std::time::Instant::now())
    }

    fn due_at(&mut self, shot: &Shot, now: std::time::Instant) -> bool {
        self.due_key_at(fingerprint(shot), now)
    }

    fn due_key_at(&mut self, key: u64, now: std::time::Instant) -> bool {
        match self.last {
            Some((k, at)) if k == key && now.duration_since(at) < RESEND => false,
            _ => {
                self.last = Some((key, now));
                true
            }
        }
    }
}

/// A cheap 64-bit FNV-1a over the pixels and size.
pub fn fingerprint(shot: &Shot) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in shot.w.to_le_bytes().iter().chain(shot.h.to_le_bytes().iter()).chain(shot.rgb.iter()) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(w: u32, h: u32) -> Shot {
        // Black text-like stripes on white with a coloured band: what a desktop mostly looks like.
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let px = if y % 16 < 2 && x % 9 < 6 { [10, 10, 10] } else if y < h / 8 { [30, 200, 120] } else { [245, 245, 245] };
                rgb.extend(px);
            }
        }
        Shot { rgb, w, h }
    }

    #[test]
    fn scaling_keeps_aspect_and_never_upscales() {
        assert_eq!(scaled_size(2560, 1440, HD_WIDTH), (1280, 720));
        assert_eq!(scaled_size(3840, 2160, HD_WIDTH), (1280, 720));
        assert_eq!(scaled_size(1920, 1200, HD_WIDTH), (1280, 800));
        assert_eq!(scaled_size(1080, 1920, HD_WIDTH), (1080, 1920));
        assert_eq!(scaled_size(1024, 768, HD_WIDTH), (1024, 768));
        assert_eq!(scaled_size(2560, 1440, LEGACY_WIDTH), (320, 180));
        assert_eq!(scaled_size(0, 0, LEGACY_WIDTH), (320, 1));
    }

    #[test]
    fn area_average_reads_every_layout() {
        // 4x2 with 4 bytes of row padding: left half red, right half blue.
        for layout in [Layout::Bgra, Layout::Rgbx, Layout::Rgb] {
            let bpp = layout.bytes();
            let pitch = 4 * bpp + 4;
            let mut src = vec![0u8; pitch * 2];
            for y in 0..2 {
                for x in 0..4 {
                    let p = y * pitch + x * bpp;
                    let (r, b) = if x < 2 { (255, 0) } else { (0, 255) };
                    match layout {
                        Layout::Bgra => src[p..p + 3].copy_from_slice(&[b, 0, r]),
                        _ => src[p..p + 3].copy_from_slice(&[r, 0, b]),
                    }
                }
            }
            assert_eq!(area_average(&src, 4, 2, pitch, layout, 2, 1), vec![255, 0, 0, 0, 0, 255], "{layout:?}");
        }
    }

    #[test]
    fn short_buffers_are_refused() {
        assert!(Shot::from_pixels(&[0; 10], 4, 4, 16, Layout::Bgra, HD_WIDTH).is_none());
        assert!(Shot::from_pixels(&[0; 64], 4, 4, 8, Layout::Bgra, HD_WIDTH).is_none());
        assert!(Shot::from_pixels(&[0; 64], 4, 4, 16, Layout::Bgra, HD_WIDTH).is_some());
    }

    #[test]
    fn hd_frames_are_webp_at_full_preview_size() {
        let big = screen(2560, 1440);
        let shot = Shot::from_pixels(&big.rgb, 2560, 1440, 2560 * 3, Layout::Rgb, HD_WIDTH).unwrap();
        assert_eq!((shot.w, shot.h), (1280, 720));
        let f = shot.frame(Format::Webp).unwrap();
        assert_eq!(f[0], TAG);
        assert_eq!(&f[1..5], b"RIFF");
        assert_eq!(&f[9..13], b"WEBP");
        let decoded = image::load_from_memory_with_format(&f[1..], image::ImageFormat::WebP).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1280, 720));
    }

    #[test]
    fn old_clients_still_get_a_320_px_jpeg() {
        let shot = screen(1280, 720);
        let f = shot.frame(Format::Jpeg).unwrap();
        assert_eq!(&f[..3], &[TAG, 0xFF, 0xD8]);
        let decoded = image::load_from_memory_with_format(&f[1..], image::ImageFormat::Jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (320, 180));
    }

    #[test]
    fn an_unchanged_screen_waits_for_the_resend_interval() {
        let a = screen(64, 36);
        let mut b = a.clone();
        b.rgb[0] ^= 1;
        let mut r = Repeat::default();
        let t = std::time::Instant::now();
        assert!(r.due_at(&a, t));
        assert!(!r.due_at(&a, t + Duration::from_secs(5)));
        assert!(r.due_at(&b, t + Duration::from_secs(10)));
        assert!(!r.due_at(&b, t + Duration::from_secs(39)));
        assert!(r.due_at(&b, t + Duration::from_secs(41)));
    }

    #[test]
    fn format_follows_the_hd_flag() {
        assert_eq!(Format::from_hd(true), Format::Webp);
        assert_eq!(Format::from_hd(false), Format::Jpeg);
    }
}
