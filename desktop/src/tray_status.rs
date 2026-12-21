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

/// Whose avatar a popup shows, from its label: "@bob (friend)" is bob, "che on Pixel" is che.
/// None when the label names no account (a device seen without its owner, "A friend").
pub fn avatar_name(label: &str) -> Option<String> {
    let name = match label.strip_prefix('@') {
        Some(rest) => rest.split(' ').next()?,
        None => label.split_once(" on ")?.0,
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// A person's Secpar avatar as the app draws it (design::avatar): their colour, their initial.
pub fn avatar(name: &str, size: u32) -> RgbaImage {
    use ab_glyph::{Font, FontRef, ScaleFont};
    let tint = crate::design::avatar_tint(name);
    let ink = crate::design::c().on_accent;
    let r = size as f32 / 2.0;
    let mut out = RgbaImage::from_fn(size, size, |x, y| {
        // Edge coverage for a smooth circle.
        let d = (x as f32 + 0.5 - r).hypot(y as f32 + 0.5 - r);
        let a = (r - d + 0.5).clamp(0.0, 1.0);
        Rgba([tint.r(), tint.g(), tint.b(), (a * 255.0) as u8])
    });
    let initial: String = name.trim_start_matches('@').chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    let Ok(font) = FontRef::try_from_slice(include_bytes!("../../assets/fonts/SpaceGrotesk-Bold.ttf")) else { return out };
    let Some(scale) = font.pt_to_px_scale(size as f32 * 0.44) else { return out };
    let scaled = font.as_scaled(scale);
    let glyphs: Vec<_> = initial.chars().map(|c| scaled.scaled_glyph(c)).collect();
    let width: f32 = glyphs.iter().map(|g| scaled.h_advance(g.id)).sum();
    let mut x = r - width / 2.0;
    for mut glyph in glyphs {
        let advance = scaled.h_advance(glyph.id);
        glyph.position = ab_glyph::point(x, 0.0);
        if let Some(outline) = scaled.outline_glyph(glyph) {
            let b = outline.px_bounds();
            // Centre the ink itself, as egui's CENTER_CENTER does with the text's box.
            let dy = r - (b.min.y + b.max.y) / 2.0;
            outline.draw(|gx, gy, c| {
                let (px, py) = ((b.min.x + gx as f32) as i32, (b.min.y + dy + gy as f32) as i32);
                if px < 0 || py < 0 || px >= size as i32 || py >= size as i32 { return; }
                let p = out.get_pixel_mut(px as u32, py as u32);
                let mix = |bg: u8, fg: u8| (bg as f32 + (fg as f32 - bg as f32) * c).round() as u8;
                *p = Rgba([mix(p[0], ink.r()), mix(p[1], ink.g()), mix(p[2], ink.b()), p[3]]);
            });
        }
        x += advance;
    }
    out
}

/// [avatar] as a file for a popup, one per name.
pub fn avatar_file(name: &str) -> Option<std::path::PathBuf> {
    // Their profile photo when this computer has it, else the initial.
    if let Some(photo) = crate::avatars::file_for(name) { return Some(photo); }
    let mut png = Vec::new();
    avatar(name, 192).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    let key: String = name.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(40).collect();
    let path = cache_folder()?.join(format!("avatar-{key}.png"));
    if std::fs::read(&path).ok().as_deref() != Some(&png[..]) {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(&path, &png).ok()?;
    }
    Some(path)
}

fn cache_folder() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    let folder = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Secpar");
    #[cfg(not(windows))]
    let folder = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))?.join("secpar");
    Some(folder)
}

/// [picture] as a file the notification service can read. Rewritten only when it differs.
pub fn picture_file() -> Option<std::path::PathBuf> {
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        let folder = cache_folder()?;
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
    /// The friend's or device's session id, for the popup's Disconnect button.
    pub id: String,
    pub title: &'static str,
    pub body: String,
}

/// How long someone must be gone before "Disconnected": a quick reconnect shows nothing.
const GONE_AFTER: Duration = Duration::from_secs(2);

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
                out.push(Notice { key: format!("on:{id}"), id: id.clone(), title: "Connected", body: label.clone() });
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
                out.push(Notice { key: format!("off:{id}"), id, title: "Disconnected", body: label });
            }
        }
        *on = current;
        out
    }
    /// True while someone who left may still be announced.
    #[cfg(test)]
    pub fn pending(&self) -> bool {
        !self.leaving.is_empty()
    }
}

/// How often the watcher asks the host who is connected.
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// Who is connected, read from the host on a thread of its own, with the popups shown there.
/// The window draws no frames while it is hidden in the tray, so a check tied to its frames
/// held the popups back until something woke it, then showed them all at once.
pub struct Watcher {
    shared: std::sync::Arc<std::sync::Mutex<Shared>>,
}
#[derive(Default)]
struct Shared {
    owner: Option<String>,
    viewers: Option<Vec<(String, String)>>,
    notes: Vec<Notice>,
}
impl Watcher {
    /// Starts watching; `wake` runs whenever the list changes or a popup was shown.
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let shared: std::sync::Arc<std::sync::Mutex<Shared>> = Default::default();
        let mine = std::sync::Arc::downgrade(&shared);
        let _ = std::thread::Builder::new().name("secpar-viewers".into()).spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let mut watch = ViewerWatch::default();
            loop {
                // Ends with the window or tray that started it.
                let Some(shared) = mine.upgrade() else { return };
                let owner = shared.lock().unwrap().owner.clone();
                drop(shared);
                let state = runtime.block_on(read_state());
                let viewers = state.ok().map(|state| viewers_from_state(&state, owner.as_deref()));
                let notes = announce(&mut watch, viewers.as_deref());
                let Some(shared) = mine.upgrade() else { return };
                let changed = {
                    let mut shared = shared.lock().unwrap();
                    let changed = shared.viewers != viewers || !notes.is_empty();
                    shared.viewers = viewers;
                    shared.notes.extend(notes);
                    changed
                };
                drop(shared);
                if changed { wake(); }
                std::thread::sleep(LOOK_EVERY);
            }
        });
        Self { shared }
    }
    /// The owner's username, for labels such as "che on Pixel 8".
    pub fn set_owner(&self, owner: Option<&str>) {
        let mut shared = self.shared.lock().unwrap();
        if shared.owner.as_deref() != owner { shared.owner = owner.map(str::to_owned); }
    }
    /// Who is connected now; None until the host has answered.
    pub fn viewers(&self) -> Option<Vec<(String, String)>> {
        self.shared.lock().unwrap().viewers.clone()
    }
    /// The popups shown since the last call, for the window's banner.
    pub fn take_notes(&self) -> Vec<Notice> {
        std::mem::take(&mut self.shared.lock().unwrap().notes)
    }
}

async fn read_state() -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    return crate::local_host::call_for("get_state", serde_json::Value::Null, 2).await;
    #[cfg(not(windows))]
    return crate::local_host::call("get_state", serde_json::Value::Null).await;
}

/// Friends and the owner's connected devices in the host's state: (session id, label). Friends
/// read "@bob (friend)", devices "che on Pixel 8" (just "Pixel 8" without the owner's name).
pub fn viewers_from_state(state: &serde_json::Value, owner: Option<&str>) -> Vec<(String, String)> {
    ["friends", "devices"].into_iter().flat_map(|kind| {
        state[kind].as_array().into_iter().flatten().filter_map(move |entry| {
            if kind == "devices" && entry["connected"].as_bool() != Some(true) { return None; }
            let name = entry["name"].as_str()?;
            let label = match (kind, owner) {
                ("friends", _) => format!("{name} (friend)"),
                (_, Some(owner)) => format!("{owner} on {name}"),
                _ => name.to_owned(),
            };
            Some((entry["id"].as_str()?.to_owned(), label))
        })
    }).collect()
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
    fn popups_show_the_persons_own_avatar() {
        assert_eq!(avatar_name("@bob (friend)").as_deref(), Some("bob"));
        assert_eq!(avatar_name("che on Pixel 8").as_deref(), Some("che"));
        assert_eq!(avatar_name("Pixel 8"), None);
        assert_eq!(avatar_name("A friend (friend)"), None);
        let a = avatar("sam", 192);
        let tint = crate::design::avatar_tint("sam");
        assert_eq!(a.get_pixel(0, 0)[3], 0, "round, not square");
        assert_eq!(a.get_pixel(96, 20), &Rgba([tint.r(), tint.g(), tint.b(), 255]));
        // The initial is drawn in the dark ink at the centre.
        assert!((70..122).any(|y| (70..122).any(|x| a.get_pixel(x, y)[0] < 60)));
        if let Ok(dir) = std::env::var("SECPAR_PICTURE_DIR") {
            for n in ["sam", "che", "riley", "jamie"] { avatar(n, 192).save(format!("{dir}/avatar-{n}.png")).unwrap(); }
        }
    }

    #[test]
    fn the_hosts_state_becomes_labelled_viewers() {
        let state = serde_json::json!({
            "friends": [{"id": "f1", "name": "@sam", "connected": true}],
            "devices": [{"id": "d1", "name": "Pixel 8", "connected": true}, {"id": "d2", "name": "Laptop", "connected": false}],
        });
        assert_eq!(viewers_from_state(&state, Some("che")), list(&[("f1", "@sam (friend)"), ("d1", "che on Pixel 8")]));
        assert_eq!(viewers_from_state(&state, None), list(&[("f1", "@sam (friend)"), ("d1", "Pixel 8")]));
        assert!(viewers_from_state(&serde_json::json!({}), None).is_empty());
    }

    #[test]
    fn joins_and_leaves_are_announced_once_and_quick_reconnects_are_not() {
        let t = Instant::now();
        let mut w = ViewerWatch::default();
        // Already on when Secpar started: quiet.
        assert!(w.update(&list(&[("d1", "che on Pixel")]), t).is_empty());
        let joined = w.update(&list(&[("d1", "che on Pixel"), ("f1", "@bob (friend)")]), t);
        assert_eq!(joined, vec![Notice { key: "on:f1".into(), id: "f1".into(), title: "Connected", body: "@bob (friend)".into() }]);
        assert!(w.update(&list(&[("d1", "che on Pixel"), ("f1", "@bob (friend)")]), t).is_empty());
        // Bob drops and comes back within the grace: nothing.
        assert!(w.update(&list(&[("d1", "che on Pixel")]), t + Duration::from_secs(1)).is_empty());
        assert!(w.update(&list(&[("d1", "che on Pixel"), ("f1", "@bob (friend)")]), t + Duration::from_secs(2)).is_empty());
        assert!(!w.pending());
        // The phone leaves for good.
        assert!(w.update(&list(&[("f1", "@bob (friend)")]), t + Duration::from_secs(3)).is_empty());
        assert!(w.pending());
        assert!(w.update(&list(&[("f1", "@bob (friend)")]), t + Duration::from_millis(4500)).is_empty(), "still in the grace");
        let left = w.update(&list(&[("f1", "@bob (friend)")]), t + Duration::from_secs(5));
        assert_eq!(left, vec![Notice { key: "off:d1".into(), id: "d1".into(), title: "Disconnected", body: "che on Pixel".into() }]);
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
