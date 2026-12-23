//! Converting and scaling the captured screen on the graphics card, next to the encoder.
//!
//! VA encoders (Intel, AMD): the desktop's own picture is taken as a DMA-BUF and VA-API's video
//! processor makes the encoder's picture from it, so no pixel passes through system memory. Uploading
//! copies for it instead measured more than twice as slow as converting on the processor.
//! NVENC: the copied picture is uploaded once and CUDA converts it.
//!
//! Known pictures go through the card first and their colours are checked. The stream then watches
//! how long pictures take, tries the processor when the card falls behind, and keeps the faster (`Race`).
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::{AppSink, AppSrc};
use gstreamer_video::{prelude::*, VideoFrameRef, VideoInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The elements for one kind of encoder, and the memory its pictures stay in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Path {
    elements: &'static str,
    memory: &'static str,
    /// Takes the desktop's DMA-BUFs, not copies.
    pub dmabuf: bool,
    /// Tearing a VA pipeline down can abort the process on Intel's driver (`capture::discard`).
    park: bool,
}
const VA: Path = Path { elements: "vapostproc", memory: "memory:VAMemory", dmabuf: true, park: true };
const CUDA: Path = Path { elements: "cudaupload ! cudaconvertscale", memory: "memory:CUDAMemory", dmabuf: false, park: false };

fn path_for(encoder: &str) -> Option<Path> {
    match encoder {
        "vah264enc" | "vah265enc" | "vah264lpenc" | "vah265lpenc" => Some(VA),
        "nvh264enc" | "nvh265enc" => Some(CUDA),
        _ => None,
    }
}

/// Set when a stream failed while converting on the card: the processor does it until Secpar restarts.
static BROKEN: AtomicBool = AtomicBool::new(false);

pub fn give_up(reason: &str) {
    if !BROKEN.swap(true, Ordering::Relaxed) {
        eprintln!("secpar: converting on the processor from now on: {reason}");
    }
}

/// The processor's way failed too, so the card wasn't to blame.
pub fn forgive() {
    BROKEN.store(false, Ordering::Relaxed);
}

impl Path {
    /// Captured frames in, NV12 on the card out. The last filter is named "size", as in the
    /// processor's chain. Frames over the rate are dropped before the work, not after it.
    pub fn chain(&self, size: Option<(u32, u32)>, fps: u32) -> String {
        let memory = if self.dmabuf { "(memory:DMABuf)" } else { "" };
        let size = size.map_or(String::new(), |(w, h)| format!(",width={w},height={h}"));
        format!(
            "videorate drop-only=true ! video/x-raw{memory},framerate={fps}/1 ! {} ! capsfilter name=size caps=video/x-raw({}),format=NV12,colorimetry=bt709,framerate={fps}/1{size}",
            self.elements, self.memory
        )
    }
}

/// A layout the desktop's pictures may come in: the DRM format and modifier, and GStreamer's name for both.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub alpha: bool,
    pub modifier: u64,
    pub name: String,
}
fn layout(name: &str) -> Option<Layout> {
    let (format, modifier) = name.split_once(':').unwrap_or((name, "0"));
    let alpha = match format { "XR24" => false, "AR24" => true, _ => return None };
    let modifier = u64::from_str_radix(modifier.trim_start_matches("0x"), 16).ok()?;
    // Compressed layouts carry a second plane, which the desktop and the driver may not agree on.
    let plain = match modifier >> 56 {
        0 => modifier == 0,
        1 => matches!(modifier & 0xff_ffff, 1 | 2 | 9), // Intel's X, Y and 4 tiles
        2 => modifier >> 13 & 1 == 0,                   // AMD without DCC
        _ => false,
    };
    plain.then(|| Layout { alpha, modifier, name: name.to_string() })
}
/// What VA-API's video processor takes on this computer (GStreamer 1.24 and later say so).
pub fn layouts() -> Vec<Layout> {
    let Some(factory) = gst::ElementFactory::find("vapostproc") else { return Vec::new() };
    let mut names: Vec<String> = Vec::new();
    for template in factory.static_pad_templates().iter().filter(|t| t.direction() == gst::PadDirection::Sink) {
        for (structure, features) in template.caps().iter_with_features() {
            if !features.contains("memory:DMABuf") {
                continue;
            }
            if let Ok(list) = structure.get::<gst::List>("drm-format") {
                names.extend(list.iter().filter_map(|v| v.get::<String>().ok()));
            } else if let Ok(one) = structure.get::<String>("drm-format") {
                names.push(one);
            }
        }
    }
    names.iter().filter_map(|n| layout(n)).collect()
}

struct Trial {
    memory: &'static str,
    from: (u32, u32),
    to: (u32, u32),
    good: bool,
}
static TRIALS: Mutex<Vec<Trial>> = Mutex::new(Vec::new());

/// The card's way for `encoder` and this source, when it is there and right on this computer.
pub fn choose(encoder: &str, source: &str, from: (u32, u32), to: (u32, u32), fps: u32) -> Option<Path> {
    let path = path_for(encoder)?;
    let dmabuf = source.contains("memory:DMABuf") || (source == crate::pwscreen::SOURCE && path.dmabuf);
    // SECPAR_CONVERT=cpu|gpu forces one way (for comparing them on a machine).
    let forced = std::env::var("SECPAR_CONVERT").ok();
    if path.dmabuf != dmabuf || forced.as_deref() == Some("cpu") || BROKEN.load(Ordering::Relaxed) || from.0 == 0 || from.1 == 0 {
        return None;
    }
    if path.elements.split(" ! ").any(|e| gst::ElementFactory::find(e).is_none()) || (path.dmabuf && layouts().is_empty()) {
        return None;
    }
    if forced.as_deref() == Some("gpu") {
        return Some(path);
    }
    let mut trials = TRIALS.lock().unwrap();
    // The VA check doesn't depend on the size, and its pipeline can't be freed: once is enough.
    let answer = trials.iter().find(|t| t.memory == path.memory && (path.dmabuf || (t.from == from && t.to == to))).map(|t| t.good);
    let good = answer.unwrap_or_else(|| {
        let good = trial(path, from, to, fps);
        trials.push(Trial { memory: path.memory, from, to, good });
        good
    });
    good.then_some(path)
}

fn trial(path: Path, from: (u32, u32), to: (u32, u32), fps: u32) -> bool {
    let label = path.elements;
    let card = format!("{label} ! video/x-raw({}),format=NV12,colorimetry=bt709,width={},height={}", path.memory, to.0, to.1);
    if path.dmabuf {
        // The same processor lays the known picture out as a DMA-BUF first.
        let result = run(&format!("vapostproc ! video/x-raw(memory:DMABuf),format=DMA_DRM ! {card}"), from, 1, path.park);
        match &result {
            Ok(_) => eprintln!("secpar: {label} gets the colours right"),
            Err(error) => eprintln!("secpar: converting on the processor: {label} {error}"),
        }
        return result.is_ok();
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let processor = format!("videoconvert n-threads={threads} ! videoscale n-threads={threads} ! video/x-raw,format=NV12,colorimetry=bt709,width={},height={}", to.0, to.1);
    let on_card = match run(&card, from, COUNTED, path.park) {
        Ok(time) => time,
        Err(error) => {
            eprintln!("secpar: converting on the processor: {label} {error}");
            return false;
        }
    };
    let on_processor = run(&processor, from, COUNTED, false).unwrap_or(Duration::MAX);
    let good = fast_enough(on_card, on_processor, fps);
    eprintln!(
        "secpar: converting on the {}: {}x{} to {}x{} takes {:.1} ms with {label}, {:.1} ms on the processor",
        if good { "graphics card" } else { "processor" },
        from.0, from.1, to.0, to.1,
        on_card.as_secs_f64() * 1000.0,
        on_processor.as_secs_f64() * 1000.0
    );
    good
}

/// The faster way wins. The card also wins when it needs under a quarter of a frame's time: it can't
/// hold the stream back then, and the processor is left to the programs being streamed.
fn fast_enough(card: Duration, processor: Duration, fps: u32) -> bool {
    card <= processor || card < Duration::from_secs(1) / fps.max(1) / 4
}

/// What a running stream should do about where it converts.
#[derive(Debug, PartialEq)]
pub enum Turn {
    TryProcessor,
    BackToCard,
}
/// Watches the time from capture to the encoded picture. Integrated graphics draw the desktop too, so
/// a game can leave the card behind where the processor would keep up.
#[derive(Default)]
pub struct Race {
    since: Option<Instant>,
    frames: u32,
    total_us: u64,
    card_us: Option<u64>,
    settled: bool,
}
impl Race {
    const SPAN: Duration = Duration::from_secs(3);
    /// One encoded picture that took `age_us`; now and then, a change to make.
    pub fn frame(&mut self, on_card: bool, age_us: u64, fps: u32, now: Instant) -> Option<Turn> {
        if self.settled || (!on_card && self.card_us.is_none()) {
            return None;
        }
        let since = *self.since.get_or_insert(now);
        self.frames += 1;
        // The first pictures of a chain carry its start-up.
        if self.frames > 10 {
            self.total_us += age_us;
        }
        if now.duration_since(since) < Self::SPAN || self.frames < 40 {
            return None;
        }
        let mean = self.total_us / (self.frames - 10) as u64;
        self.restart();
        match self.card_us {
            None if mean > 1_500_000 / fps.max(1) as u64 => {
                self.card_us = Some(mean);
                eprintln!("secpar: the graphics card takes {:.1} ms a picture, trying the processor", mean as f64 / 1000.0);
                Some(Turn::TryProcessor)
            }
            None => None,
            Some(card) => {
                self.settled = true;
                eprintln!("secpar: {:.1} ms a picture on the processor, {:.1} ms on the graphics card: keeping the faster", mean as f64 / 1000.0, card as f64 / 1000.0);
                (card < mean).then_some(Turn::BackToCard)
            }
        }
    }
    /// A new chain: what was measured belongs to the old one.
    pub fn restart(&mut self) {
        (self.since, self.frames, self.total_us) = (None, 0, 0);
    }
    /// The other way wouldn't start, so this one stays.
    pub fn settle(&mut self) {
        self.settled = true;
    }
}

const COLUMNS: usize = 8;
const ROWS: usize = 4;
/// Every block differs from its neighbours, so a wrong layout, swapped colours or a flip shows.
fn block(column: usize, row: usize) -> [u8; 3] {
    let i = (column + row * 3) % 8;
    let level = [255, 200, 145, 90][row];
    [0, 1, 2].map(|bit| if i >> bit & 1 == 1 { level } else { 16 })
}

fn screen((w, h): (u32, u32)) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = block(x * COLUMNS / w, y * ROWS / h);
            out.extend_from_slice(&[b, g, r, 255]);
        }
    }
    out
}

/// Limited-range BT.709, which every client expects.
fn expected([r, g, b]: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = [r, g, b].map(|c| c as f32 / 255.0);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [16.0 + 219.0 * y, 128.0 + 224.0 * (b - y) / 1.8556, 128.0 + 224.0 * (r - y) / 1.5748].map(|v| v.round() as u8)
}

/// Pictures each way: the first `WARM` only start the driver up and don't count.
const WARM: u32 = 4;
const COUNTED: u32 = 12;

/// The time `elements` need for each of `counted` pictures, with the last one read back and its colours checked.
fn run(elements: &str, from: (u32, u32), counted: u32, park: bool) -> Result<Duration, String> {
    let text = format!("appsrc name=in format=time max-buffers=2 caps=video/x-raw,format=BGRx,width={},height={},framerate=60/1 ! {elements} ! appsink name=out sync=false max-buffers=2 enable-last-sample=false", from.0, from.1);
    let pipeline = gst::parse::launch(&text).map_err(|e| e.to_string())?.downcast::<gst::Pipeline>().map_err(|_| "is no pipeline")?;
    let source = pipeline.by_name("in").and_then(|e| e.downcast::<AppSrc>().ok()).ok_or("has no source")?;
    let sink = pipeline.by_name("out").and_then(|e| e.downcast::<AppSink>().ok()).ok_or("has no sink")?;
    let result = (|| {
        pipeline.set_state(gst::State::Playing).map_err(|_| "didn't start")?;
        let frame = gst::Buffer::from_mut_slice(screen(from));
        let mut began = Instant::now();
        for n in 0..WARM + counted {
            if n == WARM {
                began = Instant::now();
            }
            let mut buffer = frame.copy();
            buffer.make_mut().set_pts(gst::ClockTime::from_mseconds(n as u64 * 16));
            source.push_buffer(buffer).map_err(|_| "took no picture")?;
            let sample = sink.try_pull_sample(gst::ClockTime::from_mseconds(1000)).ok_or("made no picture")?;
            // Reading waits for the card to finish, which later pictures do for the earlier ones.
            if n + 1 == WARM || n + 1 == WARM + counted {
                check(&sample)?;
            }
        }
        Ok(began.elapsed() / counted)
    })();
    if park {
        crate::capture::park(pipeline);
    } else {
        let _ = pipeline.set_state(gst::State::Null);
    }
    result.map_err(|e: String| e)
}

fn check(sample: &gst::Sample) -> Result<(), String> {
    let info = sample.caps().and_then(|c| VideoInfo::from_caps(c).ok()).ok_or("made a picture without a format")?;
    let buffer = sample.buffer().ok_or("made an empty picture")?;
    let frame = VideoFrameRef::from_buffer_ref_readable(buffer, &info).map_err(|_| "made a picture that can't be read")?;
    let (w, h) = (info.width() as usize, info.height() as usize);
    let (luma, chroma) = (frame.plane_data(0).map_err(|e| e.to_string())?, frame.plane_data(1).map_err(|e| e.to_string())?);
    let (ls, cs) = (frame.plane_stride()[0] as usize, frame.plane_stride()[1] as usize);
    for row in 0..ROWS {
        for column in 0..COLUMNS {
            let (x, y) = ((column * 2 + 1) * w / (COLUMNS * 2), (row * 2 + 1) * h / (ROWS * 2));
            let c = y / 2 * cs + x / 2 * 2;
            let got = [luma[y * ls + x], chroma[c], chroma[c + 1]];
            let want = expected(block(column, row));
            if (0..3).any(|i| got[i].abs_diff(want[i]) > 6) {
                return Err(format!("gets colours wrong (YCbCr {got:?} instead of {want:?})"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trial_times_a_right_conversion_and_refuses_wrong_colours() {
        gst::init().unwrap();
        let to = "video/x-raw,format=NV12,width=320,height=180";
        assert!(run(&format!("videoconvert ! videoscale ! {to},colorimetry=bt709"), (640, 360), COUNTED, false).unwrap() < Duration::from_secs(1));
        for wrong in [
            format!("videoconvert ! videoscale ! {to},colorimetry=bt601"),
            format!("videoconvert ! videoscale ! videoflip method=horizontal-flip ! {to},colorimetry=bt709"),
        ] {
            let error = run(&wrong, (640, 360), COUNTED, false).unwrap_err();
            assert!(error.contains("colours wrong"), "{error}");
        }
        assert!(run("secpar_no_such_element", (640, 360), COUNTED, false).is_err());
    }
    #[test]
    fn the_card_is_used_when_it_is_faster_or_can_not_hold_the_stream_back() {
        let ms = Duration::from_millis;
        assert!(fast_enough(ms(9), ms(12), 60), "the faster way");
        assert!(fast_enough(ms(3), ms(2), 60), "3 of 16.7 ms leave room");
        assert!(!fast_enough(ms(5), ms(3), 60));
        assert!(!fast_enough(ms(3), ms(2), 120), "but not at 120 fps");
    }
    #[test]
    fn software_encoders_and_unknown_sizes_convert_on_the_processor() {
        gst::init().unwrap();
        assert_eq!(choose("x264enc", crate::pwscreen::SOURCE, (1920, 1080), (1280, 720), 60), None);
        assert_eq!(choose("vaapih264enc", crate::pwscreen::SOURCE, (1920, 1080), (1280, 720), 60), None);
        assert_eq!(choose("vah264enc", crate::pwscreen::SOURCE, (0, 0), (1280, 720), 60), None);
    }
    #[test]
    fn only_layouts_with_one_plane_are_asked_for() {
        let modifier = |name: &str| layout(name).map(|l| (l.alpha, l.modifier));
        assert_eq!(modifier("XR24"), Some((false, 0)), "linear");
        assert_eq!(modifier("AR24:0x0100000000000002"), Some((true, 0x0100000000000002)));
        assert_eq!(modifier("XR24:0x0100000000000006"), None, "Intel's compressed tiles");
        assert_eq!(modifier("XR24:0x0200000000000901"), Some((false, 0x0200000000000901)));
        assert_eq!(modifier("XR24:0x0200000000002901"), None, "AMD with DCC");
        assert_eq!(modifier("NV12"), None);
    }
    #[test]
    fn a_stream_on_a_busy_card_tries_the_processor_once_and_keeps_the_faster() {
        let t = Instant::now();
        let run = |race: &mut Race, on_card: bool, age_ms: u64, from: u64| {
            (0..600u64).find_map(|i| race.frame(on_card, age_ms * 1000, 60, t + Duration::from_millis(from + i * 16)))
        };
        let mut race = Race::default();
        assert_eq!(run(&mut race, true, 12, 0), None, "a card that keeps up is left alone");
        assert_eq!(run(&mut race, true, 40, 20_000), Some(Turn::TryProcessor), "also when the load comes later");
        assert_eq!(run(&mut race, false, 60, 40_000), Some(Turn::BackToCard));
        assert_eq!(run(&mut race, true, 90, 60_000), None, "settled");
        let mut race = Race::default();
        assert_eq!(run(&mut race, true, 40, 0), Some(Turn::TryProcessor));
        assert_eq!(run(&mut race, false, 15, 20_000), None, "the processor stays");
        assert_eq!(run(&mut Race::default(), false, 90, 0), None, "a stream that never used the card");
    }
    /// On a computer with a graphics card: `cargo test --lib graphics_card -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a graphics card with VA-API or CUDA"]
    fn the_graphics_card_converts_right() {
        gst::init().unwrap();
        eprintln!("layouts: {:?}", layouts().iter().map(|l| &l.name).collect::<Vec<_>>());
        let mut tried = 0;
        for path in [VA, CUDA] {
            if path.elements.split(" ! ").any(|e| gst::ElementFactory::find(e).is_none()) {
                continue;
            }
            tried += 1;
            for (from, to) in [((1920, 1080), (1280, 720)), ((1366, 768), (1366, 768))] {
                assert!(trial(path, from, to, 60) || !path.dmabuf);
            }
        }
        assert!(tried > 0);
    }
}
