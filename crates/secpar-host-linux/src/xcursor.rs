//! Which standard pointer a compositor's cursor bitmap is, by comparing it with this desktop's own
//! cursor theme. The compositor only sends pixels; clients that draw their own system's pointer of
//! the same kind (the Cursor setting's "My arrow") need its CSS name, which a Windows host gets from
//! the system. Unknown shapes get no name and clients draw the host's pixels.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// CSS names clients know, with the Xcursor file names themes use for them.
const NAMES: [(&str, &[&str]); 13] = [
    ("default", &["default", "left_ptr", "arrow", "top_left_arrow"]),
    ("text", &["text", "xterm", "ibeam"]),
    ("pointer", &["pointer", "hand2", "pointing_hand", "hand1"]),
    ("wait", &["wait", "watch"]),
    ("progress", &["progress", "left_ptr_watch", "half-busy"]),
    ("crosshair", &["crosshair", "cross", "tcross"]),
    ("help", &["help", "question_arrow", "whats_this"]),
    ("not-allowed", &["not-allowed", "crossed_circle", "forbidden", "no-drop"]),
    ("move", &["move", "fleur", "all-scroll", "size_all"]),
    ("ns-resize", &["ns-resize", "sb_v_double_arrow", "size_ver", "v_double_arrow", "row-resize"]),
    ("ew-resize", &["ew-resize", "sb_h_double_arrow", "size_hor", "h_double_arrow", "col-resize"]),
    ("nwse-resize", &["nwse-resize", "size_fdiag", "bd_double_arrow", "se-resize", "nw-resize"]),
    ("nesw-resize", &["nesw-resize", "size_bdiag", "fd_double_arrow", "ne-resize", "sw-resize"]),
];

/// Cells per side of the outline a shape is compared by.
const GRID: usize = 16;

/// A shape reduced to what survives scaling: how covered and how light each cell of its covered
/// square is, and where the hot spot is in that square.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    /// (alpha, lightness), both 0 to 1, row by row.
    cells: Vec<(f32, f32)>,
    hot: (f32, f32),
    /// Width, height, hot spot and every pixel's alpha and lightness: an unscaled picture matches exactly.
    exact: (usize, usize, (i32, i32), Vec<u8>),
}

impl Outline {
    /// `pixel(x, y)` gives alpha and the straight (not premultiplied) lightness, 0 to 255.
    pub fn new(width: usize, height: usize, pixel: impl Fn(usize, usize) -> (u8, u8), hot: (i32, i32)) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        // The covered part only: themes pad their images differently from compositors.
        let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
        for y in 0..height {
            for x in 0..width {
                if pixel(x, y).0 > 127 {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let side = (x1 - x0).max(y1 - y0);
        let mut cells = Vec::with_capacity(GRID * GRID);
        for cy in 0..GRID {
            let (ya, yb) = (y0 + cy * side / GRID, y0 + ((cy + 1) * side).div_ceil(GRID));
            for cx in 0..GRID {
                let (xa, xb) = (x0 + cx * side / GRID, x0 + ((cx + 1) * side).div_ceil(GRID));
                let (mut alpha, mut light, mut n) = (0.0f32, 0.0f32, 0.0f32);
                for y in ya..yb.max(ya + 1) {
                    for x in xa..xb.max(xa + 1) {
                        n += 1.0;
                        if x < width && y < height {
                            let (a, l) = pixel(x, y);
                            alpha += a as f32 / 255.0;
                            light += a as f32 / 255.0 * l as f32 / 255.0;
                        }
                    }
                }
                cells.push((alpha / n, if alpha > 0.0 { light / alpha } else { 0.0 }));
            }
        }
        let alphas = (0..width * height)
            .flat_map(|i| {
                let (a, l) = pixel(i % width, i / width);
                [a, (a as u32 * l as u32 / 255) as u8]
            })
            .collect();
        let exact = (width, height, hot, alphas);
        let hot = ((hot.0 - x0 as i32) as f32 / side as f32, (hot.1 - y0 as i32) as f32 / side as f32);
        Some(Self { cells, hot, exact })
    }
    /// From straight RGBA.
    pub fn rgba(width: usize, height: usize, rgba: &[u8], hot: (i32, i32)) -> Option<Self> {
        if rgba.len() < width * height * 4 {
            return None;
        }
        Self::new(width, height, |x, y| {
            let p = &rgba[(y * width + x) * 4..][..4];
            (p[3], lightness(p[0], p[1], p[2]))
        }, hot)
    }
    /// The same picture at the same size: what a compositor sends when it draws the theme unscaled.
    fn same(&self, other: &Outline) -> bool {
        let (a, b) = (&self.exact, &other.exact);
        (a.0, a.1, a.2) == (b.0, b.1, b.2) && a.3.iter().zip(b.3.iter()).filter(|(x, y)| x.abs_diff(**y) > 24).count() * 400 <= a.3.len()
    }
    /// 0 for the same shape, larger the less alike.
    fn distance(&self, other: &Outline) -> f32 {
        let cells: f32 = self
            .cells
            .iter()
            .zip(other.cells.iter())
            .map(|(a, b)| (a.0 - b.0).abs() + (a.1 - b.1).abs() * a.0.min(b.0))
            .sum();
        let covered: f32 = self.cells.iter().map(|c| c.0).sum::<f32>().max(1.0);
        let hot = (self.hot.0 - other.hot.0).abs() + (self.hot.1 - other.hot.1).abs();
        cells / covered + hot
    }
}

fn lightness(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 54 + g as u32 * 183 + b as u32 * 19) >> 8) as u8
}

static THEME: OnceLock<Vec<(&'static str, Outline)>> = OnceLock::new();

/// Reads the theme on a thread of its own, so the first shape needn't wait for it.
pub fn warm() {
    if THEME.get().is_none() {
        let _ = std::thread::Builder::new().name("secpar-cursor-theme".into()).spawn(|| {
            theme();
        });
    }
}

/// The theme's outlines, read once.
fn theme() -> &'static Vec<(&'static str, Outline)> {
    THEME.get_or_init(|| {
        let name = theme_name();
        let dirs = search_dirs();
        let mut out = Vec::new();
        for (css, files) in NAMES {
            if let Some(path) = files.iter().find_map(|f| find(&name, f, &dirs, 0)) {
                if let Ok(bytes) = std::fs::read(&path) {
                    out.extend(images(&bytes).into_iter().map(|o| (css, o)));
                }
            }
        }
        eprintln!("secpar: pointer theme {name}: {} pictures to name cursors by", out.len());
        out
    })
}

/// The CSS name of the standard pointer this outline is, when it is one.
/// Nothing while the theme is still being read (`warm`).
pub fn name_of(outline: &Outline) -> Option<&'static str> {
    name_in(THEME.get()?, outline)
}

fn name_in(theme: &[(&'static str, Outline)], outline: &Outline) -> Option<&'static str> {
    if let Some((name, _)) = theme.iter().find(|(_, o)| o.same(outline)) {
        return Some(name);
    }
    // Scaled (another cursor size, a HiDPI screen): the closest outline, when close enough.
    let (name, d) = theme.iter().map(|(n, o)| (*n, o.distance(outline))).min_by(|a, b| a.1.total_cmp(&b.1))?;
    (d < 0.25).then_some(name)
}

fn theme_name() -> String {
    if let Some(t) = std::env::var("XCURSOR_THEME").ok().filter(|t| !t.is_empty()) {
        return t;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    // KDE Plasma
    if let Ok(text) = std::fs::read_to_string(home.join(".config/kcminputrc")) {
        if let Some(t) = text.lines().find_map(|l| l.trim().strip_prefix("cursorTheme=")).filter(|t| !t.is_empty()) {
            return t.to_string();
        }
    }
    // GNOME and others with GSettings
    if let Ok(out) = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "cursor-theme"]).output() {
        let t = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string();
        if out.status.success() && !t.is_empty() {
            return t;
        }
    }
    "default".into()
}

fn search_dirs() -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("XCURSOR_PATH") {
        return std::env::split_paths(&p).collect();
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let mut dirs = vec![data.join("icons"), home.join(".icons")];
    let system = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(system.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join("icons")));
    dirs.push("/usr/share/pixmaps".into());
    dirs
}

/// `file` in `theme` or the themes it inherits from.
fn find(theme: &str, file: &str, dirs: &[PathBuf], depth: u32) -> Option<PathBuf> {
    if depth > 8 {
        return None;
    }
    for d in dirs {
        let p = d.join(theme).join("cursors").join(file);
        if p.is_file() {
            return Some(p);
        }
    }
    let parents = dirs.iter().find_map(|d| std::fs::read_to_string(d.join(theme).join("index.theme")).ok()).and_then(|text| {
        text.lines().find_map(|l| l.trim().strip_prefix("Inherits=").map(|v| v.split([',', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s != theme).collect::<Vec<_>>()))
    });
    parents.unwrap_or_default().iter().find_map(|p| find(p, file, dirs, depth + 1))
}

/// Every image of an Xcursor file (each size, each animation frame) as an outline.
fn images(bytes: &[u8]) -> Vec<Outline> {
    let u32_at = |o: usize| bytes.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let mut out = Vec::new();
    if bytes.get(..4) != Some(b"Xcur") {
        return out;
    }
    let Some(ntoc) = u32_at(12) else { return out };
    for i in 0..ntoc.min(256) as usize {
        let (Some(kind), Some(pos)) = (u32_at(16 + i * 12), u32_at(16 + i * 12 + 8)) else { break };
        if kind != 0xfffd_0002 {
            continue;
        }
        let p = pos as usize;
        let (Some(w), Some(h), Some(xhot), Some(yhot)) = (u32_at(p + 16), u32_at(p + 20), u32_at(p + 24), u32_at(p + 28)) else { continue };
        let (w, h) = (w as usize, h as usize);
        if w == 0 || h == 0 || w > 1024 || h > 1024 || bytes.len() < p + 36 + w * h * 4 {
            continue;
        }
        let pixels = &bytes[p + 36..p + 36 + w * h * 4];
        // little-endian premultiplied ARGB words: bytes B, G, R, A
        let pixel = |x: usize, y: usize| {
            let p = &pixels[(y * w + x) * 4..][..4];
            let un = |c: u8| if p[3] == 0 { 0 } else { (c as u32 * 255 / p[3] as u32).min(255) as u8 };
            (p[3], lightness(un(p[2]), un(p[1]), un(p[0])))
        };
        if let Some(o) = Outline::new(w, h, pixel, (xhot as i32, yhot as i32)) {
            out.push(o);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An arrow-ish triangle and an I-beam, at a given size.
    fn arrow(s: usize) -> (Vec<u8>, usize) {
        let mut a = vec![0u8; s * s];
        for y in 0..s {
            for x in 0..=y.min(s - 1) / 2 + y / 2 {
                if x < s {
                    a[y * s + x] = 255;
                }
            }
        }
        (a, s)
    }
    fn beam(s: usize) -> (Vec<u8>, usize) {
        let mut a = vec![0u8; s * s];
        for y in 0..s {
            a[y * s + s / 2] = 255;
            a[y * s + s / 2 + 1] = 255;
        }
        for x in s / 4..s - s / 4 {
            a[x] = 255;
            a[(s - 1) * s + x] = 255;
        }
        (a, s)
    }
    fn outline((a, s): (Vec<u8>, usize), hot: (i32, i32)) -> Outline {
        Outline::new(s, s, |x, y| (a[y * s + x], 0), hot).unwrap()
    }

    #[test]
    fn a_shape_is_named_after_the_theme_picture_it_matches_at_any_size() {
        let theme = vec![("default", outline(arrow(24), (0, 0))), ("text", outline(beam(24), (12, 12)))];
        assert_eq!(name_in(&theme, &outline(arrow(48), (0, 0))), Some("default"));
        assert_eq!(name_in(&theme, &outline(beam(32), (16, 16))), Some("text"));
        // same picture, hot spot elsewhere: not the same pointer
        assert_eq!(name_in(&theme, &outline(beam(24), (0, 23))), None);
        assert_eq!(name_in(&[], &outline(beam(24), (12, 12))), None);
    }

    #[test]
    fn xcursor_files_are_read() {
        // one 2x2 image, top left pixel covered, hot spot 1,1
        let mut f = b"Xcur".to_vec();
        f.extend(16u32.to_le_bytes());
        f.extend(0x10000u32.to_le_bytes());
        f.extend(1u32.to_le_bytes());
        f.extend(0xfffd_0002u32.to_le_bytes());
        f.extend(2u32.to_le_bytes());
        f.extend(28u32.to_le_bytes());
        for v in [36u32, 0xfffd_0002, 2, 1, 2, 2, 1, 1, 0] {
            f.extend(v.to_le_bytes());
        }
        f.extend([0, 0, 0, 255]);
        f.extend([0; 12]);
        let read = images(&f);
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].hot, (1.0, 1.0));
        assert_eq!(read[0].cells[0].0, 1.0);
        assert!(images(b"nope").is_empty());
    }
}

/// Against installed themes: every standard picture of a theme, at every size it has, is named
/// as itself. `cargo test --lib xcursor_themes -- --ignored --nocapture`
#[cfg(test)]
mod themes {
    use super::*;
    #[test]
    #[ignore]
    fn xcursor_themes_name_their_own_pictures() {
        let dirs = vec![PathBuf::from("/usr/share/icons")];
        for theme in ["breeze_cursors", "Breeze_Snow", "Adwaita", "default"] {
            let mut all = Vec::new();
            for (css, files) in NAMES {
                if let Some(path) = files.iter().find_map(|f| find(theme, f, &dirs, 0)) {
                    all.extend(images(&std::fs::read(path).unwrap()).into_iter().map(|o| (css, o)));
                }
            }
            for (css, o) in &all {
                assert_eq!(name_in(&all, o), Some(*css), "{theme}: an unscaled {css} is named as itself");
            }
            let mut wrong = Vec::new();
            for (i, (css, o)) in all.iter().enumerate() {
                // compared with the theme's other pictures only, as a compositor's own drawing would be
                let others: Vec<_> = all.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, x)| x.clone()).collect();
                let got = name_in(&others, o);
                if got != Some(css) && got.is_some() {
                    wrong.push(format!("{css}->{got:?}"));
                }
            }
            let named = all.iter().map(|(c, _)| *c).collect::<std::collections::BTreeSet<_>>();
            eprintln!("{theme}: {} pictures, names {named:?}, wrong {wrong:?}", all.len());
            // Scaled, a few look alike (an arrow with a question mark, an arrow with a spinner frame).
            assert!(wrong.len() * 20 <= all.len(), "{theme}: {wrong:?}");
        }
    }
}
