//! Converting and scaling the captured screen on the graphics card, next to the encoder: VA-API's
//! video processor for the VA encoders, CUDA for NVENC. The picture is uploaded once and stays on the
//! card, where the processor used to convert it at full size and upload the result.
//!
//! Neither way is faster on every computer, so a short trial decides: known pictures go through both,
//! the card's colours are checked, and the card is used when it keeps up. One trial per picture size.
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
    pub memory: &'static str,
    /// Tearing a VA pipeline down can abort the process on Intel's driver (`capture::discard`).
    park: bool,
}
const VA: Path = Path { elements: "vapostproc", memory: "memory:VAMemory", park: true };
const CUDA: Path = Path { elements: "cudaupload ! cudaconvertscale", memory: "memory:CUDAMemory", park: false };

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
    /// Raw frames in, NV12 of `size` on the card out. The last filter is named "size", as in the
    /// processor's chain. Frames over the rate are dropped before the work, not after it.
    pub fn chain(&self, size: (u32, u32), fps: u32) -> String {
        format!(
            "videorate drop-only=true ! video/x-raw,framerate={fps}/1 ! {} ! capsfilter name=size caps=video/x-raw({}),format=NV12,colorimetry=bt709,framerate={fps}/1,width={},height={}",
            self.elements, self.memory, size.0, size.1
        )
    }
}

struct Trial {
    encoder_memory: &'static str,
    from: (u32, u32),
    to: (u32, u32),
    good: bool,
}
static TRIALS: Mutex<Vec<Trial>> = Mutex::new(Vec::new());
/// A VA trial's pipeline can't be freed, so a new size reuses the last answer after this many.
const MAX_TRIALS: usize = 3;

/// The card's way for `encoder`, when it is there, right and fast enough on this computer.
pub fn choose(encoder: &str, from: (u32, u32), to: (u32, u32), fps: u32) -> Option<Path> {
    let path = path_for(encoder)?;
    // SECPAR_CONVERT=cpu|gpu forces one way (for comparing them on a machine).
    let forced = std::env::var("SECPAR_CONVERT").ok();
    if forced.as_deref() == Some("cpu") || BROKEN.load(Ordering::Relaxed) || from.0 == 0 || from.1 == 0 {
        return None;
    }
    if path.elements.split(" ! ").any(|e| gst::ElementFactory::find(e).is_none()) {
        return None;
    }
    if forced.as_deref() == Some("gpu") {
        return Some(path);
    }
    let mut trials = TRIALS.lock().unwrap();
    let known = trials.iter().filter(|t| t.encoder_memory == path.memory);
    let answer = known.clone().find(|t| t.from == from && t.to == to).or_else(|| known.clone().last().filter(|_| known.count() >= MAX_TRIALS)).map(|t| t.good);
    let good = answer.unwrap_or_else(|| {
        let good = trial(path, from, to, fps);
        trials.push(Trial { encoder_memory: path.memory, from, to, good });
        good
    });
    good.then_some(path)
}

fn trial(path: Path, from: (u32, u32), to: (u32, u32), fps: u32) -> bool {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let processor = format!("videoconvert n-threads={threads} ! videoscale n-threads={threads} ! video/x-raw,format=NV12,colorimetry=bt709,width={},height={}", to.0, to.1);
    let card = format!("{} ! video/x-raw({}),format=NV12,colorimetry=bt709,width={},height={}", path.elements, path.memory, to.0, to.1);
    let label = path.elements;
    let on_card = match run(&card, from, path.park) {
        Ok(time) => time,
        Err(error) => {
            eprintln!("secpar: converting on the processor: {label} {error}");
            return false;
        }
    };
    let on_processor = run(&processor, from, false).unwrap_or(Duration::MAX);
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

/// The time `elements` need for a picture, with the last one read back and its colours checked.
fn run(elements: &str, from: (u32, u32), park: bool) -> Result<Duration, String> {
    let text = format!("appsrc name=in format=time max-buffers=2 caps=video/x-raw,format=BGRx,width={},height={},framerate=60/1 ! {elements} ! appsink name=out sync=false max-buffers=2 enable-last-sample=false", from.0, from.1);
    let pipeline = gst::parse::launch(&text).map_err(|e| e.to_string())?.downcast::<gst::Pipeline>().map_err(|_| "is no pipeline")?;
    let source = pipeline.by_name("in").and_then(|e| e.downcast::<AppSrc>().ok()).ok_or("has no source")?;
    let sink = pipeline.by_name("out").and_then(|e| e.downcast::<AppSink>().ok()).ok_or("has no sink")?;
    let result = (|| {
        pipeline.set_state(gst::State::Playing).map_err(|_| "didn't start")?;
        let frame = gst::Buffer::from_mut_slice(screen(from));
        let mut began = Instant::now();
        for n in 0..WARM + COUNTED {
            if n == WARM {
                began = Instant::now();
            }
            let mut buffer = frame.copy();
            buffer.make_mut().set_pts(gst::ClockTime::from_mseconds(n as u64 * 16));
            source.push_buffer(buffer).map_err(|_| "took no picture")?;
            let sample = sink.try_pull_sample(gst::ClockTime::from_mseconds(1000)).ok_or("made no picture")?;
            // Reading waits for the card to finish, which later pictures do for the earlier ones.
            if n + 1 == WARM || n + 1 == WARM + COUNTED {
                check(&sample)?;
            }
        }
        Ok(began.elapsed() / COUNTED)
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
        assert!(run(&format!("videoconvert ! videoscale ! {to},colorimetry=bt709"), (640, 360), false).unwrap() < Duration::from_secs(1));
        for wrong in [
            format!("videoconvert ! videoscale ! {to},colorimetry=bt601"),
            format!("videoconvert ! videoscale ! videoflip method=horizontal-flip ! {to},colorimetry=bt709"),
        ] {
            let error = run(&wrong, (640, 360), false).unwrap_err();
            assert!(error.contains("colours wrong"), "{error}");
        }
        assert!(run("secpar_no_such_element", (640, 360), false).is_err());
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
        assert_eq!(choose("x264enc", (1920, 1080), (1280, 720), 60), None);
        assert_eq!(choose("vaapih264enc", (1920, 1080), (1280, 720), 60), None);
        assert_eq!(choose("vah264enc", (0, 0), (1280, 720), 60), None);
    }
    /// On a computer with a graphics card: `cargo test --lib graphics_card -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a graphics card with VA-API or CUDA"]
    fn the_graphics_card_converts_right() {
        gst::init().unwrap();
        for encoder in ["vah264enc", "nvh264enc"] {
            let path = path_for(encoder).unwrap();
            if path.elements.split(" ! ").any(|e| gst::ElementFactory::find(e).is_none()) {
                eprintln!("no {encoder} here");
                continue;
            }
            for (from, to) in [((1920, 1080), (1280, 720)), ((1920, 1080), (1920, 1080)), ((2560, 1440), (1920, 1080)), ((1366, 768), (1366, 768))] {
                eprintln!("{encoder} good: {}", trial(path, from, to, 60));
                let card = format!("{} ! video/x-raw({}),format=NV12,colorimetry=bt709,width={},height={}", path.elements, path.memory, to.0, to.1);
                run(&card, from, path.park).unwrap();
            }
        }
    }
}
