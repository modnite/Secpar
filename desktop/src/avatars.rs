//! Profile photos: the account's own and those of the people it sees. The lists from the account
//! service carry each person's photo version; the worker downloads the ones not on disk yet and
//! keeps them beside the client settings as `avatars/<username>-<version>.png`, 128 px square.
//! Anything that draws a person (the round avatar, notifications) asks for the file by username
//! and falls back to the initial when there is none.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Side of the square photo the apps upload, and of the copy kept on disk.
pub const UPLOAD_SIDE: u32 = 256;
const KEPT_SIDE: u32 = 128;
/// Largest upload the account service takes.
pub const MAX_UPLOAD: usize = 256 * 1024;
/// Largest picture file this app opens to make a photo from.
const MAX_SOURCE: u64 = 40 * 1024 * 1024;

#[derive(Default)]
struct State {
    /// Username (lower case) to the version the service last named. Absent: no photo.
    current: HashMap<String, String>,
    /// (username, version) pairs that are on disk.
    ready: HashSet<(String, String)>,
    /// Usernames the service says have no photo.
    none: HashSet<String>,
    /// What a look on disk found for usernames the service said nothing about yet.
    disk: HashMap<String, Option<PathBuf>>,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);
fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(State::default))
}

pub fn dir() -> Option<PathBuf> {
    crate::client_settings::path().map(|p| p.with_file_name("avatars"))
}
/// A username as the service spells it in paths, or None.
fn key(handle: &str) -> Option<String> {
    let h = handle.trim().trim_start_matches('@').to_ascii_lowercase();
    ((3..=30).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')).then_some(h)
}
pub fn valid_version(v: &str) -> bool {
    v.len() == 12 && v.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn file_in(dir: &Path, handle: &str, version: &str) -> PathBuf {
    dir.join(format!("{handle}-{version}.png"))
}

/// What the service said about one person's photo: its version, or None for no photo.
pub fn note(handle: &str, version: Option<&str>) {
    let Some(h) = key(handle) else { return };
    let version = version.filter(|v| valid_version(v)).map(str::to_string);
    let on_disk = version.as_ref().and_then(|v| Some(file_in(&dir()?, &h, v).is_file())).unwrap_or(false);
    let newly_none = with(|s| {
        let was_none = s.none.contains(&h);
        match &version {
            Some(v) => {
                if on_disk { s.ready.insert((h.clone(), v.clone())); }
                s.current.insert(h.clone(), v.clone());
            }
            None => { s.current.remove(&h); }
        }
        if version.is_some() { s.none.remove(&h); } else { s.none.insert(h.clone()); }
        s.disk.remove(&h);
        version.is_none() && !was_none
    });
    // A removed photo leaves this computer too, so a process without the lists (the tray) stops showing it.
    if newly_none { if let Some(dir) = dir() { remove_older(&dir, &h, None); } }
}
/// Deletes this person's photo files, except `keep`.
fn remove_older(dir: &Path, h: &str, keep: Option<&Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let prefix = format!("{h}-");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".png") && Some(entry.path().as_path()) != keep && valid_version(&name[prefix.len()..name.len() - 4]) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
/// The photo on disk for this username, whatever its version: one file per person is kept.
fn on_disk(dir: &Path, h: &str) -> Option<PathBuf> {
    let prefix = format!("{h}-");
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".png") && valid_version(&n[prefix.len()..n.len() - 4]))
    })
}
/// Forgets every person, as on sign out. Files stay on disk for the next sign in.
pub fn clear() {
    with(|s| { s.current.clear(); s.none.clear(); s.disk.clear(); });
}
/// The photo to show for this username, when there is one on disk. Works without a session too
/// (the tray process on Windows): a person this process heard nothing about gets the file on disk.
pub fn file_for(handle: &str) -> Option<PathBuf> {
    let h = key(handle)?;
    let dir = dir()?;
    enum Known { Ready(String), Waiting, NoPhoto, Unknown }
    let known = with(|s| match s.current.get(&h) {
        Some(v) if s.ready.contains(&(h.clone(), v.clone())) => Known::Ready(v.clone()),
        Some(_) => Known::Waiting,
        None if s.none.contains(&h) => Known::NoPhoto,
        None => Known::Unknown,
    });
    match known {
        Known::Ready(v) => Some(file_in(&dir, &h, &v)),
        Known::NoPhoto => None,
        // A new photo still downloading: the older one until it arrives.
        Known::Waiting | Known::Unknown => {
            if let Some(found) = with(|s| s.disk.get(&h).cloned()) { return found; }
            let found = on_disk(&dir, &h);
            with(|s| s.disk.insert(h, found.clone()));
            found
        }
    }
}
/// Photos the service named that are not on disk yet: (username, version).
pub fn missing() -> Vec<(String, String)> {
    with(|s| s.current.iter().filter(|(h, v)| !s.ready.contains(&((*h).clone(), (*v).clone()))).map(|(h, v)| (h.clone(), v.clone())).collect())
}

/// The centre square of a picture.
fn square(image: image::DynamicImage) -> image::DynamicImage {
    let (w, h) = (image.width(), image.height());
    let side = w.min(h);
    image.crop_imm((w - side) / 2, (h - side) / 2, side, side)
}

/// Keeps a downloaded (or just uploaded) photo on disk and makes it the one shown.
pub fn store(handle: &str, version: &str, bytes: &[u8]) -> Result<(), String> {
    let h = key(handle).ok_or("Bad username")?;
    if !valid_version(version) { return Err("Bad photo version".into()); }
    let image = image::load_from_memory(bytes).map_err(|_| "Not a picture".to_string())?;
    let small = square(image).resize_exact(KEPT_SIDE, KEPT_SIDE, image::imageops::FilterType::Lanczos3).to_rgba8();
    let dir = dir().ok_or("No settings folder")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = file_in(&dir, &h, version);
    let part = path.with_extension("part");
    small.save_with_format(&part, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    // Older photos of this person go.
    remove_older(&dir, &h, Some(&path));
    with(|s| { s.disk.remove(&h); s.ready.insert((h, version.to_string())); });
    Ok(())
}

/// Turns a picture file into the photo the service takes: its centre square, 256 px, JPEG.
pub fn prepare(path: &Path) -> Result<Vec<u8>, String> {
    use image::ImageDecoder;
    let bad = || "Can't open that picture".to_string();
    if std::fs::metadata(path).map_err(|_| bad())?.len() > MAX_SOURCE { return Err("That picture is too large".into()); }
    let mut decoder = image::ImageReader::open(path).map_err(|_| bad())?.with_guessed_format().map_err(|_| bad())?.into_decoder().map_err(|_| bad())?;
    // Phones save a picture lying on its side and note which way is up.
    let up = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|_| bad())?;
    image.apply_orientation(up);
    encode(image)
}
pub fn encode(image: image::DynamicImage) -> Result<Vec<u8>, String> {
    if image.width() < 16 || image.height() < 16 { return Err("That picture is too small".into()); }
    let rgb = square(image).resize_exact(UPLOAD_SIDE, UPLOAD_SIDE, image::imageops::FilterType::Lanczos3).to_rgb8();
    for quality in [88u8, 75, 60] {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&rgb).map_err(|e| e.to_string())?;
        if out.len() <= MAX_UPLOAD { return Ok(out); }
    }
    Err("That picture is too large".into())
}

thread_local! {
    static TEXTURES: std::cell::RefCell<HashMap<PathBuf, Option<eframe::egui::TextureHandle>>> = Default::default();
}
/// The photo for this username as a texture, loaded once per file.
pub fn texture(ctx: &eframe::egui::Context, handle: &str) -> Option<eframe::egui::TextureHandle> {
    let path = file_for(handle)?;
    TEXTURES.with(|t| {
        t.borrow_mut()
            .entry(path.clone())
            .or_insert_with(|| {
                let rgba = image::open(&path).ok()?.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let pixels = eframe::egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                Some(ctx.load_texture(format!("avatar:{}", path.display()), pixels, eframe::egui::TextureOptions::LINEAR))
            })
            .clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usernames_and_versions_are_checked() {
        assert_eq!(key("@Alice_1").as_deref(), Some("alice_1"));
        assert!(key("../x").is_none());
        assert!(key("ab").is_none());
        assert!(valid_version("0123456789ab"));
        assert!(!valid_version("0123456789AB"));
        assert!(!valid_version("0123"));
    }
    #[test]
    fn a_photo_taken_sideways_comes_out_upright() {
        // Red on the left, blue on the right, marked "turn a quarter right" (EXIF 6): red ends on top.
        let wide = image::RgbImage::from_fn(64, 64, |x, _| if x < 32 { image::Rgb([220, 20, 20]) } else { image::Rgb([20, 20, 220]) });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95).encode_image(&wide).unwrap();
        let exif = b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        jpeg.splice(2..2, exif.iter().copied());
        let path = std::env::temp_dir().join(format!("secpar-turned-{}.jpg", std::process::id()));
        std::fs::write(&path, &jpeg).unwrap();
        let photo = image::load_from_memory(&prepare(&path).unwrap()).unwrap().to_rgb8();
        let _ = std::fs::remove_file(&path);
        assert!(photo.get_pixel(20, 20)[0] > 150 && photo.get_pixel(230, 20)[0] > 150, "red on top");
        assert!(photo.get_pixel(20, 230)[2] > 150, "blue below");
    }
    #[test]
    fn uploads_are_square_small_jpegs() {
        let wide = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1600, 900, image::Rgb([200, 40, 40])));
        let bytes = encode(wide).unwrap();
        assert!(bytes.len() <= MAX_UPLOAD);
        let back = image::load_from_memory(&bytes).unwrap();
        assert_eq!((back.width(), back.height()), (UPLOAD_SIDE, UPLOAD_SIDE));
        let tiny = image::DynamicImage::ImageRgb8(image::RgbImage::new(8, 8));
        assert!(encode(tiny).is_err());
    }
    #[test]
    fn a_photo_taken_on_its_side_is_turned_up() {
        use image::ImageEncoder;
        // Red on the left, blue on the right, marked "turn a quarter to the right" (orientation 6).
        let img = image::RgbImage::from_fn(64, 32, |x, _| image::Rgb(if x < 32 { [220, 0, 0] } else { [0, 0, 220] }));
        let exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut bytes);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.write_image(img.as_raw(), 64, 32, image::ExtendedColorType::Rgb8).unwrap();
        let path = std::env::temp_dir().join(format!("secpar-photo-{}.jpg", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let out = image::load_from_memory(&prepare(&path).unwrap()).unwrap().to_rgb8();
        let _ = std::fs::remove_file(&path);
        assert!(out.get_pixel(128, 20)[0] > 150, "red on top");
        assert!(out.get_pixel(128, 236)[2] > 150, "blue below");
    }
}

/// Review pages with "photo" in their name: made-up photos for the sample people, so screenshots
/// show photos beside initials. Answers the sample account's photo version.
#[cfg(feature = "ui-review")]
pub fn review_photos() -> Option<String> {
    let page = std::env::var("SECPAR_REVIEW_PAGE").unwrap_or_default();
    if !page.contains("photo") {
        // As the service would say: no photos, so none left from an earlier review run shows.
        for h in ["player", "jamie", "rook", "sasha"] { note(h, None); }
        return None;
    }
    // A soft two-colour gradient with a lighter round "face", different per person.
    let make = |a: [u8; 3], b: [u8; 3]| {
        let side = 256u32;
        let img = image::RgbImage::from_fn(side, side, |x, y| {
            let t = (x + y) as f32 / (2 * side) as f32;
            let mut px = [0u8; 3];
            for i in 0..3 { px[i] = (a[i] as f32 * (1. - t) + b[i] as f32 * t) as u8; }
            let (dx, dy) = (x as f32 - 128., y as f32 - 110.);
            let (bx, by) = (x as f32 - 128., y as f32 - 290.);
            if dx * dx + dy * dy < 55. * 55. || bx * bx / 1.6 + by * by < 120. * 120. { for v in &mut px { *v = (*v as u16 + 255).div_euclid(2) as u8; } }
            image::Rgb(px)
        });
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out).write_image(img.as_raw(), side, side, image::ExtendedColorType::Rgb8).ok();
        out
    };
    use image::ImageEncoder;
    let people: [(&str, [u8; 3], [u8; 3]); 4] = [
        ("player", [255, 120, 60], [120, 40, 160]),
        ("jamie", [40, 120, 200], [20, 200, 160]),
        ("rook", [90, 90, 110], [200, 170, 90]),
        ("sasha", [200, 60, 120], [250, 200, 120]),
    ];
    for (i, (handle, a, b)) in people.iter().enumerate() {
        let version = format!("00000000000{i}");
        if store(handle, &version, &make(*a, *b)).is_ok() { note(handle, Some(&version)); }
    }
    Some("000000000000".into())
}
