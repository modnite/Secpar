//! Names in scripts the app's own fonts lack: Chinese, Japanese, Korean, Thai, Arabic, Hebrew and
//! the rest. The first such letter on screen brings in one of the system's fonts, found and mapped
//! on its own thread, so nobody without such a name pays for it in start-up time or memory.
//!
//! egui neither joins Arabic letters nor lays text out from the right, so [`shown`] prepares those
//! names for it.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use ab_glyph::{Font, FontRef};
use eframe::egui;

/// True for a letter Inter, Space Grotesk and egui's own fonts have no shape for.
fn foreign(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x1CFF | 0x2E80..=0xD7FF | 0xF900..=0xFDFF | 0xFE70..=0xFEFE | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// Letters that share a font: tried a few times, then left as boxes.
fn block(c: char) -> u32 {
    match c as u32 {
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF => 1,
        0xAC00..=0xD7FF | 0x1100..=0x11FF => 2,
        0x0600..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE => 3,
        n => n >> 7 << 7,
    }
}
const TRIES: u8 = 3;

struct Loaded { name: String, data: &'static [u8], index: u32, face: FontRef<'static> }

#[derive(Default)]
struct State {
    /// Every foreign letter seen so far, so each is looked up once.
    seen: HashSet<char>,
    tries: HashMap<u32, u8>,
    wanted: BTreeSet<char>,
    working: bool,
    loaded: Vec<Loaded>,
}

struct Watch { ctx: egui::Context, base: egui::FontDefinitions, state: Arc<Mutex<State>> }

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> { state.lock().unwrap_or_else(|e| e.into_inner()) }

/// Watches what the app draws for letters its fonts lack. `base` is the app's own set of fonts.
pub fn install(ctx: &egui::Context, base: egui::FontDefinitions) {
    ctx.add_plugin(Watch { ctx: ctx.clone(), base, state: Arc::default() });
}

/// Calls `found` with each text in `shape` that is not plain ASCII.
fn texts(shape: &egui::Shape, found: &mut impl FnMut(&str)) {
    match shape {
        egui::Shape::Text(text) if !text.galley.job.text.is_ascii() => found(&text.galley.job.text),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, found)),
        _ => {}
    }
}

impl egui::Plugin for Watch {
    fn debug_name(&self) -> &'static str { "system fonts" }

    fn output_hook(&mut self, output: &mut egui::FullOutput) {
        let mut state = None;
        for clipped in &output.shapes {
            texts(&clipped.shape, &mut |text| for c in text.chars().filter(|c| foreign(*c)) {
                state.get_or_insert_with(|| lock(&self.state)).note(c);
            });
        }
        let Some(mut state) = state else { return };
        if state.wanted.is_empty() || state.working { return }
        state.working = true;
        let wanted = std::mem::take(&mut state.wanted);
        drop(state);
        let (ctx, base, shared) = (self.ctx.clone(), self.base.clone(), self.state.clone());
        let run = move || {
            let found = find(&wanted);
            let mut state = lock(&shared);
            state.working = false;
            for c in &wanted { *state.tries.entry(block(*c)).or_default() += 1; }
            let Some(font) = found else { return };
            if state.loaded.iter().any(|have| have.name == font.name) { return }
            state.loaded.push(font);
            ctx.set_fonts(with(base, &state.loaded));
            ctx.request_repaint();
        };
        if std::thread::Builder::new().name("fonts".into()).spawn(run).is_err() { lock(&self.state).working = false; }
    }
}

impl State {
    fn note(&mut self, c: char) {
        if !self.seen.insert(c) { return }
        if self.tries.get(&block(c)).is_some_and(|n| *n >= TRIES) { return }
        if self.loaded.iter().any(|font| font.face.glyph_id(c).0 != 0) { return }
        self.wanted.insert(c);
    }
}

/// The app's fonts with the system's behind them, in every family.
fn with(mut fonts: egui::FontDefinitions, loaded: &[Loaded]) -> egui::FontDefinitions {
    for font in loaded {
        let mut data = egui::FontData::from_static(font.data);
        data.index = font.index;
        fonts.font_data.insert(font.name.clone(), Arc::new(data));
        for family in fonts.families.values_mut() { family.push(font.name.clone()); }
    }
    fonts
}

/// The system font with the most of `wanted`; of two as good, the earlier candidate.
fn find(wanted: &BTreeSet<char>) -> Option<Loaded> {
    let mut best: Option<(usize, Loaded)> = None;
    for (path, index) in candidates(wanted) {
        let Some(font) = open(&path, index) else { continue };
        let covered = wanted.iter().filter(|c| font.face.glyph_id(**c).0 != 0).count();
        if covered > best.as_ref().map_or(0, |(n, _)| *n) {
            let all = covered == wanted.len();
            best = Some((covered, font));
            if all { break }
        }
    }
    best.map(|(_, font)| font)
}

/// Maps a font file. It stays mapped for as long as the app runs: egui keeps what it is given, and
/// the system can drop the pages nobody looks at.
fn open(path: &std::path::Path, index: u32) -> Option<Loaded> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: a system font, which nothing writes to while it is installed.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    FontRef::try_from_slice_and_index(&map, index).ok()?;
    let data: &'static [u8] = &Box::leak(Box::new(map))[..];
    let face = FontRef::try_from_slice_and_index(data, index).ok()?;
    Some(Loaded { name: format!("{}#{index}", path.file_name()?.to_string_lossy()), data, index, face })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind { Japanese, Korean, Chinese, Other }

fn kind(wanted: &BTreeSet<char>) -> Kind {
    let any = |from: u32, to: u32| wanted.iter().any(|c| (from..=to).contains(&(*c as u32)));
    if any(0x3040, 0x30FF) { Kind::Japanese } else if any(0xAC00, 0xD7FF) || any(0x1100, 0x11FF) { Kind::Korean }
    else if wanted.iter().any(|c| block(*c) == 1) { Kind::Chinese } else { Kind::Other }
}

#[cfg(windows)]
fn candidates(wanted: &BTreeSet<char>) -> Vec<(PathBuf, u32)> {
    let han: [&[&str]; 4] = [&["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"], &["malgun.ttf"], &["msyh.ttc"], &["msjh.ttc", "simsun.ttc"]];
    let order = match kind(wanted) {
        Kind::Japanese => [0, 2, 3, 1],
        Kind::Korean => [1, 2, 0, 3],
        Kind::Chinese => [2, 3, 0, 1],
        Kind::Other => [usize::MAX; 4],
    };
    let mut names: Vec<&str> = order.iter().filter_map(|i| han.get(*i)).flat_map(|set| set.iter().copied()).collect();
    names.extend(["segoeui.ttf", "LeelawUI.ttf", "Nirmala.ttc", "Nirmala.ttf", "ebrima.ttf", "mmrtext.ttf", "tahoma.ttf"]);
    let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
    names.into_iter().map(|name| (dir.join(name), 0)).collect()
}

#[cfg(target_os = "macos")]
fn candidates(wanted: &BTreeSet<char>) -> Vec<(PathBuf, u32)> {
    let first: &[&str] = match kind(wanted) {
        Kind::Japanese => &["ヒラギノ角ゴシック W4.ttc", "Hiragino Sans GB.ttc"],
        Kind::Korean => &["AppleSDGothicNeo.ttc"],
        Kind::Chinese => &["PingFang.ttc", "Hiragino Sans GB.ttc", "STHeiti Light.ttc"],
        Kind::Other => &["ArialHB.ttc", "Thonburi.ttc", "GeezaPro.ttc"],
    };
    let system = PathBuf::from("/System/Library/Fonts");
    first.iter().map(|name| (system.join(name), 0))
        .chain([(system.join("Supplemental/Arial Unicode.ttf"), 0), (PathBuf::from("/Library/Fonts/Arial Unicode.ttf"), 0)]).collect()
}

/// Every Linux keeps its fonts elsewhere, so its own font finder is asked first.
#[cfg(all(unix, not(target_os = "macos")))]
fn candidates(wanted: &BTreeSet<char>) -> Vec<(PathBuf, u32)> {
    let lang = match kind(wanted) { Kind::Japanese => ":lang=ja", Kind::Korean => ":lang=ko", Kind::Chinese => ":lang=zh-cn", Kind::Other => "" };
    let set: Vec<String> = wanted.iter().take(24).map(|c| format!("{:x}", *c as u32)).collect();
    let ask = |pattern: String| {
        let out = std::process::Command::new("fc-match").args(["-f", "%{index} %{file}", &pattern]).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let (index, file) = text.split_once(' ')?;
        // The upper half names a variant of a variable font, which egui does not use.
        Some((PathBuf::from(file), index.parse::<u32>().ok()? & 0xFFFF))
    };
    let mut found: Vec<_> = [format!("sans-serif{lang}:charset={}", set.join(" ")), format!("sans-serif:charset={}", set[0])].into_iter().filter_map(ask).collect();
    found.extend(["/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc", "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf"].map(|path| (PathBuf::from(path), 0)));
    found
}

/// A name as it has to be handed to egui: Arabic letters joined, and text that reads from the right
/// put in the order it is seen. Any other name comes back untouched.
pub fn shown(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || !text.chars().any(|c| matches!(c as u32, 0x0590..=0x08FF)) { return Cow::Borrowed(text) }
    let joined = join(text);
    let bidi = unicode_bidi::BidiInfo::new(&joined, None);
    let Some(line) = bidi.paragraphs.first() else { return Cow::Borrowed(text) };
    Cow::Owned(bidi.reorder_line(line, line.range.clone()).into_owned())
}

/// True when the name reads from the right, so that its end is at the left.
pub fn from_right(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(|c| matches!(c as u32, 0x0590..=0x08FF)) && matches!(unicode_bidi::get_base_direction(text), unicode_bidi::Direction::Rtl)
}

/// The Arabic letters: each one's code, its first joined form in Unicode's list, and whether it
/// joins the letter after it. Forms follow in the order alone, end, start, middle.
const LETTERS: &[(u32, u32, bool)] = &[
    (0x622, 0xFE81, false), (0x623, 0xFE83, false), (0x624, 0xFE85, false), (0x625, 0xFE87, false), (0x626, 0xFE89, true), (0x627, 0xFE8D, false),
    (0x628, 0xFE8F, true), (0x629, 0xFE93, false), (0x62A, 0xFE95, true), (0x62B, 0xFE99, true), (0x62C, 0xFE9D, true), (0x62D, 0xFEA1, true),
    (0x62E, 0xFEA5, true), (0x62F, 0xFEA9, false), (0x630, 0xFEAB, false), (0x631, 0xFEAD, false), (0x632, 0xFEAF, false), (0x633, 0xFEB1, true),
    (0x634, 0xFEB5, true), (0x635, 0xFEB9, true), (0x636, 0xFEBD, true), (0x637, 0xFEC1, true), (0x638, 0xFEC5, true), (0x639, 0xFEC9, true),
    (0x63A, 0xFECD, true), (0x641, 0xFED1, true), (0x642, 0xFED5, true), (0x643, 0xFED9, true), (0x644, 0xFEDD, true), (0x645, 0xFEE1, true),
    (0x646, 0xFEE5, true), (0x647, 0xFEE9, true), (0x648, 0xFEED, false), (0x649, 0xFEEF, false), (0x64A, 0xFEF1, true),
    // Persian and Urdu.
    (0x67E, 0xFB56, true), (0x686, 0xFB7A, true), (0x698, 0xFB8A, false), (0x6A9, 0xFB8E, true), (0x6AF, 0xFB92, true), (0x6CC, 0xFBFC, true),
];
fn letter(c: char) -> Option<(u32, bool)> { LETTERS.iter().find(|(code, ..)| *code == c as u32).map(|(_, form, joins)| (*form, *joins)) }
/// Vowel marks sit on a letter without breaking the join.
fn mark(c: char) -> bool { matches!(c as u32, 0x610..=0x61A | 0x64B..=0x65F | 0x670) }

fn join(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let next = |i: usize| chars[i + 1..].iter().position(|c| !mark(*c)).map(|n| i + 1 + n);
    let mut out = String::with_capacity(text.len());
    // Whether the letter before reaches this one.
    let mut held = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if mark(c) { out.push(c); i += 1; continue }
        let Some((form, joins)) = letter(c) else {
            // The stretching stroke joins on both sides.
            held = c == '\u{640}';
            out.push(c);
            i += 1;
            continue;
        };
        // Lam and alef are written as one.
        let ligature = match chars.get(i + 1) { Some('\u{622}') => 0xFEF5, Some('\u{623}') => 0xFEF7, Some('\u{625}') => 0xFEF9, Some('\u{627}') => 0xFEFB, _ => 0 };
        if c == '\u{644}' && ligature != 0 {
            out.extend(char::from_u32(ligature + held as u32));
            held = false;
            i += 2;
            continue;
        }
        let onward = joins && next(i).is_some_and(|n| chars[n] == '\u{640}' || letter(chars[n]).is_some());
        out.extend(char::from_u32(form + match (held, onward) { (false, false) => 0, (true, false) => 1, (false, true) => 2, (true, true) => 3 }));
        held = onward;
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_are_left_alone() {
        for name in ["Desk", "Zoë’s PC", "書斎のパソコン", "Компьютер"] { assert!(matches!(shown(name), Cow::Borrowed(same) if same == name)); }
        assert!("Zoë’s Компьютер …".chars().all(|c| !foreign(c)));
        assert!("書한อاא".chars().all(foreign));
    }

    #[test]
    fn hebrew_is_put_in_the_order_it_is_seen() {
        assert_eq!(shown("שלום"), "םולש");
        // A number or a Latin word inside keeps its own order.
        assert_eq!(shown("מחשב 12"), "12 בשחמ");
        assert_eq!(shown("PC שלום"), "PC םולש");
        assert!(from_right("שלום PC") && !from_right("PC שלום"));
    }

    #[test]
    fn arabic_letters_join() {
        // بيت: start, middle, end, seen from the right.
        assert_eq!(shown("بيت"), "\u{FE96}\u{FEF4}\u{FE91}");
        // دار: none of these reach the next letter.
        assert_eq!(shown("دار"), "\u{FEAD}\u{FE8D}\u{FEA9}");
        // سلام: lam and alef as one, joined to the letter before it.
        assert_eq!(shown("سلام"), "\u{FEE1}\u{FEFC}\u{FEB3}");
        // A vowel mark does not break the join.
        assert_eq!(join("بِت"), "\u{FE91}\u{650}\u{FE96}");
    }

    #[test]
    fn a_letter_is_looked_up_once_and_a_script_without_a_font_is_given_up() {
        let mut state = State::default();
        state.note('書');
        state.note('書');
        assert_eq!(state.wanted.len(), 1);
        state.tries.insert(block('書'), TRIES);
        state.note('斎');
        state.note('한');
        assert_eq!(state.wanted.iter().collect::<String>(), "書한");
    }

    /// The whole way: a name is drawn, and a later frame has the letters for it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_brings_its_font_in() {
        if find(&"書".chars().collect()).is_none() { return }
        let ctx = egui::Context::default();
        crate::design::configure(&ctx);
        let font = egui::FontId::proportional(14.);
        let mut has = false;
        for _ in 0..200 {
            let _ = ctx.run(Default::default(), |ctx| {
                has = ctx.fonts_mut(|f| f.has_glyphs(&font, "書"));
                egui::CentralPanel::default().show(ctx, |ui| { ui.label("書斎 PC"); });
            });
            if has { break }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(has);
    }
}
