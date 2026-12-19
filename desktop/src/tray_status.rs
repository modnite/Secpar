use image::{DynamicImage, Rgba, RgbaImage};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub fn icon(brand: &DynamicImage, size: u32, hosting: bool) -> RgbaImage {
    let mut icon = brand.resize(size, size, image::imageops::FilterType::Lanczos3).to_rgba8();
    if hosting {
        let center = size as f32 * 0.78;
        let radius = size as f32 * 0.19;
        for (x, y, pixel) in icon.enumerate_pixels_mut() {
            let distance = (x as f32 + 0.5 - center).hypot(y as f32 + 0.5 - center);
            if distance <= radius {
                *pixel = if distance <= radius * 0.67 {
                    Rgba([114, 240, 173, 255])
                } else {
                    Rgba([23, 29, 39, 255])
                };
            }
        }
    }
    icon
}

pub fn tooltip(viewers: usize) -> String {
    match viewers {
        0 => "Secpar (no viewers connected)".into(),
        1 => "Secpar (1 viewer connected)".into(),
        n => format!("Secpar ({n} viewers connected)"),
    }
}

/// The Secpar picture at the top of the connect and disconnect popups: the triangle on the app's
/// dark surface with a soft mint glow and the mint/orange logo line, at twice the shown size.
pub fn picture(brand: &DynamicImage) -> RgbaImage {
    let (w, h) = (728u32, 360u32);
    let surface = [15.0f32, 20.0, 27.0];
    let mint = [10.0f32, 255.0, 182.0];
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0 - 6.0);
    let mut out = RgbaImage::from_fn(w, h, |x, y| {
        let d = ((x as f32 - cx) / 1.6).hypot(y as f32 - cy);
        let glow = (1.0 - d / 230.0).clamp(0.0, 1.0).powi(2) * 0.16;
        let c = |i: usize| (surface[i] + (mint[i] - surface[i]) * glow).round() as u8;
        Rgba([c(0), c(1), c(2), 255])
    });
    let size = 150;
    let logo = brand.resize(size, size, image::imageops::FilterType::Lanczos3).to_rgba8();
    image::imageops::overlay(&mut out, &logo, (cx as i64) - size as i64 / 2, (cy as i64) - size as i64 / 2);
    for y in h - 8..h {
        for x in 0..w {
            let px = if x < w / 2 { Rgba([10, 255, 182, 255]) } else { Rgba([217, 84, 0, 255]) };
            out.put_pixel(x, y, px);
        }
    }
    out
}

/// [picture] as a file the notification service can read. Rewritten only when it differs.
pub fn picture_file() -> Option<std::path::PathBuf> {
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        #[cfg(windows)]
        let folder = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Secpar");
        #[cfg(not(windows))]
        let folder = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))?.join("secpar");
        let brand = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).ok()?;
        let mut png = Vec::new();
        picture(&brand).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
        let path = folder.join("notification-picture.png");
        if std::fs::read(&path).ok().as_deref() != Some(&png[..]) {
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::write(&path, &png).ok()?;
        }
        Some(path)
    }).clone()
}

/// A popup about someone joining or leaving this computer. `key` names its popup and banner.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub key: String,
    pub title: &'static str,
    pub body: String,
}

/// How long someone must be gone before "Disconnected": a quick reconnect shows nothing.
const GONE_AFTER: Duration = Duration::from_secs(4);

/// Who joined and who left between calls. The first list only learns who is already on, so
/// sessions running when Secpar starts are not announced.
#[derive(Default)]
pub struct ViewerWatch {
    on: Option<HashMap<String, String>>,
    leaving: HashMap<String, (String, Instant)>,
}
impl ViewerWatch {
    /// The list was not read (host not answering): start over quietly next time.
    pub fn forget(&mut self) {
        self.on = None;
        self.leaving.clear();
    }
    pub fn update(&mut self, viewers: &[(String, String)], now: Instant) -> Vec<Notice> {
        let current: HashMap<String, String> = viewers.iter().cloned().collect();
        let mut out = Vec::new();
        let Some(on) = self.on.as_mut() else {
            self.on = Some(current);
            return out;
        };
        for (id, label) in viewers {
            // Back before the grace ran out: nothing to say.
            if self.leaving.remove(id).is_none() && !on.contains_key(id) {
                out.push(Notice { key: format!("on:{id}"), title: "Connected", body: label.clone() });
            }
        }
        for (id, label) in on.iter() {
            if !current.contains_key(id) {
                self.leaving.entry(id.clone()).or_insert_with(|| (label.clone(), now));
            }
        }
        let gone: Vec<String> = self.leaving.iter()
            .filter(|(id, (_, since))| !current.contains_key(*id) && now.duration_since(*since) >= GONE_AFTER)
            .map(|(id, _)| id.clone()).collect();
        for id in gone {
            if let Some((label, _)) = self.leaving.remove(&id) {
                out.push(Notice { key: format!("off:{id}"), title: "Disconnected", body: label });
            }
        }
        *on = current;
        out
    }
    /// True while someone who left may still be announced, so the caller checks again.
    pub fn pending(&self) -> bool {
        !self.leaving.is_empty()
    }
}

/// Shows a popup for each join and leave in `viewers` (None: the host did not answer).
pub fn announce(watch: &mut ViewerWatch, viewers: Option<&[(String, String)]>) -> Vec<Notice> {
    let Some(viewers) = viewers else {
        watch.forget();
        return Vec::new();
    };
    let notices = watch.update(viewers, Instant::now());
    for notice in &notices {
        crate::alerts::viewer_notice(notice);
    }
    notices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn the_popup_picture_is_secpar_dark_with_the_logo_line() {
        let brand = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).unwrap();
        let p = picture(&brand);
        assert_eq!(p.dimensions(), (728, 360));
        assert_eq!(p.get_pixel(2, 2), &Rgba([15, 20, 27, 255]));
        assert_eq!(p.get_pixel(10, 359), &Rgba([10, 255, 182, 255]));
        assert_eq!(p.get_pixel(720, 359), &Rgba([217, 84, 0, 255]));
        if let Ok(path) = std::env::var("SECPAR_PICTURE_OUT") { p.save(path).unwrap(); }
    }

    #[test]
    fn joins_and_leaves_are_announced_once_and_quick_reconnects_are_not() {
        let t = Instant::now();
        let mut w = ViewerWatch::default();
        // Already on when Secpar started: quiet.
        assert!(w.update(&list(&[("d1", "che on Pixel")]), t).is_empty());
        let joined = w.update(&list(&[("d1", "che on Pixel"), ("f1", "@bob (friend)")]), t);
        assert_eq!(joined, vec![Notice { key: "on:f1".into(), title: "Connected", body: "@bob (friend)".into() }]);
        assert!(w.update(&list(&[("d1", "che on Pixel"), ("f1", "@bob (friend)")]), t).is_empty());
        // Bob drops and comes back within the grace: nothing.
        assert!(w.update(&list(&[("d1", "che on Pixel")]), t + Duration::from_secs(1)).is_empty());
        assert!(w.update(&list(&[("d1", "che on Pixel"), ("f1", "@bob (friend)")]), t + Duration::from_secs(2)).is_empty());
        assert!(!w.pending());
        // The phone leaves for good.
        assert!(w.update(&list(&[("f1", "@bob (friend)")]), t + Duration::from_secs(3)).is_empty());
        assert!(w.pending());
        let left = w.update(&list(&[("f1", "@bob (friend)")]), t + Duration::from_secs(8));
        assert_eq!(left, vec![Notice { key: "off:d1".into(), title: "Disconnected", body: "che on Pixel".into() }]);
        assert!(!w.pending());
        // A host that stops answering starts over without announcing everyone again.
        w.forget();
        assert!(w.update(&list(&[("f1", "@bob (friend)"), ("d2", "che on Mac")]), t + Duration::from_secs(9)).is_empty());
    }

    #[test]
    fn incoming_viewers_change_the_tray_badge_and_tooltip() {
        let brand = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).unwrap();
        for size in [16, 22, 32, 44] {
            let idle = icon(&brand, size, false);
            let active = icon(&brand, size, true);
            let center = (size as f32 * 0.78) as u32;
            assert_eq!(active.dimensions(), (size, size));
            assert_eq!(active.get_pixel(0, 0), idle.get_pixel(0, 0));
            assert_eq!(active.get_pixel(center, center), &Rgba([114, 240, 173, 255]));
            assert_ne!(active, idle);
        }
        assert_eq!(tooltip(0), "Secpar (no viewers connected)");
        assert_eq!(tooltip(1), "Secpar (1 viewer connected)");
        assert_eq!(tooltip(3), "Secpar (3 viewers connected)");
    }
}
