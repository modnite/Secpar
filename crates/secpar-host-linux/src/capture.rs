//! PipeWire -> low-latency encoder -> complete Annex-B access units.
//! Only the raw-frame queue is leaky; encoded dependent frames are never discarded.
use crate::portal::Portal;
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::AppSink;
use std::{collections::VecDeque, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering}, Condvar}, time::Duration};

#[derive(Clone, PartialEq)]
pub struct VideoOptions {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub codecs: Vec<String>,
    /// Settings › Picture: `auto`, `vaapi`, `nvenc` or `software`, and `fast`, `balanced` or `quality`.
    pub encoder: String,
    pub preset: String,
    /// The client can show 4:4:4 packed into a double-height 4:2:0 frame.
    pub chroma444: bool,
}
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub key: bool,
    pub width: u32,
    pub height: u32,
    pub capture_us: u64,
    /// When the encoder got the picture and when it was done with it, on the same clock.
    pub encode_us: u64,
    pub encoded_us: u64,
    /// Bit 0: made from the kept picture alone. Above it the number of a picture that is kept, or 0.
    pub mark: u32,
}
struct Encoder {
    factory: &'static str,
    codec: &'static str,
    raw: &'static str,
    properties: String,
    /// Secpar's own element runs in its place (`va_own`).
    own: bool,
}
/// Seconds between key frames nobody asked for. Each one spends bits on redrawing what is already
/// there, a regular pulse at low bitrates. Clients ask for one after a loss, so these only hide a
/// fault no app noticed.
const KEY_EVERY: u32 = 10;
/// The same for an encoder that ignored a request ([`Capture::ignores_requests`]).
const KEY_EVERY_UNASKED: u32 = 2;
/// Encoders that ignored a key frame request on this computer.
static NO_REQUESTS: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
fn ignored_requests(factory: &str) -> bool {
    NO_REQUESTS.lock().is_ok_and(|l| l.contains(&factory))
}
/// VA encoders that get a key frame by having their parameters set again ([`restart_group`]).
static BY_RESTART: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
/// Before 1.26 the VA encoders answer a key frame request with an intra picture that is no key frame:
/// clients that wait for one never saw it.
fn keys_by_restart(factory: &str) -> bool {
    let (major, minor, ..) = gst::version();
    (crate::gpus::is_va(factory) && (major, minor) < (1, 26)) || BY_RESTART.lock().is_ok_and(|l| l.contains(&factory))
}
/// A VA encoder starts a new group of pictures, with a key frame, whenever its bitrate is set, to the
/// same value too. False when the element has no bitrate.
fn restart_group(encoder: &gst::Element) -> bool {
    if encoder.find_property("bitrate").is_none() {
        return false;
    }
    let now = encoder.property_value("bitrate");
    encoder.set_property_from_value("bitrate", &now);
    true
}
/// Encoders that opened here and then kept failing while streaming: tried after all others until
/// the host restarts.
static FAILED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
/// Low power encoders that did not start here ([`Capture::go_low_power`]).
static NO_LOW_POWER: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
/// An encoder that fails again within this time is replaced instead of opened again.
const FAILS_AGAIN_WITHIN: Duration = Duration::from_secs(60);
/// Frames between key frames for `factory` (the VA plugins take at most 1024).
fn key_interval(factory: &str, fps: u32) -> u32 {
    let every = if ignored_requests(factory) { KEY_EVERY_UNASKED } else { KEY_EVERY };
    (fps.clamp(1, 120) * every).min(1024)
}
fn candidates(options: &VideoOptions) -> Vec<Encoder> {
    let mut result = Vec::new();
    let kbps = options.kbps.clamp(500, 100_000);
    let gop = |factory: &str| key_interval(factory, options.fps);
    for codec in &options.codecs {
        match codec.as_str() {
            "hevc" => {
                result.push(Encoder {
                    factory: "nvh265enc",
                    codec: "hevc",
                    raw: "NV12",
                    properties: format!(
                        "bitrate={kbps} gop-size={} bframes=0 zerolatency=true rc-mode=cbr", gop("nvh265enc")
                    ), own: false
                });
                result.push(Encoder {
                    factory: "vah265enc",
                    codec: "hevc",
                    raw: "NV12",
                    properties: format!("bitrate={kbps} key-int-max={} rate-control=cbr", gop("vah265enc")), own: false
                });
                // The only one on Intel GPUs without the older encoder (Arc, Core Ultra).
                result.push(Encoder {
                    factory: "vah265lpenc",
                    codec: "hevc",
                    raw: "NV12",
                    properties: format!("bitrate={kbps} key-int-max={} rate-control=cbr", gop("vah265lpenc")), own: false
                });
                result.push(Encoder {
                    factory: "vaapih265enc",
                    codec: "hevc",
                    raw: "NV12",
                    properties: format!("bitrate={kbps} keyframe-period={} rate-control=cbr", gop("vaapih265enc")), own: false
                });
            }
            "h264" => {
                result.push(Encoder {
                    factory: "nvh264enc",
                    codec: "h264",
                    raw: "NV12",
                    properties: format!(
                        "bitrate={kbps} gop-size={} bframes=0 zerolatency=true rc-mode=cbr", gop("nvh264enc")
                    ), own: false
                });
                result.push(Encoder {
                    factory: "vah264enc",
                    codec: "h264",
                    raw: "NV12",
                    properties: format!("bitrate={kbps} key-int-max={} rate-control=cbr", gop("vah264enc")), own: false
                });
                result.push(Encoder {
                    factory: "vah264lpenc",
                    codec: "h264",
                    raw: "NV12",
                    properties: format!("bitrate={kbps} key-int-max={} rate-control=cbr", gop("vah264lpenc")), own: false
                });
                result.push(Encoder {
                    factory: "vaapih264enc",
                    codec: "h264",
                    raw: "NV12",
                    properties: format!("bitrate={kbps} keyframe-period={} rate-control=cbr", gop("vaapih264enc")), own: false
                });
            }
            _ => {}
        }
    }
    // Hardware candidates are exhausted before choosing a CPU encoder.
    if options.codecs.iter().any(|c| c == "h264") {
        let speed = match options.preset.as_str() { "balanced" => "superfast", "quality" => "veryfast", _ => "ultrafast" };
        result.push(Encoder{factory:"x264enc",codec:"h264",raw:"I420",own:false,properties:format!("tune=zerolatency speed-preset={speed} bitrate={kbps} key-int-max={} bframes=0 byte-stream=true aud=true", gop("x264enc"))});
        result.push(Encoder {
            factory: "openh264enc",
            codec: "h264",
            raw: "I420",
            properties: format!(
                "bitrate={} gop-size={} complexity=low enable-frame-skip=false",
                kbps * 1000, gop("openh264enc")
            ), own: false
        });
    }
    // The owner's choice is tried first; the others stay behind it so a stream still starts.
    let family = |factory: &str| match factory {
        f if is_va(f) => "vaapi",
        "nvh264enc" | "nvh265enc" => "nvenc",
        _ => "software",
    };
    if options.encoder != "auto" {
        let kind = options.encoder.split(':').next().unwrap_or("");
        result.sort_by_key(|e| family(e.factory) != kind);
        // The other graphics chip's encoders under their own names, before the first chip's.
        let others: Vec<Encoder> = result.iter().filter_map(|e| Some(Encoder { factory: crate::gpus::on(&options.encoder, e.factory)?, codec: e.codec, raw: e.raw, properties: e.properties.clone(), own: false })).collect();
        result.splice(0..0, others);
    }
    if let Ok(failed) = FAILED.lock() {
        result.sort_by_key(|e| failed.contains(&e.factory));
    }
    // SECPAR_ENCODER=<gstreamer element> forces one encoder (for comparing them on a machine).
    if let Ok(only) = std::env::var("SECPAR_ENCODER") {
        result.retain(|e| e.factory == only);
    }
    // The VA encoders' buffer and speed. The buffer is a fixed number of kilobits, two seconds' worth
    // unless told: after a cut from 8 to 2 Mbps it still held eight seconds of the new rate.
    for e in result.iter_mut().filter(|e| crate::gpus::is_va(e.factory)) {
        e.properties.push_str(&format!(" cpb-size={}", cpb_kbits(kbps)));
        if crate::gpus::intel(e.factory) {
            if let Some(usage) = target_usage(&options.preset) {
                e.properties.push_str(&format!(" target-usage={usage}"));
            }
        }
    }
    // SECPAR_ENCODER_PROPS="name=value ..." is appended to the encoder's properties (for tuning on a machine).
    if let Ok(extra) = std::env::var("SECPAR_ENCODER_PROPS") {
        for e in &mut result {
            e.properties.push(' ');
            e.properties.push_str(extra.trim());
        }
    }
    result
}
/// Two seconds, the encoders' own choice for the bitrate they open with. A smaller one leaves less for
/// key frames and sudden motion, so the picture gets worse at the same bitrate.
fn cpb_kbits(kbps: u32) -> u32 {
    kbps * 2
}
/// Intel's scale for the preset: 1 is the best quality, 7 the fastest. The default preset leaves the
/// encoder at its own setting: 7 looks worse at the same bitrate.
fn target_usage(preset: &str) -> Option<u32> {
    match preset { "balanced" => Some(4), "quality" => Some(1), _ => None }
}
/// Makes the encoder see a live pipeline. The VA encoders ask upstream whether the source is live when their
/// input caps arrive, and keep a four frame output delay when it says no. `pipewiresrc` only starts saying yes
/// after its stream has started, which is after it announced the caps, so the answer at that moment is no:
/// every frame then left the encoder four frames late, which is 130 ms on a still screen at 30 frames/s
/// and the whole reason a pointer painted into the video trailed the real one. The source is live by nature.
fn claim_live(within: &gst::Bin, size: &str) {
    let Some(pad) = within.by_name(size).and_then(|e| e.static_pad("src")) else { return };
    pad.add_probe(gst::PadProbeType::QUERY_UPSTREAM, |_, info| {
        if let Some(gst::PadProbeData::Query(query)) = info.data.as_mut() {
            if let gst::QueryViewMut::Latency(latency) = query.view_mut() {
                latency.set(true, gst::ClockTime::ZERO, gst::ClockTime::NONE);
                return gst::PadProbeReturn::Handled;
            }
        }
        gst::PadProbeReturn::Ok
    });
}
/// Stops a size change downstream from reaching the PipeWire source. Changing the caps of the `size` filter makes
/// it send a reconfigure event upstream, which `pipewiresrc` answers by disconnecting its stream and connecting it
/// again. That throws away the buffers, makes the compositor renegotiate and has been seen to leave the stream
/// delivering nothing. Only the converters in between need to hear about it: they stop at the queue.
fn isolate_source(pipeline: &gst::Pipeline) {
    let Some(pad) = pipeline.by_name("isolate").and_then(|e| e.static_pad("src")) else { return };
    pad.add_probe(gst::PadProbeType::EVENT_UPSTREAM, |_, info| match info.data.as_ref() {
        Some(gst::PadProbeData::Event(event)) if event.type_() == gst::EventType::Reconfigure => gst::PadProbeReturn::Drop,
        _ => gst::PadProbeReturn::Ok,
    });
}
fn fit(native: (u32, u32), wanted: (u32, u32)) -> (u32, u32) {
    if wanted.0 == 0 || wanted.1 == 0 {
        return native;
    }
    let scale = (wanted.0 as f64 / native.0 as f64)
        .min(wanted.1 as f64 / native.1 as f64)
        .min(1.0);
    (
        ((native.0 as f64 * scale) as u32 & !1).max(2),
        ((native.1 as f64 * scale) as u32 & !1).max(2),
    )
}
/// What reaches the chain, and the time its frames take before the encoder.
#[derive(Default)]
struct Arrivals {
    /// Frames the screen handed over, to tell a slow encoder from a still screen.
    frames: AtomicU32,
    /// When the frame being converted left the queue, 0 for none.
    left: AtomicU64,
    converted: AtomicU32,
    converting_us: AtomicU64,
}
fn count_arrivals(pipeline: &gst::Pipeline, count: Arc<Arrivals>) {
    let Some(queue) = pipeline.by_name("isolate") else { return };
    let probe = |pad: Option<gst::Pad>, f: fn(&Arrivals)| {
        let count = count.clone();
        if let Some(pad) = pad {
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                f(&count);
                gst::PadProbeReturn::Ok
            });
        }
    };
    probe(queue.static_pad("sink"), |c| {
        c.frames.fetch_add(1, Ordering::Relaxed);
    });
    probe(queue.static_pad("src"), |c| c.left.store(crate::now_us(), Ordering::Relaxed));
    probe(pipeline.by_name("encoder").and_then(|e| e.static_pad("sink")), |c| {
        let left = c.left.swap(0, Ordering::Relaxed);
        if left != 0 {
            c.converting_us.fetch_add(crate::now_us().saturating_sub(left), Ordering::Relaxed);
            c.converted.fetch_add(1, Ordering::Relaxed);
        }
    });
}
/// The picture size of a packed (4:4:4) stream: explicit, with a width that is a multiple of 4 so
/// that a Y444 frame's planes lie exactly like the packed frame's (see `description`).
fn packed_size(native: (u32, u32), options: &VideoOptions) -> (u32, u32) {
    picture(native, (options.width, options.height), true)
}

fn description(
    source: &str,
    encoder: &Encoder,
    options: &VideoOptions,
    native: (u32, u32),
    packed: bool,
) -> String {
    let convert = conversion(source, encoder, options, native, packed, "size");
    whole_chain(source, &convert, encoder)
}
/// `description` with the graphics card converting (`convert`). Packed 4:4:4 stays on the processor.
fn description_on_card(source: &str, encoder: &Encoder, options: &VideoOptions, native: (u32, u32), path: crate::convert::Path) -> String {
    whole_chain(source, &on_card(options, native, path), encoder)
}
fn on_card(options: &VideoOptions, native: (u32, u32), path: crate::convert::Path) -> String {
    let size = (options.width != 0 && options.height != 0).then(|| fit(native, (options.width, options.height)));
    path.chain(size, options.fps.clamp(1, 120))
}
/// The picture a viewer who asked for `wanted` gets of a `native`-sized display.
pub fn picture(native: (u32, u32), wanted: (u32, u32), packed: bool) -> (u32, u32) {
    let (w, h) = fit(native, wanted);
    if packed { ((w & !3).max(4), h) } else { (w, h) }
}
fn whole_chain(source: &str, convert: &str, encoder: &Encoder) -> String {
    // Two tees. The screen's own frames go through `raw`: a viewer whose colour differs converts them
    // for itself there. The converted frames go through `split`: another viewer's encoder hangs off
    // it (`add_lane`).
    format!("{source} ! queue name=isolate leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! tee name=raw allow-not-linked=true ! {convert} ! tee name=split allow-not-linked=true ! {} ! appsink name=output sync=false max-buffers=2 drop=false enable-last-sample=false", encoder_tail(encoder, &encoder.properties, "encoder"))
}
/// Screen frames to what the encoder takes: 4:2:0, or packed 4:4:4. `size` names the caps filter that
/// sets the picture's size.
fn conversion(source: &str, encoder: &Encoder, options: &VideoOptions, native: (u32, u32), packed: bool, size: &str) -> String {
    let fps = options.fps.clamp(1, 120);
    let resolution = if options.width == 0 || options.height == 0 {
        String::new()
    } else {
        let (w, h) = fit(native, (options.width, options.height));
        format!(",width={w},height={h}")
    };
    // GPU frames (DMA-BUF) are imported by OpenGL (EGL) and colour-converted on the GPU, then read back as
    // the encoder's format, for any encoder. System-memory frames convert on the CPU. The last caps filter
    // is named "size": changing its caps resizes the running stream (see `Capture::set_size`).
    // CPU conversion and scaling use up to four threads: one thread held a Linux laptop to about 27 frames a second.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let (convert, scale) = (format!("videoconvert n-threads={threads}"), format!("videoscale n-threads={threads}"));
    let convert = if source.contains("memory:DMABuf") { "glupload ! glcolorconvert ! gldownload".to_string() } else { convert.clone() };
    if packed {
        // 4:4:4 packed: Y444 at width w (a multiple of 4) has its Y, Cb and Cr planes one after another,
        // which is byte for byte a w by 2h NV12 frame holding Y, then Cb, then Cr pairs in the chroma
        // plane: the layout clients unpack. rawvideoparse reads the same bytes as that NV12 frame, in
        // new buffers. Relabelling the caps instead left Y444 video metadata on the buffers, which
        // encoders on GStreamer 1.28 refuse (the stream never started). The VA encoders read
        // rawvideoparse's buffers in the wrong layout (scrambled colours on a Linux laptop); passing them
        // through videoconvert first gives them frames they read correctly, and costs others nothing.
        let (w, h) = packed_size(native, options);
        format!("{convert} ! {scale} ! videorate drop-only=true ! capsfilter name={size} caps=video/x-raw,format=Y444,colorimetry=bt709,framerate={fps}/1,width={w},height={h} ! rawvideoparse use-sink-caps=false format=nv12 width={w} height={} framerate={fps}/1 colorimetry=bt709 ! videoconvert n-threads={threads} ! video/x-raw,format=NV12", h * 2)
    } else {
        format!("{convert} ! {scale} ! videorate drop-only=true ! capsfilter name={size} caps=video/x-raw,format={},framerate={fps}/1{resolution}",encoder.raw)
    }
}
/// The encoder, its parser and the byte-stream caps, with `properties` and the encoder named `name`.
fn encoder_tail(encoder: &Encoder, properties: &str, name: &str) -> String {
    if encoder.own {
        return format!("{} ! video/x-{},stream-format=byte-stream,alignment=au", crate::va_own::describe(encoder.factory, properties, name), if encoder.codec == "hevc" { "h265" } else { "h264" });
    }
    let (parser, caps) = if encoder.codec == "hevc" { ("h265parse", "video/x-h265") } else { ("h264parse", "video/x-h264") };
    format!("{} name={name} {properties} ! {parser} config-interval=-1 ! {caps},stream-format=byte-stream,alignment=au", encoder.factory)
}
/// `properties` with every `bitrate=` set for `kbps` (openh264enc counts bits a second).
fn with_bitrate(encoder: &Encoder, kbps: u32) -> String {
    let value = if encoder.factory == "openh264enc" { kbps.clamp(500, 100_000) * 1000 } else { kbps.clamp(500, 100_000) };
    encoder.properties.split(' ').map(|p| match p.split_once('=') {
        Some(("bitrate", _)) => format!("bitrate={value}"),
        Some(("cpb-size", _)) => format!("cpb-size={}", cpb_kbits(value)),
        _ => p.to_string(),
    }).collect::<Vec<_>>().join(" ")
}
/// When each picture went into an encoder: its running time and our clock, both in µs.
type EncodeTimes = Arc<Mutex<VecDeque<(u64, u64)>>>;
fn time_encoder(encoder: Option<gst::Element>) -> EncodeTimes {
    let times = EncodeTimes::default();
    if let Some(pad) = encoder.and_then(|e| e.static_pad("sink")) {
        let into = times.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
            let pts = info.buffer().and_then(|b| b.pts());
            let segment = pad.sticky_event::<gst::event::Segment>(0).and_then(|s| s.segment().clone().downcast::<gst::ClockTime>().ok());
            if let Some(at) = pts.map(|p| segment.and_then(|s| s.to_running_time(p)).unwrap_or(p)) {
                let mut times = into.lock().unwrap();
                if times.len() >= 16 { times.pop_front(); }
                times.push_back((at.useconds(), crate::now_us()));
            }
            gst::PadProbeReturn::Ok
        });
    }
    times
}
/// Another viewer's encoder on the same converted frames (see `secpar_host_core::lanes`).
struct Lane {
    times: EncodeTimes,
    id: u32,
    bin: gst::Bin,
    sink: AppSink,
    /// The tee it hangs off and its pad there.
    tee: gst::Element,
    pad: gst::Pad,
    look: Look,
    /// Frames go in while this is true.
    open: Arc<Mutex<bool>>,
    /// Pictures from before are for viewers who left: a VA encoder keeps its last one until the next goes in.
    from: u64,
    /// Why it stopped working.
    error: Option<String>,
}
/// Wakes the video thread when any encoder has a frame.
#[derive(Default)]
struct Ready {
    came: Mutex<bool>,
    wake: Condvar,
}
impl Ready {
    fn watch(self: &Arc<Self>, sink: &AppSink) {
        let ready = self.clone();
        sink.set_callbacks(gstreamer_app::AppSinkCallbacks::builder().new_sample(move |_| {
            *ready.came.lock().unwrap() = true;
            ready.wake.notify_one();
            Ok(gst::FlowSuccess::Ok)
        }).build());
    }
}
/// The portal's stream as plain system-memory frames. KDE offers GPU buffers with tiling modifiers that
/// the GStreamer plugins can't always import ("error alloc buffers", "Invalid caps ... DMABuf"). On
/// a Linux laptop the VA import of its DMA-BUF frames also fails on a driver size mismatch, and converting
/// system frames on the GPU measured slower than on the CPU, so frames are copied. `keepalive-time`
/// resends the last frame while the screen is still: Wayland only sends frames when something changes.
///
/// `gpu_first` puts GPU (DMA-BUF) frames first. That suits a separate graphics card. On integrated graphics
/// the same chip draws the desktop, converts the frames and encodes them: a Linux laptop showing a WebGL page
/// streamed 5 to 9 frames a second converting on the GPU and 9 to 13 copying, so copies come first there.
fn source_variants(base: &str, fps: u32, native: (u32, u32), gpu_first: bool) -> Vec<String> {
    let keepalive = (2000 / fps.max(1)).max(10);
    // The source is pinned to the display's own size. Without this the size a client asks for travels
    // upstream through the converters, pipewiresrc offers it to the compositor and the whole PipeWire
    // stream is renegotiated: new buffers, and on a virtual output KWin even resizes the screen itself.
    // The video then stalls or the encoder is torn down mid-frame. Scaling belongs to `videoscale`.
    // The portal reports a logical size, which on a scaled (HiDPI) display is not the pixel size of the stream.
    // Pinning to it would then fail to negotiate, so the same sources without a pin follow as a fallback.
    let mut all = Vec::new();
    let mut sizes = vec![pinned(native)];
    if !sizes[0].is_empty() {
        sizes.push(String::new());
    }
    for fixed in &sizes {
        let dmabuf = ("dmabuf", format!("{base} keepalive-time={keepalive} ! video/x-raw(memory:DMABuf),format=DMA_DRM{fixed}"));
        let copy = ("copy", format!("{base} always-copy=true keepalive-time={keepalive} ! video/x-raw{fixed}"));
        if gpu_first { all.extend([dmabuf, copy]) } else { all.extend([copy, dmabuf]) }
        all.push(("plain", format!("{base} keepalive-time={keepalive} ! video/x-raw(ANY){fixed}")));
    }
    // SECPAR_CAPTURE=dmabuf|copy|plain|pipewire forces one way of taking the frames (for comparing them)
    if let Ok(only) = std::env::var("SECPAR_CAPTURE") {
        all.retain(|(name, _)| *name == only);
    }
    all.into_iter().map(|(_, v)| v).collect()
}
/// A PipeWire connection, node and pointer hub for a chain that starts with `pwscreen::SOURCE`.
fn screen_feed(portal: &Option<Arc<Portal>>) -> Result<(std::os::fd::OwnedFd, u32, Arc<crate::pwscreen::Hub>), String> {
    #[cfg(test)]
    if portal.is_none() {
        return tests::feed();
    }
    let portal = portal.as_ref().ok_or("no screen sharing session")?;
    Ok((portal.open_remote()?, portal.node_id, portal.pointer.clone()))
}
/// Our own PipeWire stream, feeding a chain's appsrc (`pwscreen::SOURCE`).
fn start_screen(src: gstreamer_app::AppSrc, portal: &Option<Arc<Portal>>, fps: u32, path: Option<crate::convert::Path>) -> Result<crate::pwscreen::PwScreen, String> {
    let keepalive = Duration::from_millis((2000 / fps.clamp(1, 120)).max(10) as u64);
    let (fd, node, hub) = screen_feed(portal)?;
    let layouts = if path.is_some_and(|p| p.dmabuf) { crate::convert::layouts() } else { Vec::new() };
    crate::pwscreen::start(fd, node, src, keepalive, hub, layouts)
}
/// A separate graphics card that encodes (NVENC): its frames stay on the GPU. Otherwise the graphics are
/// integrated and frames are copied first (see `source_variants`).
fn gpu_converts() -> bool {
    ["nvh264enc", "nvh265enc"].iter().any(|f| gst::ElementFactory::find(f).is_some())
}
/// Caps fields that pin a source to one size; nothing when the size is not known.
pub(crate) fn pinned(size: (u32, u32)) -> String {
    if size.0 == 0 || size.1 == 0 {
        String::new()
    } else {
        format!(",width={},height={}", size.0, size.1)
    }
}
pub struct Capture {
    pipeline: gst::Pipeline,
    sink: AppSink,
    encoder_name: &'static str,
    codec: &'static str,
    raw: &'static str,
    times: EncodeTimes,
    /// The encoder this chain runs, for more lanes like it.
    encoder: Encoder,
    lanes: Vec<Lane>,
    /// Encoders taken off the frames that can't be torn down (`keep_lanes`): the next lane takes one.
    /// They stay linked and running and get no frames, which to them is a still screen.
    spare: Vec<Lane>,
    keep_lanes: bool,
    /// The chain itself failed.
    error: Option<String>,
    ready: Arc<Ready>,
    next_lane: u32,
    packed: bool,
    /// The graphics card converts the frames (`convert`).
    on_card: bool,
    path: Option<crate::convert::Path>,
    race: crate::convert::Race,
    native: (u32, u32),
    size: (u32, u32),
    fps: u32,
    first: Option<EncodedFrame>,
    /// It reported an error or never gave a frame, so no later stream takes it over (`Idle`).
    bad: bool,
    /// The pipeline as it was written, see `same_chain`.
    text: String,
    /// Frames from the screen since the last [`Capture::arrived`].
    arrivals: Arc<Arrivals>,
    /// What this capture was built from, so a size change can build the same chain again.
    source: String,
    options: VideoOptions,
    /// When the encoder last failed and was opened again.
    failed: Option<std::time::Instant>,
    /// The chain that will take over from this one, while it starts.
    coming: Option<Coming>,
    /// Our own PipeWire stream, when the chain starts with its appsrc.
    _screen: Option<crate::pwscreen::PwScreen>,
    _portal: Option<Arc<Portal>>,
}
/// What an encoder makes of the screen: its colour, the size asked for (0 x 0: the display's own) and
/// its frame rate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Look {
    pub packed: bool,
    pub size: (u32, u32),
    pub fps: u32,
}
/// What a running stream changes about its chain.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Change {
    pub size: Option<(u32, u32)>,
    pub fps: Option<u32>,
    pub colour: Option<bool>,
    /// Another encoder joins, with this colour ([`Capture::add_lane`]).
    pub beside: Option<bool>,
}
/// A chain being built while the old one runs on.
struct Coming {
    options: VideoOptions,
    card: bool,
    answer: std::sync::mpsc::Receiver<Result<Capture, String>>,
    done: Option<Box<Result<Capture, String>>>,
    /// When somebody last wanted it.
    asked: std::time::Instant,
}
/// A chain nobody has wanted for this long is dropped.
const UNWANTED: Duration = Duration::from_millis(300);
impl Coming {
    fn is(&self, options: &VideoOptions, card: bool) -> bool {
        let o = &self.options;
        // The bitrate is set again when it takes over.
        card == self.card && VideoOptions { kbps: 0, ..o.clone() } == VideoOptions { kbps: 0, ..options.clone() }
    }
    fn ready(&mut self) -> bool {
        if self.done.is_none() {
            self.done = match self.answer.try_recv() {
                Ok(answer) => Some(Box::new(answer)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Box::new(Err("the new encoder's thread stopped".into()))),
                Err(_) => None,
            };
        }
        self.done.is_some()
    }
}
impl Capture {
    pub fn start(portal: Arc<Portal>, options: VideoOptions) -> Result<Self, String> {
        gst::init().map_err(|_| "Could not initialize GStreamer.")?;
        let source = format!(
            "pipewiresrc fd={} path={} do-timestamp=true",
            portal.fd(),
            portal.node_id
        );
        // PipeWire may offer DMA-BUF buffers (with GPU-specific modifiers) that this pipeline can't
        // allocate: "error alloc buffers: Invalid argument". The next variant asks for copies instead.
        let mut failures = Vec::new();
        let mut variants = source_variants(&source, options.fps.clamp(1, 120), (portal.width, portal.height), gpu_converts());
        // With the pointer apart, only our own PipeWire stream sees where it is (`pwscreen`). The
        // `pipewiresrc` ways stay behind it: a picture with the pointer tracked from input beats none.
        if portal.cursor == crate::pointer::CursorMode::Metadata && std::env::var("SECPAR_CAPTURE").map_or(true, |v| v == "pipewire") {
            variants.insert(0, crate::pwscreen::SOURCE.to_string());
        }
        for variant in variants {
            match Self::from_source(&variant, (portal.width, portal.height), options.clone(), Some(portal.clone())) {
                Ok(capture) => return Ok(capture),
                Err(error) => failures.push(error),
            }
        }
        Err(if failures.is_empty() { "Could not start desktop capture.".into() } else { failures.join(" / ") })
    }
    fn from_source(
        source: &str,
        native: (u32, u32),
        options: VideoOptions,
        portal: Option<Arc<Portal>>,
    ) -> Result<Self, String> {
        Self::build(source, native, options, portal, None, true)
    }
    /// `only` limits the encoders to one factory: a size change builds the chain that is already known to work.
    /// `card`: the graphics card may convert.
    fn build(
        source: &str,
        native: (u32, u32),
        options: VideoOptions,
        portal: Option<Arc<Portal>>,
        only: Option<&str>,
        card: bool,
    ) -> Result<Self, String> {
        let mut failures = Vec::new();
        // 4:4:4 first when the client asked for it; normal colour when no encoder takes it.
        let tries: &[bool] = if options.chroma444 && gst::ElementFactory::find("rawvideoparse").is_some() { &[true, false] } else { &[false] };
        let software = |f: &str| f == "x264enc" || f == "openh264enc";
        let gpu = options.encoder != "software" && candidates(&options).iter().any(|e| !software(e.factory) && gst::ElementFactory::find(e.factory).is_some());
        for &packed in tries {
        for mut encoder in candidates(&options) {
            // A GPU that refuses the taller frame of full colour (H.264 ends at 4096 lines) still encodes
            // normal colour far faster than the processor manages the taller one.
            if packed && gpu && only.is_none() && software(encoder.factory) {
                continue;
            }
            if only.is_some_and(|o| o != encoder.factory) || gst::ElementFactory::find(encoder.factory).is_none() {
                continue;
            }
            let card = (card && !packed)
                .then(|| crate::convert::choose(encoder.factory, source, native, fit(native, (options.width, options.height)), options.fps.clamp(1, 120)))
                .flatten();
            let mut card_failed = false;
            let mut own_failed = false;
            let own = if crate::va_own::fits(encoder.factory) { &[true, false][..] } else { &[false] };
            for (path, own) in card.map(Some).into_iter().chain([None]).flat_map(|p| own.iter().map(move |&o| (p, o))) {
            encoder.own = own;
            let text = match path {
                Some(path) => description_on_card(source, &encoder, &options, native, path),
                None => description(source, &encoder, &options, native, packed),
            };
            if is_va(encoder.factory) {
                if let Some(capture) = Self::take_over(&text, native, &options, &portal, path) {
                    return Ok(capture);
                }
            }
            let pipeline = match gst::parse::launch(&text) {
                Ok(p) => match p.downcast::<gst::Pipeline>() {
                    Ok(p) => p,
                    Err(_) => {failures.push(format!("{}: invalid capture pipeline",encoder.factory));continue;}
                },
                Err(error) => {failures.push(format!("{}: {error}",encoder.factory));continue;}
            };
            claim_live(pipeline.upcast_ref(), "size");
            isolate_source(&pipeline);
            let times = time_encoder(pipeline.by_name("encoder"));
            let arrivals = Arc::new(Arrivals::default());
            count_arrivals(&pipeline, arrivals.clone());
            // Our own PipeWire stream feeds the chain's appsrc (`pwscreen::SOURCE`).
            let screen = match pipeline.by_name("screen").and_then(|e| e.downcast::<gstreamer_app::AppSrc>().ok()) {
                None => None,
                Some(src) => {
                    match start_screen(src, &portal, options.fps, path) {
                        Ok(screen) => Some(screen),
                        Err(error) => {
                            failures.push(format!("{}: {error}", encoder.factory));
                            continue;
                        }
                    }
                }
            };
            let Some(sink) = pipeline
                .by_name("output")
                .and_then(|e| e.downcast::<AppSink>().ok())
            else {
                failures.push(format!("{}: missing encoded output",encoder.factory));
                let _ = pipeline.set_state(gst::State::Null);
                continue;
            };
            if is_va(encoder.factory) && !reserve_va_chain(&VA_CHAINS, MAX_VA_CHAINS) {
                failures.push(format!("{}: VA encoder memory limit reached for this host process", encoder.factory));
                let _ = pipeline.set_state(gst::State::Null);
                continue;
            }
            let ready = Arc::new(Ready::default());
            ready.watch(&sink);
            goes_on(&sink, encoder.factory);
            if pipeline.set_state(gst::State::Playing).is_err() {
                failures.push(format!("{}: {}",encoder.factory,pipeline_error(&pipeline).unwrap_or_else(||"could not start capture".into())));
                discard(pipeline, encoder.factory);
                continue;
            }
            let mut capture = Self {
                times,
                pipeline,
                sink,
                encoder_name: encoder.factory,
                codec: encoder.codec,
                raw: encoder.raw,
                encoder: Encoder { factory: encoder.factory, codec: encoder.codec, raw: encoder.raw, properties: encoder.properties.clone(), own },
                lanes: Vec::new(),
                spare: Vec::new(),
                keep_lanes: is_va(encoder.factory),
                error: None,
                ready,
                next_lane: 1,
                packed,
                on_card: path.is_some(),
                path,
                race: Default::default(),
                native,
                size: if packed { packed_size(native, &options) } else { fit(native, (options.width, options.height)) },
                fps: options.fps.clamp(1, 120),
                first: None,
                bad: false,
                text,
                arrivals,
                source: source.to_string(),
                options: options.clone(),
                failed: None,
                coming: None,
                _screen: screen,
                _portal: portal.clone(),
            };
            // Establish negotiated pixel dimensions before sending stream.ready. The
            // portal's logical size is not necessarily its pixel size on HiDPI.
            match capture.first_frame(Duration::from_secs(2)) {
                Ok(Some(frame)) => {
                    // A picture smaller than the display says nothing about the display's own size.
                    if fit(native, (options.width, options.height)) == native {
                        capture.native = (frame.width, frame.height);
                    }
                    eprintln!("secpar: capture {} {} asked {}x{} display {}x{} first frame {}x{}, converted on the {}", encoder.factory, encoder.codec, options.width, options.height, native.0, native.1, frame.width, frame.height, if path.is_some() { "graphics card" } else { "processor" });
                    capture.size = (frame.width, frame.height);
                    capture.first = Some(frame);
                    if card_failed {
                        crate::convert::give_up(failures.last().map_or("", |f| f));
                    }
                    if own_failed && !own {
                        crate::va_own::give_up(failures.last().map_or("", |f| f));
                    }
                    return Ok(capture);
                }
                Ok(None) => failures.push(format!("{}: no encoded frame received within 2 seconds",encoder.factory)),
                Err(error) => failures.push(format!("{}: {error}",encoder.factory)),
            }
            capture.bad = true;
            // Only the encoder differs between the two tries on the card.
            card_failed |= path.is_some() && !own;
            own_failed |= own;
            }
        }
        }
        Err(if failures.is_empty() {"No compatible GStreamer encoder is installed. Install gst-plugins-ugly (x264) or the VA/NVENC plugins.".into()}else{format!("Could not start desktop capture: {}",failures.join("; "))})
    }
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    pub fn fps(&self) -> u32 {
        self.fps
    }
    pub fn codec(&self) -> &'static str {
        self.codec
    }
    pub fn encoder_name(&self) -> &'static str {
        self.encoder_name
    }
    /// Resizes the running stream to fit `wanted` (0x0 = the display's own size) and starts it with a keyframe.
    /// Returns the new size, or None when the stream could not be resized (it then keeps running as it was).
    ///
    /// Software encoders renegotiate in place. A VA encoder is not asked to: changing its input size makes it
    /// destroy and recreate its VA context, and destroying that context aborts the whole process on Intel's
    /// iHD driver (the same crash `discard` works around). It gets a new chain beside the old one instead, and
    /// the old one is parked like on a disconnect.
    /// Frames carry 4:4:4 packed into twice the picture's height.
    pub fn packed(&self) -> bool {
        self.packed
    }
    pub fn set_size(&mut self, wanted: (u32, u32)) -> Option<(u32, u32)> {
        // Several encoders share the frames: the picture keeps its size until one viewer has it alone.
        if !self.lanes.is_empty() {
            return None;
        }
        if fit(self.native, wanted) == self.size {
            (self.options.width, self.options.height) = wanted; // another way to ask for what is on
            return None;
        }
        // A packed stream's two caps (Y444 and the relabelled frame) change together with a new chain.
        if is_va(self.encoder_name) {
            if !self.room_for(&VideoOptions { width: wanted.0, height: wanted.1, ..self.options.clone() }) {
                return None;
            }
            return self.set_size_by_new_chain(wanted);
        }
        if self.packed || self.on_card {
            return self.set_size_by_new_chain(wanted);
        }
        self.set_size_in_place(wanted)
    }
    fn set_size_in_place(&mut self, wanted: (u32, u32)) -> Option<(u32, u32)> {
        let filter = self.pipeline.by_name("size")?;
        let (w, h) = fit(self.native, wanted);
        let mut caps = gst::Caps::builder("video/x-raw").field("format", self.raw).field("framerate", gst::Fraction::new(self.fps as i32, 1));
        if wanted.0 != 0 && wanted.1 != 0 {
            caps = caps.field("width", w as i32).field("height", h as i32);
        }
        filter.set_property("caps", caps.build());
        self.size = (w, h);
        self.options.width = wanted.0;
        self.options.height = wanted.1;
        Some((w, h))
    }
    /// The encoder made no key frame when asked: from now on it gets one every two seconds, as a
    /// lost picture would otherwise stay broken. True when this stream's chain was built again for it.
    pub fn ignores_requests(&mut self) -> bool {
        if self.encoder.own {
            return false; // the next picture is one, however late the answer
        }
        if crate::gpus::is_va(self.encoder_name) && !keys_by_restart(self.encoder_name) {
            if let Ok(mut l) = BY_RESTART.lock() {
                l.push(self.encoder_name);
            }
            eprintln!("secpar: {} makes no key frame when asked; its parameters are set again for one", self.encoder_name);
            return false; // the caller asks again
        }
        if ignored_requests(self.encoder_name) {
            return false; // already at two seconds
        }
        if let Ok(mut l) = NO_REQUESTS.lock() {
            l.push(self.encoder_name);
        }
        eprintln!("secpar: {} makes no key frame when asked; one every {KEY_EVERY_UNASKED} s instead", self.encoder_name);
        if !self.lanes.is_empty() || !self.room_for(&self.options) {
            return false;
        }
        self.new_chain(self.options.clone()).is_some()
    }
    fn set_size_by_new_chain(&mut self, wanted: (u32, u32)) -> Option<(u32, u32)> {
        let mut options = self.options.clone();
        options.width = wanted.0;
        options.height = wanted.1;
        self.new_chain(options)
    }
    /// The same source and encoder built again with other options, taking over from this chain.
    fn new_chain(&mut self, options: VideoOptions) -> Option<(u32, u32)> {
        self.new_chain_on(options, true)
    }
    fn new_chain_on(&mut self, options: VideoOptions, card: bool) -> Option<(u32, u32)> {
        self.new_chain_with(options, Some(self.encoder_name), card)
    }
    fn new_chain_with(&mut self, options: VideoOptions, only: Option<&str>, card: bool) -> Option<(u32, u32)> {
        if let Some(coming) = self.coming.take() {
            if only == Some(self.encoder_name) && coming.is(&options, card) {
                let mut fresh = match coming.done {
                    Some(done) => *done,
                    None => coming.answer.recv().unwrap_or_else(|_| Err("the new encoder's thread stopped".into())),
                }.inspect_err(|e| eprintln!("secpar: {e}")).ok()?;
                if fresh.options.kbps != options.kbps {
                    fresh.set_bitrate(options.kbps);
                }
                return Some(self.give_way(fresh));
            }
        }
        // two captures of one stream would compete for its frames while the new one starts
        let _ = self.pipeline.set_state(gst::State::Paused);
        match Self::build(&self.source, self.native, options, self._portal.clone(), only, card) {
            Ok(fresh) => Some(self.give_way(fresh)),
            Err(_) => {
                let _ = self.pipeline.set_state(gst::State::Playing);
                None
            }
        }
    }
    /// The new chain in place of this one, which is parked.
    fn give_way(&mut self, mut fresh: Capture) -> (u32, u32) {
        std::mem::swap(self, &mut fresh);
        std::mem::swap(&mut self.race, &mut fresh.race);
        self.race.restart();
        self.size
    }
    /// Whether two chains can take the same screen's frames. Each of our own PipeWire streams gets
    /// all of them; `pipewiresrc` elements on one connection share them out.
    fn runs_beside(&self) -> bool {
        !self.source.starts_with("pipewiresrc")
    }
    /// The options and place of conversion of the chain that `change` needs; None when this one can
    /// make it, or it can't be made.
    fn chain_for(&self, change: Change) -> Option<(VideoOptions, bool)> {
        let (mut options, va) = (self.options.clone(), is_va(self.encoder_name));
        let comes = |o: &VideoOptions, card| self.coming.as_ref().is_some_and(|c| c.is(o, card));
        if let Some(packed) = change.beside {
            let moves = self.lanes.is_empty() && self.leaves_card(packed);
            return (moves && (comes(&options, false) || VA_CHAINS.load(Ordering::Relaxed) + 2 <= MAX_VA_LANES)).then_some((options, false));
        }
        // Encoders that take this one's pictures keep theirs.
        let in_place = self.lanes.is_empty() && !(va || self.packed || self.on_card);
        let mut needed = false;
        let same = |s| self.picture(Look { size: s, ..self.look() }) == self.picture(self.look());
        if let Some(size) = change.size.filter(|&s| !same(s)) {
            (options.width, options.height) = size;
            needed |= !in_place;
        }
        if let Some(fps) = change.fps.map(|f| f.clamp(1, 120)).filter(|&f| f != self.fps) {
            options.fps = fps;
            needed |= !in_place;
        }
        if let Some(on) = change.colour.filter(|&on| on != self.packed) {
            options.chroma444 = on;
            needed = true;
        }
        // What a VA chain holds is only freed when the host exits. The last ones are kept for the
        // picture of a viewer who has it alone.
        let spared = !va || self.lanes.is_empty() || (change.size, change.fps) == (None, None) || VA_CHAINS.load(Ordering::Relaxed) < MAX_VA_LANES;
        (needed && (comes(&options, true) || (spared && self.room_for(&options)))).then_some((options, true))
    }
    /// What the chain's own encoder makes.
    pub fn look(&self) -> Look {
        Look { packed: self.packed, size: self.requested(), fps: self.fps }
    }
    /// The picture's size with `look`.
    pub fn picture(&self, look: Look) -> (u32, u32) {
        picture(self.native, look.size, look.packed)
    }
    /// The display's size.
    pub fn native(&self) -> (u32, u32) {
        self.native
    }
    /// Whether two of them come out the same, so that one conversion does for both.
    pub fn alike(&self, a: Look, b: Look) -> bool {
        (a.packed, a.fps) == (b.packed, b.fps) && self.picture(a) == self.picture(b)
    }
    /// A new chain for another picture while more encoders run. They go with the old one, as after
    /// [`Capture::set_colour`]. None when it can't be had.
    pub fn set_look(&mut self, look: Look, kbps: u32) -> Option<()> {
        let change = Change { size: Some(look.size), fps: Some(look.fps), colour: Some(look.packed), ..Change::default() };
        let (options, card) = self.chain_for(change)?;
        self.new_chain_on(VideoOptions { kbps, ..options }, card).map(|_| ())
    }
    /// Its frames never reach the system's memory, where the other colour is converted: the processor
    /// has to take over for both.
    fn leaves_card(&self, packed: bool) -> bool {
        packed != self.packed && self.on_card && is_va(self.encoder_name) && (!packed || gst::ElementFactory::find("rawvideoparse").is_some())
    }
    /// Whether `change` can be made now without a pause. Until then its chain starts beside this one,
    /// which runs on: ask again. `others`: the bitrate and picture of the encoders it needs besides its own.
    pub fn prepared(&mut self, change: Change, others: &[(u32, Look)]) -> bool {
        if !self.runs_beside() {
            return true;
        }
        let Some((options, card)) = self.chain_for(change) else { return true };
        if let Some(c) = &mut self.coming {
            if c.is(&options, card) {
                c.asked = std::time::Instant::now();
                return c.ready();
            }
            if c.asked.elapsed() < UNWANTED {
                return false; // one at a time
            }
            self.coming = None;
        }
        let (tell, answer) = std::sync::mpsc::channel();
        let (source, native, portal, only, ready) = (self.source.clone(), self.native, self._portal.clone(), self.encoder_name, self.ready.clone());
        let (others, wanted) = (others.to_vec(), options.clone());
        let started = std::thread::Builder::new().name("secpar-next-chain".into()).spawn(move || {
            let t0 = std::time::Instant::now();
            let fresh = Self::build(&source, native, wanted, portal, Some(only), card).map(|mut fresh| {
                fresh.warm(&others);
                eprintln!("secpar: new encoder in {} ms, beside the running one", t0.elapsed().as_millis());
                fresh
            });
            // Nobody waits for it any more: it is parked here.
            let _ = tell.send(fresh);
            *ready.came.lock().unwrap() = true;
            ready.wake.notify_one();
        });
        if started.is_err() {
            return true;
        }
        self.coming = Some(Coming { options, card, answer, done: None, asked: std::time::Instant::now() });
        false
    }
    /// Lets go of a new chain nobody wants any more.
    pub fn forget_unwanted(&mut self) {
        if self.coming.as_ref().is_some_and(|c| c.asked.elapsed() >= UNWANTED) {
            self.coming = None;
        }
    }
    /// Encoders ready for the next [`Capture::add_lane`].
    fn warm(&mut self, others: &[(u32, Look)]) {
        for &(kbps, look) in others {
            self.add_lane_with(kbps, look);
        }
        for lane in self.lanes.drain(..) {
            *lane.open.lock().unwrap() = false;
            self.spare.push(lane);
        }
    }
    /// After an encoder failed: the same one opened again, and on a second failure within a minute the
    /// next one that works, in H.264. True when the stream goes on, with a new chain that starts with
    /// a key frame and has only its own encoder. False when the error was not the encoder's.
    pub fn go_on(&mut self, error: &str) -> bool {
        // The chain's own is named "encoder". A lane's error never comes here: it ends only that lane.
        if !error.starts_with("encoder:") {
            return false;
        }
        let options = self.options.clone();
        if self.encoder.own {
            crate::va_own::give_up(error);
            if self.new_chain(options.clone()).is_some() {
                return true;
            }
        }
        let again = self.failed.is_some_and(|t| t.elapsed() < FAILS_AGAIN_WITHIN);
        if !again && self.new_chain(options.clone()).is_some() {
            self.failed = Some(std::time::Instant::now());
            eprintln!("secpar: the encoder failed ({error}); {} opened again", self.encoder_name);
            return true;
        }
        self.replace_encoder(options)
    }
    /// Another encoder than the one running, in H.264.
    fn replace_encoder(&mut self, mut options: VideoOptions) -> bool {
        let was = self.encoder_name;
        secpar_host_core::broken::mark(self.codec);
        if let Ok(mut l) = FAILED.lock() {
            if !l.contains(&was) {
                l.push(was);
            }
        }
        options.codecs = vec!["h264".into()];
        let changed = self.new_chain_with(options, None, true).is_some();
        eprintln!("secpar: {was} does not work here; {}", if changed { self.encoder_name } else { "no other encoder starts" });
        changed
    }
    /// HEVC that the GPU encodes slower than the frames come (Intel laptops without its fast mode):
    /// H.264 from here on, when the GPU has it. The chain is as after [`Capture::go_on`].
    pub fn leave_slow_hevc(&mut self) -> bool {
        if self.codec != "hevc" {
            return false;
        }
        let options = VideoOptions { codecs: vec!["h264".into()], ..self.options.clone() };
        let on_gpu = |f: &str| f != "x264enc" && f != "openh264enc" && gst::ElementFactory::find(f).is_some();
        let faster: Vec<&'static str> = candidates(&options).iter().map(|e| e.factory).filter(|f| on_gpu(f)).collect();
        let changed = faster.into_iter().any(|f| self.new_chain_with(options.clone(), Some(f), true).is_some());
        if changed {
            secpar_host_core::broken::mark("hevc");
        }
        changed
    }
    /// The low power encoder this GPU has beside the running one, unless it would not start here before.
    pub fn low_power(&self) -> Option<&'static str> {
        crate::gpus::low_power(self.encoder_name).filter(|f| !NO_LOW_POWER.lock().is_ok_and(|l| l.contains(f)))
    }
    /// Goes on with the low power encoder: same format, colour and size. The chain is as after
    /// [`Capture::go_on`]. It is only for a chip that can't keep up, as it draws a little worse for the
    /// same bitrate.
    pub fn go_low_power(&mut self) -> bool {
        let Some(factory) = self.low_power() else { return false };
        if self.new_chain_with(self.options.clone(), Some(factory), true).is_none() {
            if let Ok(mut l) = NO_LOW_POWER.lock() {
                l.push(factory);
            }
            return false;
        }
        true
    }
    /// A bitrate change makes this encoder start over with a key frame.
    pub fn bitrate_costs_a_key(&self) -> bool {
        crate::gpus::is_va(self.encoder_name) && !self.encoder.own
    }
    /// Another size or colour may cost a new chain, and there is room for those: the last ones are
    /// kept for changes a person asks for.
    pub fn can_change(&self) -> bool {
        self.lanes.is_empty() && (!is_va(self.encoder_name) || VA_CHAINS.load(Ordering::Relaxed) < MAX_VA_LANES)
    }
    /// A chain for `options` can be had: a new one, or one that stopped earlier.
    fn room_for(&self, options: &VideoOptions) -> bool {
        if !is_va(self.encoder_name) || VA_CHAINS.load(Ordering::Relaxed) < MAX_VA_CHAINS || self.coming.as_ref().is_some_and(|c| c.is(options, true)) {
            return true;
        }
        let what = |o: &VideoOptions| (fit(self.native, (o.width, o.height)), o.fps.clamp(1, 120), o.preset.clone());
        IDLE.lock().unwrap().iter().any(|i| {
            let c = &i.capture;
            c.encoder_name == self.encoder_name && c.source == self.source && c.native == self.native
                && (options.chroma444 || !c.packed) && what(&c.options) == what(options) && i.fits(&self._portal)
        })
    }
    /// A stopped chain written like `text`, going again for a new stream and starting with a key frame.
    fn take_over(text: &str, native: (u32, u32), options: &VideoOptions, portal: &Option<Arc<Portal>>, path: Option<crate::convert::Path>) -> Option<Self> {
        if NO_TAKING_OVER.load(Ordering::Relaxed) {
            return None;
        }
        let mut capture = {
            let mut idle = IDLE.lock().unwrap();
            let at = idle.iter().rposition(|i| same_chain(&i.capture.text, text) && i.fits(portal))?;
            idle.swap_remove(at).capture
        };
        let t0 = std::time::Instant::now();
        capture.hear_errors();
        capture.bad = capture.error.is_some();
        if capture.bad {
            return None;
        }
        // What it finished after its stream had ended.
        while capture.sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
        if let Some(src) = capture.pipeline.by_name("screen").and_then(|e| e.downcast::<gstreamer_app::AppSrc>().ok()) {
            capture._screen = Some(start_screen(src, portal, options.fps, path).ok()?);
        }
        (capture._portal, capture.options) = (portal.clone(), options.clone());
        capture.set_bitrate(options.kbps);
        let mut seen = 0;
        if capture.pipeline.set_state(gst::State::Playing).is_ok() {
            let from = crate::now_us();
            capture.request_keyframe();
            let mut asked = std::time::Instant::now();
            while t0.elapsed() < Duration::from_secs(1) {
                match capture.pull(Duration::from_millis(50)) {
                    // Pictures from before it stopped are of no use, a key frame among them neither.
                    Ok(Some(f)) if f.key && f.capture_us < from => capture.request_keyframe(),
                    Ok(Some(f)) if f.key => {
                        if fit(native, (options.width, options.height)) == native {
                            capture.native = (f.width, f.height);
                        }
                        eprintln!("secpar: {} {} {}x{} taken up again in {} ms", capture.encoder_name, capture.codec, f.width, f.height, t0.elapsed().as_millis());
                        capture.size = (f.width, f.height);
                        capture.first = Some(f);
                        return Some(capture);
                    }
                    Ok(Some(_)) => {
                        seen += 1;
                        // Now and then one that has just started again doesn't answer, however often it is asked
                        // (seen with GStreamer 1.28). Setting its parameters again always gives one.
                        if asked.elapsed() > Duration::from_millis(150) {
                            if capture.encoder.own || !capture.pipeline.by_name("encoder").is_some_and(|e| restart_group(&e)) {
                                capture.request_keyframe();
                            }
                            asked = std::time::Instant::now();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("secpar: a stopped {} failed: {e}", capture.encoder_name);
                        break;
                    }
                }
            }
        }
        // This one costs a second. The next streams get new chains right away.
        eprintln!("secpar: a stopped {} did not go again ({seen} pictures in {} ms); new ones from here on", capture.encoder_name, t0.elapsed().as_millis());
        NO_TAKING_OVER.store(true, Ordering::Relaxed);
        capture.bad = true;
        None
    }
    /// The size asked for, 0 x 0 for the display's own.
    pub fn requested(&self) -> (u32, u32) {
        (self.options.width, self.options.height)
    }
    pub fn preset(&self) -> &str {
        &self.options.preset
    }
    /// What the chain's own encoder was opened with or last told.
    pub fn kbps(&self) -> u32 {
        self.options.kbps
    }
    /// Changes the encoder's bitrate while it runs, and for any chain built after a size change.
    pub fn set_bitrate(&mut self, kbps: u32) {
        self.options.kbps = kbps;
        let Some(encoder) = self.pipeline.by_name("encoder") else { return };
        set_encoder_bitrate(&encoder, self.encoder_name, kbps);
    }
    pub fn request_keyframe(&self) {
        if !self.encoder.own && keys_by_restart(self.encoder_name) && self.pipeline.by_name("encoder").is_some_and(|e| restart_group(&e)) {
            return;
        }
        let event = gstreamer_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        let _ = self.sink.send_event(event);
    }
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<EncodedFrame>, String> {
        if let Some(frame) = self.first.take() {
            return Ok(Some(frame));
        }
        match self.pull(timeout) {
            Err(error) => self.recover_on_processor(error),
            Ok(Some(frame)) if self.lanes.is_empty() => Ok(Some(self.watch(frame))),
            frame => frame,
        }
    }
    /// Moves the conversion when the graphics card can't keep up (`convert::Race`). The new chain's
    /// first frame, a key frame, then takes this one's place.
    fn watch(&mut self, frame: EncodedFrame) -> EncodedFrame {
        let age = crate::now_us().saturating_sub(frame.capture_us);
        let Some(turn) = self.race.frame(self.on_card, age, self.fps, std::time::Instant::now()) else { return frame };
        let wanted = (self.options.width, self.options.height);
        if turn == crate::convert::Turn::TryProcessor {
            crate::convert::give_up("the graphics card is slow");
        } else {
            crate::convert::forgive();
        }
        let moved = self.room_for(&self.options) && self.set_size_by_new_chain(wanted).is_some();
        if !moved {
            self.race.settle();
            crate::convert::forgive();
        }
        self.first.take().unwrap_or(frame)
    }
    /// Waits for a new chain's first frame, and stops waiting as soon as the chain fails.
    fn first_frame(&mut self, timeout: Duration) -> Result<Option<EncodedFrame>, String> {
        let until = std::time::Instant::now() + timeout;
        loop {
            match self.pull(Duration::from_millis(100)) {
                Ok(None) if std::time::Instant::now() < until => {}
                other => return other,
            }
        }
    }
    /// A stream that fails while the graphics card converts goes on with the processor doing it.
    fn recover_on_processor(&mut self, error: String) -> Result<Option<EncodedFrame>, String> {
        if !self.on_card || !self.lanes.is_empty() {
            return Err(error);
        }
        crate::convert::give_up(&error);
        let wanted = (self.options.width, self.options.height);
        // Its first frame is a key frame.
        if self.set_size_by_new_chain(wanted).is_none() {
            crate::convert::forgive();
            return Err(error);
        }
        Ok(self.first.take())
    }
    fn pull(&mut self, timeout: Duration) -> Result<Option<EncodedFrame>, String> {
        if let Some(frame) = self.pull_from(&self.sink, &self.times, self.packed, timeout)? {
            return Ok(Some(frame));
        }
        self.hear_errors();
        self.bad |= self.error.is_some();
        self.error.take().map_or(Ok(None), Err)
    }
    /// Waits until an encoder has a frame, at most `most`.
    pub fn wait_frame(&self, most: Duration) {
        if self.first.is_some() {
            return;
        }
        let came = self.ready.came.lock().unwrap();
        let (mut came, _) = self.ready.wake.wait_timeout_while(came, most, |came| !*came).unwrap();
        *came = false;
    }
    /// Sorts the errors reported so far: one from a lane's encoder is that lane's alone.
    fn hear_errors(&mut self) {
        let Some(bus) = self.pipeline.bus() else { return };
        while let Some((lane, error)) = next_error(&bus) {
            let Some(name) = lane else {
                self.error.get_or_insert(error);
                continue;
            };
            if let Some(l) = self.lanes.iter_mut().find(|l| l.bin.name() == name) {
                l.error.get_or_insert(error);
            }
            self.spare.retain(|l| l.bin.name() != name);
        }
    }
    /// Frames the screen handed over since the last call.
    pub fn arrived(&self) -> u32 {
        self.arrivals.frames.swap(0, Ordering::Relaxed)
    }
    /// Time per frame between the queue and the encoder since the last call: the conversion.
    pub fn converting(&self) -> Duration {
        let us = self.arrivals.converting_us.swap(0, Ordering::Relaxed);
        Duration::from_micros(us / self.arrivals.converted.swap(0, Ordering::Relaxed).max(1) as u64)
    }
    /// A new frame rate, or None when the stream could not change (it then runs on as it was). As with
    /// the size, a VA encoder, a packed stream and one converted on the graphics card get a new chain, the
    /// others change in place.
    pub fn set_fps(&mut self, fps: u32) -> Option<u32> {
        let fps = fps.clamp(1, 120);
        if fps == self.fps {
            return Some(fps);
        }
        if !self.lanes.is_empty() {
            return None;
        }
        if self.packed || self.on_card || is_va(self.encoder_name) {
            let mut options = self.options.clone();
            options.fps = fps;
            self.rebuild(options)?;
        } else {
            let filter = self.pipeline.by_name("size")?;
            let mut caps = filter.property::<gst::Caps>("caps");
            caps.make_mut().set("framerate", gst::Fraction::new(fps as i32, 1));
            filter.set_property("caps", caps);
            (self.fps, self.options.fps) = (fps, fps);
        }
        Some(self.fps)
    }
    /// Full colour on or off for the chain's own encoder, at `kbps`, with a new chain that starts with a
    /// key frame. The other lanes go with the old one. None when it could not be built; `packed` says
    /// what it carries now.
    pub fn set_colour(&mut self, on: bool, kbps: u32) -> Option<()> {
        let mut options = self.options.clone();
        (options.chroma444, options.kbps) = (on, kbps);
        self.rebuild(options)
    }
    /// Another frame rate and colour in one new chain.
    pub fn set_rate(&mut self, fps: u32, on: bool, kbps: u32) -> Option<u32> {
        if !self.lanes.is_empty() {
            return None;
        }
        self.rebuild(VideoOptions { fps: fps.clamp(1, 120), chroma444: on, kbps, ..self.options.clone() })?;
        Some(self.fps)
    }
    fn rebuild(&mut self, options: VideoOptions) -> Option<()> {
        if !self.room_for(&options) {
            return None;
        }
        let t0 = std::time::Instant::now();
        self.new_chain(options)?;
        eprintln!("secpar: new encoder in {} ms", t0.elapsed().as_millis());
        Some(())
    }
    /// Puts a queue before the chain's own encoder once it isn't the only one. Without it the tee hands
    /// that encoder a frame and waits until it is done, and only then feeds the next one.
    fn free_first_encoder(&self) {
        let (Some(tee), Some(encoder)) = (self.pipeline.by_name("split"), self.pipeline.by_name("encoder")) else { return };
        if self.pipeline.by_name("first").is_some() {
            return;
        }
        let (Some(pad), Some(sink)) = (tee.static_pad("src_0"), encoder.static_pad("sink")) else { return };
        let Ok(queue) = gst::ElementFactory::make("queue").name("first")
            .property_from_str("leaky", "downstream").property("max-size-buffers", 1u32).property("max-size-bytes", 0u32).property("max-size-time", 0u64).build() else { return };
        if self.pipeline.add(&queue).is_err() {
            return;
        }
        let _ = queue.sync_state_with_parent();
        // Between two frames, so none is lost on the way.
        pad.add_probe(gst::PadProbeType::IDLE, move |pad, _| {
            let (Some(qsink), Some(qsrc)) = (queue.static_pad("sink"), queue.static_pad("src")) else { return gst::PadProbeReturn::Remove };
            let _ = pad.unlink(&sink);
            if qsrc.link(&sink).is_err() || pad.link(&qsink).is_err() {
                let _ = qsrc.unlink(&sink);
                let _ = pad.link(&sink);
            }
            gst::PadProbeReturn::Remove
        });
    }
    /// [`Capture::add_lane_with`], with the chain's own size and frame rate.
    #[cfg(test)]
    pub fn add_lane(&mut self, kbps: u32, packed: bool) -> Option<u32> {
        self.add_lane_with(kbps, Look { packed, ..self.look() })
    }
    /// Another encoder for the same screen, at `kbps`; its id for the calls below. One with the chain's
    /// own picture takes the converted frames, another size, frame rate or colour converts them once
    /// more. None when it won't start (a VA encoder past its limit, or a GStreamer error): the viewer
    /// shares one.
    pub fn add_lane_with(&mut self, kbps: u32, look: Look) -> Option<u32> {
        let packed = look.packed;
        if packed && gst::ElementFactory::find("rawvideoparse").is_none() {
            return None;
        }
        if self.leaves_card(packed) {
            let (options, card) = self.chain_for(Change { beside: Some(packed), ..Change::default() })?;
            self.new_chain_on(options, card)?;
        }
        self.hear_errors();
        if let Some(i) = self.spare.iter().position(|l| self.alike(l.look, look)) {
            let mut lane = self.spare.remove(i);
            lane.from = crate::now_us();
            let id = lane.id;
            // What it finished after its viewers had gone.
            while lane.sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
            *lane.open.lock().unwrap() = true;
            self.lanes.push(lane);
            self.set_lane_bitrate(id, kbps);
            return Some(id);
        }
        let va = is_va(self.encoder_name);
        // One of the last is kept for a viewer who joins.
        let most = if (look.size, look.fps) == (self.requested(), self.fps) { MAX_VA_LANES } else { MAX_VA_LANES - 1 };
        if va && !reserve_va_chain(&VA_CHAINS, most) {
            return None;
        }
        let id = self.open_lane(kbps, look);
        if id.is_none() && va {
            VA_CHAINS.fetch_sub(1, Ordering::Relaxed); // it never got a frame, so it holds nothing
        }
        id
    }
    fn open_lane(&mut self, kbps: u32, look: Look) -> Option<u32> {
        let own = self.alike(look, self.look());
        let tee = self.pipeline.by_name(if own { "split" } else { "raw" })?;
        self.free_first_encoder();
        let id = self.next_lane;
        let size = format!("size{id}");
        let options = VideoOptions { width: look.size.0, height: look.size.1, fps: look.fps, ..self.options.clone() };
        let convert = match self.path.filter(|_| !look.packed) {
            _ if own => String::new(),
            Some(path) => format!("{} ! ", on_card(&options, self.native, path).replacen("name=size ", &format!("name={size} "), 1)),
            None => format!("{} ! ", conversion(&self.source, &self.encoder, &options, self.native, look.packed, &size)),
        };
        // A leaky queue: a lane that falls behind drops raw frames instead of holding the others.
        let text = format!("queue leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! {convert}{} ! appsink name=out sync=false max-buffers=2 drop=false enable-last-sample=false",
            encoder_tail(&self.encoder, &with_bitrate(&self.encoder, kbps), &format!("encoder{id}")));
        let bin = gst::parse::bin_from_description(&text, true).ok()?;
        bin.set_property("name", format!("{LANE_BIN}{id}"));
        claim_live(&bin, &size);
        let sink = bin.by_name("out").and_then(|e| e.downcast::<AppSink>().ok())?;
        self.ready.watch(&sink);
        goes_on(&sink, self.encoder.factory);
        let times = time_encoder(bin.by_name(&format!("encoder{id}")));
        self.pipeline.add(&bin).ok()?;
        // Running before it is linked: a frame that met a stopped branch would stop the tee, and with
        // it every viewer.
        let started = bin.sync_state_with_parent().is_ok();
        let pad = started.then(|| tee.request_pad_simple("src_%u")).flatten();
        let open = Arc::new(Mutex::new(true));
        if let Some(pad) = &pad {
            feed_lane(pad, open.clone());
        }
        let linked = pad.as_ref().is_some_and(|pad| bin.static_pad("sink").is_some_and(|sink| pad.link(&sink).is_ok()));
        let Some(pad) = pad.clone().filter(|_| linked) else {
            if let Some(pad) = pad {
                tee.release_request_pad(&pad);
            }
            let _ = self.pipeline.remove(&bin);
            let _ = bin.set_state(gst::State::Null);
            return None;
        };
        self.next_lane += 1;
        self.lanes.push(Lane { times, id, bin, sink, tee, pad, look, open, from: 0, error: None });
        Some(id)
    }
    /// Takes a lane's encoder off the frames. One that can't be torn down waits for the next lane.
    pub fn remove_lane(&mut self, id: u32) {
        let Some(i) = self.lanes.iter().position(|l| l.id == id) else { return };
        let lane = self.lanes.remove(i);
        *lane.open.lock().unwrap() = false;
        if self.keep_lanes {
            if lane.error.is_none() {
                self.spare.push(lane);
            }
            return;
        }
        let tee = lane.tee.clone();
        let pipeline = self.pipeline.clone();
        // Unlinked only between buffers, so the tee never pushes into a branch that is stopping.
        let bin = lane.bin.clone();
        lane.pad.add_probe(gst::PadProbeType::IDLE, move |pad, _| {
            if let Some(peer) = pad.peer() {
                let _ = pad.unlink(&peer);
            }
            tee.release_request_pad(pad);
            bin.set_locked_state(true);
            let _ = bin.set_state(gst::State::Null);
            let _ = pipeline.remove(&bin);
            gst::PadProbeReturn::Remove
        });
    }
    /// The next frame of lane `id` (0: the first encoder, as `next_frame`). An error is that lane's
    /// own; the others go on.
    pub fn lane_frame(&mut self, id: u32, timeout: Duration) -> Result<Option<EncodedFrame>, String> {
        if id == 0 {
            return self.next_frame(timeout);
        }
        let Some(i) = self.lanes.iter().position(|l| l.id == id) else { return Ok(None) };
        let lane = &self.lanes[i];
        while let Some(frame) = self.pull_from(&lane.sink, &lane.times, lane.look.packed, timeout)? {
            if frame.capture_us >= lane.from || frame.key {
                return Ok(Some(frame));
            }
        }
        self.hear_errors();
        self.lanes[i].error.clone().map_or(Ok(None), Err)
    }
    pub fn set_lane_bitrate(&mut self, id: u32, kbps: u32) {
        if id == 0 {
            return self.set_bitrate(kbps);
        }
        if let Some(e) = self.lanes.iter().find(|l| l.id == id).and_then(|l| l.bin.by_name(&format!("encoder{}", l.id))) {
            set_encoder_bitrate(&e, self.encoder_name, kbps);
        }
    }
    fn own_encoder(&self, id: u32) -> Option<crate::va_own::SecparVaEnc> {
        let element = if id == 0 { self.pipeline.by_name("encoder") } else { self.lanes.iter().find(|l| l.id == id)?.bin.by_name(&format!("encoder{id}")) };
        element?.downcast().ok()
    }
    /// Has lane `id`'s encoder keep a picture a second to heal losses from. False when it can't.
    pub fn keep_pictures(&self, id: u32, on: bool) -> bool {
        self.own_encoder(id).is_some_and(|e| {
            e.keep(on);
            on
        })
    }
    /// The number of the picture it keeps now ([`EncodedFrame::mark`]).
    pub fn kept(&self, id: u32) -> u32 {
        self.own_encoder(id).map_or(0, |e| e.kept())
    }
    /// Its next picture is made from the kept one alone.
    pub fn go_back(&self, id: u32) {
        if let Some(e) = self.own_encoder(id) {
            e.go_back();
        }
    }
    pub fn lane_keyframe(&self, id: u32) {
        if id == 0 {
            return self.request_keyframe();
        }
        let Some(l) = self.lanes.iter().find(|l| l.id == id) else { return };
        if !self.encoder.own && keys_by_restart(self.encoder_name) && l.bin.by_name(&format!("encoder{id}")).is_some_and(|e| restart_group(&e)) {
            return;
        }
        let _ = l.sink.send_event(gstreamer_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build());
    }
    fn pull_from(&self, sink: &AppSink, times: &EncodeTimes, packed: bool, timeout: Duration) -> Result<Option<EncodedFrame>, String> {
        let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_nseconds(
            timeout.as_nanos().min(u64::MAX as u128) as u64,
        )) else {
            return Ok(None);
        };
        let buffer = sample.buffer().ok_or("Encoder returned an empty sample.")?;
        let caps = sample
            .caps()
            .and_then(|c| c.structure(0))
            .ok_or("Encoder omitted stream dimensions.")?;
        let width = caps
            .get::<i32>("width")
            .ok()
            .filter(|n| *n > 0)
            .ok_or("Encoder omitted stream width.")? as u32;
        let height = caps
            .get::<i32>("height")
            .ok()
            .filter(|n| *n > 0)
            .ok_or("Encoder omitted stream height.")? as u32;
        let map = buffer
            .map_readable()
            .map_err(|_| "Could not read an encoded frame.")?;
        let running = self
            .pipeline
            .current_running_time()
            .map(|t| t.nseconds())
            .unwrap_or(0);
        // Through the segment: the encoders shift their timestamps by hours and say so there. Read
        // without it, every picture looked as if it had been captured just now.
        let shown = buffer.pts().map(|p| {
            sample.segment().and_then(|s| s.downcast_ref::<gst::ClockTime>()).and_then(|s| s.to_running_time(p)).unwrap_or(p)
        });
        let age = shown.map(|p| running.saturating_sub(p.nseconds()) / 1000).unwrap_or(0);
        let encoded_us = crate::now_us();
        let capture_us = encoded_us.saturating_sub(age);
        let encode_us = shown.and_then(|p| times.lock().unwrap().iter().rfind(|t| t.0 == p.useconds()).map(|t| t.1));
        Ok(Some(EncodedFrame {
            data: map.as_slice().to_vec(),
            key: !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT),
            width,
            // the picture, not the packed frame
            height: if packed { height / 2 } else { height },
            capture_us,
            encode_us: encode_us.unwrap_or(capture_us).max(capture_us),
            encoded_us,
            mark: if self.encoder.own { u32::try_from(buffer.offset()).unwrap_or(0) } else { 0 },
        }))
    }
}
#[cfg(test)]
impl Capture {
    /// A moving test picture instead of a screen.
    pub(crate) fn synthetic(options: VideoOptions) -> Capture {
        gst::init().unwrap();
        Capture::from_source("videotestsrc is-live=true pattern=ball ! video/x-raw,width=320,height=180,framerate=60/1", (320, 180), options, None)
            .expect("Synthetic H264 encoder requires x264 or OpenH264; no desktop capture is involved")
    }
}
/// Whether an encoder answers key frame requests: a second and thirty frames without one mean no.
#[derive(Default)]
pub struct KeyWatch {
    asked: Option<std::time::Instant>,
    frames: u32,
}
impl KeyWatch {
    pub fn asked(&mut self, now: std::time::Instant) {
        if self.asked.is_none() {
            (self.asked, self.frames) = (Some(now), 0);
        }
    }
    /// One encoded frame; true (once) when the request went unanswered.
    pub fn frame(&mut self, key: bool, now: std::time::Instant) -> bool {
        let Some(at) = self.asked else { return false };
        self.frames += 1;
        let ignored = !key && self.frames >= 30 && now.duration_since(at) >= Duration::from_secs(1);
        if key || ignored {
            self.asked = None;
        }
        ignored
    }
}
fn set_encoder_bitrate(encoder: &gst::Element, factory: &str, kbps: u32) {
    let Some(spec) = encoder.find_property("bitrate") else { return };
    // openh264enc counts bits a second; the other encoders count kilobits.
    let value = if factory == "openh264enc" { kbps.saturating_mul(1000) } else { kbps };
    let value = match spec.value_type() {
        t if t == u32::static_type() => value.to_value(),
        t if t == i32::static_type() => (value.min(i32::MAX as u32) as i32).to_value(),
        t if t == u64::static_type() => (value as u64).to_value(),
        _ => return,
    };
    // Before the bitrate, which is what makes the encoder take both.
    if crate::gpus::is_va(factory) && encoder.find_property("cpb-size").is_some() {
        encoder.set_property("cpb-size", cpb_kbits(kbps));
    }
    encoder.set_property_from_value("bitrate", &value);
}
fn pipeline_error(pipeline: &gst::Pipeline) -> Option<String> {
    next_error(&pipeline.bus()?).map(|(_, error)| error)
}
/// What the bins of lanes are called, before their number.
const LANE_BIN: &str = "lane";
/// The next error on the bus, and the lane it came from (None: the chain itself).
fn next_error(bus: &gst::Bus) -> Option<(Option<gst::glib::GString>, String)> {
    let message=bus.pop_filtered(&[gst::MessageType::Error,gst::MessageType::Eos])?;
    let mut lane = None;
    let mut at = message.src().cloned();
    while let Some(o) = at {
        if o.is::<gst::Bin>() && o.name().starts_with(LANE_BIN) {
            lane = Some(o.name());
        }
        at = o.parent();
    }
    let error = match message.view() {
        gst::MessageView::Error(error)=>format!("{}: {}",error.src().map(|s|s.name().to_string()).unwrap_or_else(||"capture".into()),error.error()),
        _=>"Desktop capture ended before another frame was available".into(),
    };
    Some((lane, error))
}
/// Hands a lane its frames, and keeps its failure to itself: the tee stops for everyone when a branch
/// answers with an error.
fn feed_lane(pad: &gst::Pad, open: Arc<Mutex<bool>>) {
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let open = open.lock().unwrap();
        if !*open {
            return gst::PadProbeReturn::Drop;
        }
        let Some(lane) = pad.peer() else { return gst::PadProbeReturn::Ok };
        if let Some(gst::PadProbeData::Buffer(buffer)) = info.data.take() {
            let _ = lane.chain(buffer);
        }
        info.flow_res = Ok(gst::FlowSuccess::Ok);
        gst::PadProbeReturn::Handled
    });
}
/// Pipelines of VA encoders that were stopped but not torn down; see `discard`.
static PARKED: std::sync::Mutex<Vec<gst::Pipeline>> = std::sync::Mutex::new(Vec::new());
/// Bound active and parked VA chains together, including failed startups.
const MAX_VA_CHAINS: usize = 8;
/// Further viewers' encoders leave room for streams started later: those would get no VA encoder at all.
const MAX_VA_LANES: usize = MAX_VA_CHAINS - 3;
static VA_CHAINS: AtomicUsize = AtomicUsize::new(0);

fn is_va(encoder: &str) -> bool {
    encoder.starts_with("va")
}

fn reserve_va_chain(chains: &AtomicUsize, most: usize) -> bool {
    chains.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n < most).then_some(n + 1)
    }).is_ok()
}
/// Stops a chain that is no longer used. Tearing down a VA encoder aborts the process on Intel's iHD driver
/// ("free(): invalid pointer" in vaDestroyContext), so one disconnect would end the whole app. A VA chain is
/// paused and parked instead, freed when the host exits; the others are torn down.
fn discard(pipeline: gst::Pipeline, encoder: &str) {
    if is_va(encoder) {
        return park(pipeline);
    }
    let _ = pipeline.set_state(gst::State::Null);
}
/// Pauses a pipeline and keeps it until the host exits.
pub(crate) fn park(pipeline: gst::Pipeline) {
    let _ = pipeline.set_state(gst::State::Paused);
    if let Ok(mut parked) = PARKED.lock() {
        parked.push(pipeline);
    }
}
/// A stopped VA chain that still works. A later stream with the same source, size and encoder takes it
/// over (`Capture::take_over`), so streams that come and go don't use up `MAX_VA_CHAINS`.
struct Idle {
    capture: Capture,
    /// The screen sharing session it was built on.
    portal: Option<std::sync::Weak<Portal>>,
}
impl Idle {
    /// Whether it can show the screen `portal` shares. `pipewiresrc` holds on to its session's connection;
    /// our own PipeWire stream is a new one each time.
    fn fits(&self, portal: &Option<Arc<Portal>>) -> bool {
        self.capture.source == crate::pwscreen::SOURCE
            || match (&self.portal, portal) {
                (None, None) => true,
                (Some(a), Some(b)) => a.upgrade().is_some_and(|a| Arc::ptr_eq(&a, b)),
                _ => false,
            }
    }
}
static IDLE: Mutex<Vec<Idle>> = Mutex::new(Vec::new());
/// Set when one did not go again.
static NO_TAKING_OVER: AtomicBool = AtomicBool::new(false);
/// Lets a VA chain go on after it was stopped. It would first wait for a frame at every output, and an
/// encoder in `Capture::spare` gets none.
fn goes_on(sink: &AppSink, encoder: &str) {
    if is_va(encoder) {
        sink.set_property("async", false);
    }
}
/// Two pipelines that differ at most in bitrate, which can change while they run.
fn same_chain(a: &str, b: &str) -> bool {
    let lasting = |s: &str| s.split_whitespace().filter(|w| !w.starts_with("bitrate=") && !w.starts_with("cpb-size=")).map(str::to_string).collect::<Vec<_>>();
    lasting(a) == lasting(b)
}
impl Drop for Capture {
    fn drop(&mut self) {
        // First, so that it feeds no later stream.
        self._screen = None;
        self.hear_errors();
        if !is_va(self.encoder_name) || self.bad || self.error.is_some() {
            return discard(self.pipeline.clone(), self.encoder_name);
        }
        let _ = self.pipeline.set_state(gst::State::Paused);
        let mut spare = std::mem::take(&mut self.spare);
        for lane in self.lanes.drain(..).filter(|l| l.error.is_none()) {
            *lane.open.lock().unwrap() = false;
            spare.push(lane);
        }
        let e = &self.encoder;
        let capture = Capture {
            pipeline: self.pipeline.clone(),
            sink: self.sink.clone(),
            encoder_name: self.encoder_name,
            codec: self.codec,
            raw: self.raw,
            times: self.times.clone(),
            encoder: Encoder { factory: e.factory, codec: e.codec, raw: e.raw, properties: e.properties.clone(), own: e.own },
            lanes: Vec::new(),
            spare,
            keep_lanes: self.keep_lanes,
            error: None,
            ready: self.ready.clone(),
            next_lane: self.next_lane,
            packed: self.packed,
            on_card: self.on_card,
            path: self.path,
            race: Default::default(),
            native: self.native,
            size: self.size,
            fps: self.fps,
            first: None,
            bad: false,
            text: self.text.clone(),
            arrivals: self.arrivals.clone(),
            source: self.source.clone(),
            options: self.options.clone(),
            failed: None,
            coming: None,
            _screen: None,
            _portal: None,
        };
        let portal = self._portal.as_ref().map(Arc::downgrade);
        IDLE.lock().unwrap().push(Idle { capture, portal });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A PipeWire node for chains that start with `pwscreen::SOURCE` when there is no portal.
    pub(super) static FEED: Mutex<Option<(u32, Arc<crate::pwscreen::Hub>)>> = Mutex::new(None);
    pub(super) fn feed() -> Result<(std::os::fd::OwnedFd, u32, Arc<crate::pwscreen::Hub>), String> {
        let (node, hub) = FEED.lock().unwrap().clone().ok_or("no test feed")?;
        let socket = std::os::unix::net::UnixStream::connect(std::path::Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join("pipewire-0")).map_err(|e| e.to_string())?;
        Ok((socket.into(), node, hub))
    }

    /// Against a running PipeWire and session manager, like `pwscreen`'s live test.
    #[test]
    #[ignore]
    fn pwscreen_live_feeds_the_encoder_chain() {
        use crate::pwscreen::live::{producer, H, W};
        gst::init().unwrap();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let p_stop = stop.clone();
        let p = std::thread::spawn(move || producer(p_stop, tx));
        let node = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let hub = Arc::new(crate::pwscreen::Hub::default());
        *FEED.lock().unwrap() = Some((node, hub.clone()));
        let mut options = sample_options();
        options.width = 0;
        options.height = 0;
        let mut capture = Capture::from_source(crate::pwscreen::SOURCE, (W, H), options, None).expect("a chain on our own PipeWire stream");
        let mut keys = 0;
        let mut frames = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while frames < 20 && std::time::Instant::now() < deadline {
            if let Ok(Some(f)) = capture.next_frame(Duration::from_millis(200)) {
                frames += 1;
                keys += f.key as u32;
                assert_eq!((f.width, f.height), (W, H));
            }
        }
        drop(capture);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = p.join();
        assert!(frames >= 20 && keys >= 1, "{frames} frames, {keys} key");
        assert!(hub.shape().is_some());
    }
    fn sample_options() -> VideoOptions {
        VideoOptions { width: 0, height: 0, fps: 60, kbps: 8000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false }
    }
    #[test]
    fn dmabuf_frames_convert_on_the_gpu_and_system_frames_on_the_cpu() {
        let enc = &candidates(&sample_options())[1]; // vah264enc
        let gpu = description("pipewiresrc ! video/x-raw(memory:DMABuf),format=DMA_DRM", enc, &sample_options(), (1366, 768), false);
        assert!(gpu.contains("glupload ! glcolorconvert ! gldownload"), "{gpu}");
        assert!(!gpu.contains("videoconvert"), "{gpu}");
        let cpu = description("pipewiresrc ! video/x-raw", enc, &sample_options(), (1366, 768), false);
        assert!(cpu.contains("videoconvert n-threads=") && cpu.contains("videoscale n-threads="), "{cpu}");
        assert!(!cpu.contains("glupload"), "{cpu}");
    }
    #[test]
    fn every_chain_ends_in_a_named_size_filter_and_variants_try_the_gpu_first() {
        let enc = &candidates(&sample_options())[1];
        for source in ["pipewiresrc ! video/x-raw(memory:DMABuf),format=DMA_DRM", "pipewiresrc ! video/x-raw"] {
            let d = description(source, enc, &sample_options(), (1366, 768), false);
            assert!(d.contains("capsfilter name=size caps=video/x-raw,format=NV12,framerate=60/1"), "{d}");
        }
        let v = source_variants("pipewiresrc fd=3 path=7", 60, (1366, 768), true);
        assert_eq!(v.len(), 6);
        assert!(v[0].contains("memory:DMABuf") && v[1].contains("always-copy=true") && v[2].contains("video/x-raw(ANY)"));
        // integrated graphics: copies first, GPU frames next
        let v = source_variants("pipewiresrc fd=3 path=7", 60, (1366, 768), false);
        assert!(v[0].contains("always-copy=true") && v[1].contains("memory:DMABuf") && v[2].contains("video/x-raw(ANY)"));
        assert!(v.iter().all(|s| s.contains("keepalive-time=33")), "{v:?}");
    }
    #[test]
    fn a_requested_size_is_baked_into_the_filter_caps_and_stays_inside_the_request() {
        let mut options = sample_options();
        options.width = 1280;
        options.height = 720;
        let enc = &candidates(&options)[1];
        let d = description("pipewiresrc ! video/x-raw", enc, &options, (1366, 768), false);
        let (w, h) = fit((1366, 768), (1280, 720));
        assert!(w <= 1280 && h <= 720 && w % 2 == 0 && h % 2 == 0, "{w}x{h}");
        assert!(d.contains(&format!("width={w},height={h}")), "{d}");
        assert_eq!(fit((1366, 768), (854, 480)), (852, 480));
        assert_eq!(fit((1366, 768), (0, 0)), (1366, 768));
    }
    /// The test's own saved screen-share permission (portal tokens rotate; the app's stays untouched).
    /// The first run asks on screen once and saves it to ~/secpar-engine-test/portal-token.
    fn test_portal(rt: &tokio::runtime::Runtime) -> Arc<crate::portal::Portal> {
        let path = format!("{}/secpar-engine-test/portal-token", std::env::var("HOME").unwrap());
        let token = std::fs::read_to_string(&path).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let portal = rt.block_on(crate::portal::Portal::open(token.as_deref())).expect("portal");
        if let Some(new) = &portal.restore_token {
            let _ = std::fs::write(&path, new);
        }
        portal
    }
    /// By hand with something moving on screen: the running stream changes size and goes back.
    #[test]
    #[ignore = "needs a desktop session and a saved screen-share permission"]
    fn portal_resize_live() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let portal = test_portal(&rt);
        let options = VideoOptions { width: 0, height: 0, fps: 60, kbps: 12000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false };
        let mut capture = Capture::start(portal.clone(), options).expect("capture");
        let native = capture.size();
        let wait = |capture: &mut Capture, ok: &dyn Fn(u32, u32) -> bool| {
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(6) {
                if let Ok(Some(f)) = capture.next_frame(Duration::from_millis(200)) {
                    if ok(f.width, f.height) {
                        return Some((f.width, f.height, f.key));
                    }
                }
            }
            None
        };
        let small = capture.set_size((854, 480)).expect("size filter");
        let got_small = wait(&mut capture, &|w, h| w <= 854 && h <= 480);
        let back = capture.set_size((0, 0)).expect("size filter");
        let got_back = wait(&mut capture, &|w, h| (w, h) == native);
        eprintln!("RESIZE native {native:?} -> asked {small:?} got {got_small:?}; back to {back:?} got {got_back:?}");
        assert!(got_small.is_some() && got_back.is_some());
    }
    /// By hand with something moving on screen: how many frames each stage of the pipeline can pass,
    /// to find the one that limits the stream.
    #[test]
    #[ignore = "needs a desktop session and a saved screen-share permission"]
    fn portal_stage_rates() {
        use gstreamer::prelude::*;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let portal = test_portal(&rt);
        gst::init().unwrap();
        let base = format!("pipewiresrc fd={} path={} do-timestamp=true", portal.fd(), portal.node_id);
        let tail = |sink: &str| format!("! appsink name=output sync=false max-buffers=2 drop=true enable-last-sample=false {sink}");
        let stages = [
            ("capture only (copy)", format!("{base} always-copy=true keepalive-time=33 ! video/x-raw {}", tail(""))),
            ("capture only (plain)", format!("{base} keepalive-time=33 {}", tail(""))),
            ("capture + videoconvert NV12", format!("{base} always-copy=true keepalive-time=33 ! video/x-raw ! videoconvert ! video/x-raw,format=NV12 {}", tail(""))),
            ("dmabuf capture only", format!("{base} keepalive-time=33 ! video/x-raw(memory:DMABuf),format=DMA_DRM {}", tail(""))),
            ("dmabuf + vapostproc", format!("{base} keepalive-time=33 ! video/x-raw(memory:DMABuf),format=DMA_DRM ! vapostproc ! video/x-raw(memory:VAMemory),format=NV12 {}", tail(""))),
            ("dmabuf + glupload/glcolorconvert/gldownload", format!("{base} keepalive-time=33 ! video/x-raw(memory:DMABuf),format=DMA_DRM ! glupload ! glcolorconvert ! gldownload ! video/x-raw,format=NV12 {}", tail(""))),
            ("capture + convert + vah264enc", format!("{base} always-copy=true keepalive-time=33 ! video/x-raw ! videoconvert ! video/x-raw,format=NV12 ! vah264enc bitrate=12000 key-int-max=120 rate-control=cbr ! h264parse {}", tail(""))),
        ];
        // one stage per run (SECPAR_STAGE=index): a second pipeline on the same portal stream won't start
        let only = std::env::var("SECPAR_STAGE").ok().and_then(|v| v.parse::<usize>().ok());
        for (index, (name, text)) in stages.into_iter().enumerate() {
            if only.is_some_and(|o| o != index) {
                continue;
            }
            let Ok(p) = gst::parse::launch(&text) else { eprintln!("STAGE {name}: pipeline did not parse"); continue };
            let pipeline = p.downcast::<gst::Pipeline>().unwrap();
            let sink = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
            if pipeline.set_state(gst::State::Playing).is_err() { eprintln!("STAGE {name}: would not start"); continue; }
            let (mut n, start) = (0u32, std::time::Instant::now());
            while start.elapsed() < Duration::from_secs(6) {
                if sink.try_pull_sample(gst::ClockTime::from_mseconds(200)).is_some() { n += 1; }
            }
            eprintln!("STAGE {name}: {:.1} fps", n as f64 / start.elapsed().as_secs_f64());
            let _ = pipeline.set_state(gst::State::Paused); // not Null: Intel's driver aborts on teardown
            std::mem::forget(pipeline);
        }
    }
    /// By hand with something moving on screen: frames per second and CPU use of the capture and
    /// encode pipeline (SECPAR_ENCODER picks the encoder).
    #[test]
    #[ignore = "needs a desktop session and a saved screen-share permission"]
    fn portal_stream_throughput() {
        fn cpu_ticks() -> u64 {
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            let rest: Vec<&str> = stat.rsplit_once(')').unwrap().1.split_whitespace().collect();
            rest[11].parse::<u64>().unwrap() + rest[12].parse::<u64>().unwrap()
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let portal = test_portal(&rt);
        let options = VideoOptions { width: 0, height: 0, fps: 60, kbps: 12000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false };
        let mut capture = Capture::start(portal.clone(), options).expect("capture");
        let (name, size) = (capture.encoder_name(), capture.size());
        let (mut frames, mut bytes, mut worst) = (0u32, 0usize, Duration::ZERO);
        let (start, cpu0) = (std::time::Instant::now(), cpu_ticks());
        let mut last = start;
        while start.elapsed() < Duration::from_secs(8) {
            if let Ok(Some(f)) = capture.next_frame(Duration::from_millis(200)) {
                frames += 1;
                bytes += f.data.len();
                worst = worst.max(last.elapsed());
                last = std::time::Instant::now();
            }
        }
        let secs = start.elapsed().as_secs_f64();
        eprintln!("BENCH {name} {}x{}: {:.1} fps, {:.1} Mbps, worst gap {} ms, cpu {:.0}%", size.0, size.1, frames as f64 / secs, bytes as f64 * 8.0 / secs / 1e6, worst.as_millis(), (cpu_ticks() - cpu0) as f64 / 100.0 / secs * 100.0);
    }
    /// By hand on a Plasma session with a saved screen-share permission: which source variants
    /// capture here. Prints one line per variant.
    #[test]
    #[ignore = "needs a desktop session and a saved screen-share permission"]
    fn portal_stream_captures_with_each_source_variant() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let portal = test_portal(&rt);
        gst::init().unwrap();
        let base = format!("pipewiresrc fd={} path={} do-timestamp=true", portal.fd(), portal.node_id);
        let options = VideoOptions { width: 0, height: 0, fps: 30, kbps: 6000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false };
        let mut worked = 0;
        for variant in source_variants(&base, options.fps, (portal.width, portal.height), gpu_converts()) {
            let label = variant.split(" ! ").skip(1).collect::<Vec<_>>().join(" ! ");
            match Capture::from_source(&variant, (portal.width, portal.height), options.clone(), Some(portal.clone())) {
                Ok(c) => { worked += 1; eprintln!("OK   [{}] {}x{} via {}", label, c.size().0, c.size().1, c.encoder_name()); break; }
                Err(e) => eprintln!("FAIL [{label}] {e}"),
            }
        }
        assert!(worked > 0, "no variant captured");
    }
    #[test]
    fn every_software_encoder_makes_a_key_frame_when_asked_and_few_otherwise() {
        gst::init().unwrap();
        for factory in ["x264enc", "openh264enc"] {
            if gst::ElementFactory::find(factory).is_none() {
                eprintln!("no {factory} here");
                continue;
            }
            let options = VideoOptions { width: 0, height: 0, fps: 30, kbps: 4000, codecs: vec!["h264".into()], encoder: "software".into(), preset: "fast".into(), chroma444: false };
            let mut capture = Capture::build("videotestsrc is-live=true pattern=ball ! video/x-raw,width=320,height=180", (320, 180), options, None, Some(factory), true).unwrap();
            let mut keys = Vec::new();
            let mut n = 0;
            while n < 120 {
                if n == 100 {
                    capture.request_keyframe();
                }
                if let Some(f) = capture.next_frame(Duration::from_millis(500)).unwrap() {
                    if f.key {
                        keys.push(n);
                    }
                    n += 1;
                }
            }
            assert_eq!(keys.len(), 2, "{factory}: the first frame and the one asked for: {keys:?}");
            assert!(keys[0] == 0 && (100..106).contains(&keys[1]), "{factory}: {keys:?}");
        }
    }
    #[test]
    fn an_encoder_that_ignores_requests_goes_back_to_two_seconds() {
        assert_eq!((key_interval("vah264enc", 60), key_interval("vah264enc", 120)), (600, 1024));
        let mut watch = KeyWatch::default();
        let t = std::time::Instant::now();
        watch.asked(t);
        for i in 0..40 {
            assert!(!watch.frame(i == 3, t + Duration::from_millis(i * 33)), "a key frame came");
        }
        watch.asked(t);
        let late = (0..60).find(|&i| watch.frame(false, t + Duration::from_millis(i * 33)));
        assert_eq!(late, Some(31), "a second and thirty frames without one");
        assert!(!watch.frame(false, t + Duration::from_secs(9)), "told once");
    }
    fn two_lanes() -> (Capture, u32) {
        let mut capture = Capture::synthetic(VideoOptions { encoder: "software".into(), kbps: 4000, ..sample_options() });
        let id = capture.add_lane(4000, false).unwrap();
        (capture, id)
    }
    /// Frames of lane 0 and `id` over `passes` passes of the video thread, with the average time from
    /// going into the encoder to being picked up.
    fn watch(capture: &mut Capture, id: u32, passes: u32) -> [(u32, Duration); 2] {
        let mut seen = [(0u32, Duration::ZERO); 2];
        for _ in 0..passes {
            capture.wait_frame(Duration::from_millis(100));
            for (i, id) in [0, id].into_iter().enumerate() {
                while let Ok(Some(f)) = capture.lane_frame(id, Duration::ZERO) {
                    seen[i].0 += 1;
                    seen[i].1 += Duration::from_micros(f.encoded_us - f.encode_us);
                }
            }
        }
        seen.map(|(n, t)| (n, t / n.max(1)))
    }
    #[test]
    fn a_failing_lane_leaves_the_others_running() {
        let (mut capture, id) = two_lanes();
        assert!(watch(&mut capture, id, 60).iter().all(|s| s.0 > 10));
        let encoder = capture.lanes[0].bin.by_name(&format!("encoder{id}")).unwrap();
        encoder.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, |_, info| {
            info.data.take();
            info.flow_res = Err(gst::FlowError::Error);
            gst::PadProbeReturn::Handled
        });
        gst::element_error!(encoder, gst::LibraryError::Encode, ("no session left"));
        let error = (0..20).find_map(|_| {
            capture.wait_frame(Duration::from_millis(100));
            capture.lane_frame(0, Duration::ZERO).unwrap();
            capture.lane_frame(id, Duration::ZERO).err()
        });
        assert!(error.unwrap().contains("no session left"));
        assert!(watch(&mut capture, 0, 30)[0].0 >= 25, "before the lane is taken off");
        capture.remove_lane(id);
        assert!(watch(&mut capture, 0, 30)[0].0 >= 25, "and after");
        assert!(capture.lane_frame(0, Duration::from_millis(100)).is_ok());
        let encoder = capture.pipeline.by_name("encoder").unwrap();
        gst::element_error!(encoder, gst::LibraryError::Encode, ("gone"));
        let error = (0..20).find_map(|_| capture.lane_frame(0, Duration::ZERO).err());
        assert!(error.unwrap().starts_with("encoder:"), "the chain's own still ends the stream");
    }
    #[test]
    fn an_encoder_that_cannot_be_torn_down_serves_the_next_viewer() {
        let (mut capture, id) = two_lanes();
        capture.keep_lanes = true;
        assert!(watch(&mut capture, id, 60)[1].0 > 10);
        capture.remove_lane(id);
        assert_eq!((capture.lanes.len(), capture.spare.len()), (0, 1));
        assert!(watch(&mut capture, id, 60)[0].0 >= 50, "the other one runs on");
        assert_eq!(capture.add_lane(2000, false), Some(id));
        assert!(capture.spare.is_empty());
        capture.lane_keyframe(id);
        let mut key = false;
        for _ in 0..60 {
            capture.wait_frame(Duration::from_millis(100));
            let _ = capture.lane_frame(0, Duration::ZERO);
            key |= matches!(capture.lane_frame(id, Duration::ZERO), Ok(Some(f)) if f.key);
        }
        assert!(key, "it answers with a key frame");
        capture.remove_lane(id);
        assert_ne!(capture.add_lane(2000, true), Some(id), "the other colour needs another one");
    }
    /// Frames of `id` for `time`: how many came a second, how long encoding took, the bitrate, the largest
    /// picture that isn't a key frame, and when key frames came (ms).
    fn measured(capture: &mut Capture, id: u32, time: Duration) -> String {
        let (start, mut took, mut bytes, mut largest, mut keys) = (std::time::Instant::now(), vec![], 0, 0, vec![]);
        while start.elapsed() < time {
            capture.wait_frame(Duration::from_millis(100));
            for lane in [0, id] {
                loop {
                    match capture.lane_frame(lane, Duration::ZERO) {
                        Ok(Some(f)) if lane == id => {
                            took.push((f.encoded_us - f.encode_us) as f64 / 1000.);
                            bytes += f.data.len();
                            if f.key { keys.push(start.elapsed().as_millis()) } else { largest = largest.max(f.data.len()) }
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(e) => return format!("FAILED {e}"),
                    }
                }
            }
        }
        let secs = start.elapsed().as_secs_f64();
        took.sort_by(f64::total_cmp);
        let at = |p: usize| took.get(took.len() * p / 100).copied().unwrap_or(0.);
        format!("{:.1} fps, encoding {:.1} ms, p95 {:.1}, max {:.1}, {:.0} kbps, largest {} KB, keys at {keys:?} ms",
            took.len() as f64 / secs, at(50), at(95), took.last().copied().unwrap_or(0.), bytes as f64 * 8. / 1000. / secs, largest / 1000)
    }

    /// What a key frame in the middle of a stream costs in picture and size, on a moving, detailed
    /// screen: `cargo test --lib key_frame_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures the graphics card in this computer"]
    fn key_frame_cost() {
        gst::init().unwrap();
        const W: usize = 1920;
        const H: usize = 1080;
        // Between two kept pictures (0, 60, 120): half a second back is what a repair takes on average.
        const AT: usize = 90;
        // Noise at three scales with hard edges, twice the height so it can move.
        let mut seed = 1u32;
        let mut noise = || { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 24) as i32 };
        let (fine, mid, coarse): (Vec<i32>, Vec<i32>, Vec<i32>) = ((0..1 << 16).map(|_| noise()).collect(), (0..1 << 12).map(|_| noise()).collect(), (0..1 << 8).map(|_| noise()).collect());
        let texture: Vec<u8> = (0..2 * H).flat_map(|y| (0..W).map(move |x| (x, y))).map(|(x, y)| {
            let edge = if (x / 7 + y / 11) % 5 == 0 { 60 } else { 0 };
            (40 + edge + fine[(y % 256) * 256 + x % 256] / 8 + mid[(y / 8 % 64) * 64 + x / 8 % 64] / 4 + coarse[(y / 64 % 16) * 16 + x / 64 % 16] / 4).clamp(16, 235) as u8
        }).collect();
        // The left half stands still, the right half scrolls by `speed` rows a picture. With `jump`, everything
        // changes at once after that many pictures, as when a window is switched.
        let picture = |n: usize, speed: usize, jump: usize| {
            let mut p = vec![128u8; W * H * 3 / 2];
            let moved = if jump > 0 { n / jump * 211 } else { 0 };
            for y in 0..H {
                let still = (y + moved) % (2 * H) * W;
                p[y * W..y * W + W / 2].copy_from_slice(&texture[still..still + W / 2]);
                let from = (y + (n * speed + moved) % H) * W;
                p[y * W + W / 2..(y + 1) * W].copy_from_slice(&texture[from + W / 2..from + W]);
            }
            p
        };
        let stamp = |n: usize| gst::ClockTime::from_useconds(n as u64 * 16_667);
        let run = |text: &str, caps: &str, input: &[Vec<u8>], mut each: Box<dyn FnMut(usize, &gst::Pipeline) + '_>| -> Option<Vec<Vec<u8>>> {
            let pipe = gst::parse::launch(&format!("appsrc name=in is-live=false format=time block=true max-bytes=0 max-buffers=1 caps={caps} ! {text} ! appsink name=out sync=false max-buffers=0")).ok()?.downcast::<gst::Pipeline>().ok()?;
            let src = pipe.by_name("in")?.downcast::<gstreamer_app::AppSrc>().ok()?;
            let sink = pipe.by_name("out")?.downcast::<AppSink>().ok()?;
            pipe.set_state(gst::State::Playing).ok()?;
            let mut out = Vec::new();
            for (n, data) in input.iter().enumerate() {
                each(n, &pipe);
                let mut b = gst::Buffer::from_slice(data.clone());
                b.get_mut()?.set_pts(stamp(n));
                b.get_mut()?.set_duration(stamp(1));
                src.push_buffer(b).ok()?;
                while let Some(s) = sink.try_pull_sample(gst::ClockTime::from_mseconds(4)) {
                    out.push(s.buffer()?.map_readable().ok()?.to_vec());
                }
            }
            let _ = src.end_of_stream();
            while let Some(s) = sink.try_pull_sample(gst::ClockTime::from_seconds(5)) {
                out.push(s.buffer()?.map_readable().ok()?.to_vec());
            }
            let _ = pipe.set_state(gst::State::Null);
            Some(out)
        };
        let raw = "video/x-raw,format=NV12,width=1920,height=1080,framerate=60/1";
        // SECPAR_VA_SCENES=1 compares both encoders without a loss on many scenes: one of them has its late
        // pictures at other moments than the other, and a single scene says little about that.
        let many = std::env::var_os("SECPAR_VA_SCENES").is_some();
        let scenes: &[(usize, usize)] = if many { &[(3, 0), (1, 0), (2, 0), (5, 0), (9, 0), (0, 60), (0, 25), (3, 80), (1, 45), (7, 100)] } else { &[(3, 0)] };
        for &(speed, jump) in scenes {
        let pictures: Vec<Vec<u8>> = (0..240).map(|n| picture(n, speed, jump)).collect();
        for (codec, kbps) in ["h264", "hevc"].into_iter().flat_map(|c| [4000u32, 8000, 16000].into_iter().filter(|k| std::env::var("SECPAR_VA_RATES").map_or(true, |r| r.contains(&k.to_string()))).map(move |k| (c, k)).collect::<Vec<_>>()) {
            let options = VideoOptions { codecs: vec![codec.into()], width: 1920, height: 1080, fps: 60, kbps, ..sample_options() };
            for encoder in candidates(&options).into_iter().filter(|e| e.codec == codec && crate::gpus::is_va(e.factory) && (!many || crate::va_own::fits(e.factory))) {
                // GStreamer's with and without the key frame a loss costs, and Secpar's own with and without a repair.
                let buffers = std::env::var("SECPAR_VA_BUFFERS").unwrap_or_default();
                let ours: Vec<&str> = if crate::va_own::fits(encoder.factory) { buffers.split_whitespace().chain(buffers.is_empty().then_some("")).collect() } else { vec![] };
                for (key, own) in [None].into_iter().chain(ours.into_iter().map(Some)).flat_map(|o| [(false, o), (true, o)]).filter(|(key, _)| !many || !key) {
                    let encoder = Encoder { factory: encoder.factory, codec: encoder.codec, raw: encoder.raw, properties: encoder.properties.clone(), own: own.is_some() };
                    let mut tail = encoder_tail(&encoder, &with_bitrate(&encoder, kbps), "encoder");
                    // "2000-" is the same without keeping pictures.
                    let keeps = !own.is_some_and(|b| b.ends_with('-'));
                    // "2000:3" also does what `like` in encoder.hpp says.
                    if let Some(ms) = own.map(|b| b.trim_end_matches('-')).filter(|b| !b.is_empty()) {
                        let (ms, like) = ms.split_once(':').unwrap_or((ms, "0"));
                        // "2000:0/26/1/51": also the first, lowest and highest quantizer.
                        let like = like.split('/').zip([0, 8, 16, 24]).map(|(v, by)| v.parse::<u32>().unwrap() << by).sum::<u32>();
                        tail = tail.replacen("secparvaenc ", &format!("secparvaenc buffer={ms} like={like} "), 1);
                    }
                    let ask = |n: usize, pipe: &gst::Pipeline| {
                        let element = pipe.by_name("encoder").unwrap();
                        match element.downcast::<crate::va_own::SecparVaEnc>() {
                            Ok(own) if n == 0 => own.keep(keeps),
                            Ok(own) if key && n == AT => own.go_back(),
                            Err(e) if key && n == AT => { restart_group(&e); }
                            _ => {}
                        }
                    };
                    let Some(coded) = run(&tail, raw, &pictures, Box::new(ask)) else { println!("{} {kbps} kbps: does not run", encoder.factory); continue };
                    let kind = if codec == "hevc" { "h265" } else { "h264" };
                    let Some(shown) = run(&format!("{kind}parse ! decodebin ! videoconvert ! {raw}"), &format!("video/x-{kind},stream-format=byte-stream,alignment=au"), &coded, Box::new(|_, _| {})) else { println!("no {kind} decoder"); continue };
                    let psnr = |a: &[u8], b: &[u8]| {
                        let sum: u64 = a[..W * H].iter().zip(&b[..W * H]).map(|(a, b)| (*a as i64 - *b as i64).pow(2) as u64).sum();
                        10. * (255. * 255. * (W * H) as f64 / sum.max(1) as f64).log10()
                    };
                    let db: Vec<f64> = shown.iter().zip(&pictures).map(|(a, b)| psnr(a, b)).collect();
                    // What a viewer has on the screen two frames after each picture was taken: the last one
                    // that arrived on a link of 1.5 times the bitrate, against the one that should be there.
                    let seen = |from: usize, to: usize| {
                        let mut free = 0f64;
                        let there: Vec<f64> = coded.iter().enumerate().map(|(i, c)| { free = free.max(i as f64 * 1000. / 60.) + c.len() as f64 * 8. / (kbps as f64 * 1.5); free }).collect();
                        (from..to).map(|i| there.iter().take(i + 1).rposition(|t| *t <= (i + 2) as f64 * 1000. / 60.).and_then(|j| shown.get(j)).map_or(5., |s| psnr(s, &pictures[i]))).sum::<f64>() / (to - from) as f64
                    };
                    let mean = |a: usize, b: usize| db.iter().skip(a).take(b - a).sum::<f64>() / db.iter().skip(a).take(b - a).count().max(1) as f64;
                    let mut free = 0f64;
                    let late = coded.iter().enumerate().skip(AT).map(|(i, c)| { let at = i as f64 * 1000. / 60.; free = free.max(at) + c.len() as f64 * 8. / (kbps as f64 * 1.5); free - at }).fold(0., f64::max);
                    if many {
                        let (each, bytes) = ((0..8).map(|i| seen(i * 30, i * 30 + 30)).collect::<Vec<f64>>(), coded.iter().map(|c| c.len()).sum::<usize>());
                        println!("scene {speed}/{jump} {} {kbps} {}: seen {:.2} dB, worst half second {:.2}, latest after the first second {:.0} ms, {:.0} kbps | {}", encoder.factory, own.map_or("GStreamer".into(), |b| format!("OWN {b}")),
                            seen(0, 240), each.iter().copied().fold(f64::MAX, f64::min), {
                                let mut free = 0f64;
                                coded.iter().enumerate().map(|(i, c)| { let at = i as f64 * 1000. / 60.; free = free.max(at) + c.len() as f64 * 8. / (kbps as f64 * 1.5); if i < 60 { 0. } else { free - at } }).fold(0., f64::max)
                            }, bytes as f64 * 8. / 4000., each.iter().map(|d| format!("{d:.1}")).collect::<Vec<_>>().join(" "));
                        continue;
                    }
                    let early = { let mut free = 0f64; coded.iter().enumerate().take(60).map(|(i, c)| { let at = i as f64 * 1000. / 60.; free = free.max(at) + c.len() as f64 * 8. / (kbps as f64 * 1.5); free - at }).fold(0., f64::max) };
                    let who = own.map_or(encoder.factory.to_string(), |b| format!("{} OWN {b}", encoder.factory));
                    println!("{who} {kbps} kbps: {:.0} kbps, first second {:.2} dB, latest by {early:.0} ms", coded.iter().skip(60).map(|c| c.len()).sum::<usize>() as f64 * 8. * 60. / 1000. / (coded.len().max(61) - 60) as f64, mean(0, 60));
                    println!("  loss {key}: {} pictures, {} shown, before {:.2} dB, the next {:.2} {:.2} {:.2} {:.2}, first 10 {:.2}, 30 {:.2}, then {:.2}; {} KB then {:?}, latest by {late:.0} ms", coded.len(), shown.len(),
                        mean(60, AT), mean(AT, AT + 1), mean(AT + 1, AT + 2), mean(AT + 2, AT + 3), mean(AT + 3, AT + 4), mean(AT, AT + 10), mean(AT, AT + 30), mean(AT + 30, 240),
                        coded.get(AT).map_or(0, |c| c.len() / 1000), coded.iter().skip(AT + 1).take(6).map(|c| c.len() / 1000).collect::<Vec<_>>());
                    let mut free = 0f64;
                    let slow: Vec<String> = coded.iter().enumerate().filter_map(|(i, c)| {
                        let at = i as f64 * 1000. / 60.;
                        free = free.max(at) + c.len() as f64 * 8. / (kbps as f64 * 1.5);
                        (c.len() as f64 * 8. * 60. > kbps as f64 * 3000. || free - at > 33.).then(|| format!("{i}:{}KB@{:.0}", c.len() / 1000, free - at))
                    }).collect();
                    println!("  large or late: {}", slow.join(" "));
                    println!("  seen: first second {:.2} dB, half second before the loss {:.2}, 10 after it {:.2}, 30 {:.2}, 60 {:.2}, then {:.2}", seen(0, 60), seen(60, AT), seen(AT, AT + 10), seen(AT, AT + 30), seen(AT, AT + 60), seen(AT + 60, 240));
                }
            }
        }
        }
    }
    /// Pictures that stay on the graphics card, as on the desktop: how fast each encoder takes them, and
    /// whether a decoder shows them all. `cargo test --lib encoders_on_the_card -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures the graphics card in this computer"]
    fn encoders_on_the_card() {
        gst::init().unwrap();
        for (w, h) in [(1280, 720), (1920, 1080), (3840, 2160)] {
            for codec in ["h264", "hevc"] {
                let options = VideoOptions { codecs: vec![codec.into()], width: w, height: h, fps: 60, kbps: 16_000, ..sample_options() };
                for encoder in candidates(&options).into_iter().filter(|e| e.codec == codec && crate::gpus::is_va(e.factory)) {
                    for own in [false, true] {
                        if own && !crate::va_own::fits(encoder.factory) {
                            println!("{w}x{h} {}: no own encoder", encoder.factory);
                            continue;
                        }
                        let encoder = Encoder { factory: encoder.factory, codec: encoder.codec, raw: encoder.raw, properties: encoder.properties.clone(), own };
                        let kind = if codec == "hevc" { "h265" } else { "h264" };
                        let dir = std::env::temp_dir().join("secpar-on-card.bin");
                        let text = format!("videotestsrc num-buffers=240 pattern=ball ! video/x-raw,format=NV12,width={w},height={h},framerate=60/1 ! vapostproc ! video/x-raw(memory:VAMemory),format=NV12 ! {} ! filesink location={}", encoder_tail(&encoder, &encoder.properties, "encoder"), dir.display());
                        let play = |text: &str| -> Result<Duration, String> {
                            let pipe = gst::parse::launch(text).map_err(|e| e.to_string())?.downcast::<gst::Pipeline>().map_err(|_| "no pipeline")?;
                            let t0 = std::time::Instant::now();
                            pipe.set_state(gst::State::Playing).map_err(|_| "does not start")?;
                            let end = pipe.bus().unwrap().timed_pop_filtered(gst::ClockTime::from_seconds(20), &[gst::MessageType::Eos, gst::MessageType::Error]);
                            let took = t0.elapsed();
                            let result = match end.as_ref().map(|m| m.view()) {
                                Some(gst::MessageView::Eos(_)) => Ok(took),
                                Some(gst::MessageView::Error(e)) => Err(format!("{} {:?}", e.error(), e.debug())),
                                _ => Err("20 s went by".into()),
                            };
                            park(pipe);
                            result
                        };
                        let made = play(&text);
                        let bytes = std::fs::metadata(&dir).map_or(0, |m| m.len());
                        let shown = std::process::Command::new("ffmpeg").args(["-v", "error", "-f", if codec == "hevc" { "hevc" } else { "h264" }, "-i"]).arg(&dir).args(["-f", "framemd5", "-"]).output();
                        let shown = shown.map_or("no ffmpeg".into(), |o| format!("{} shown, {} complaints", String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with('#')).count(), String::from_utf8_lossy(&o.stderr).lines().count()));
                        println!("{w}x{h} {} {}: {} for 240 pictures, {} KB, {kind}, {shown}", encoder.factory, if own { "OWN" } else { "GStreamer" }, made.map_or_else(|e| e, |t| format!("{} ms", t.as_millis())), bytes / 1000);
                    }
                }
            }
        }
    }
    /// What the graphics card in this computer makes of everything the host asks of an encoder. Prints it all;
    /// a failure doesn't end it. `cargo test --lib encoder_report -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures the graphics card in this computer"]
    fn encoder_report() {
        gst::init().unwrap();
        let cpu = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        println!("{}, {}", cpu.lines().find(|l| l.starts_with("model name")).unwrap_or("?"), gst::version_string());
        for name in ["vah264enc", "vah264lpenc", "vah265enc", "vah265lpenc"] {
            println!("{name}: {}", gst::ElementFactory::find(name).map_or("missing".into(), |f| f.metadata("long-name").unwrap_or("there").to_string()));
        }
        let second = Duration::from_secs(1);
        let open = |options: VideoOptions| {
            let t0 = std::time::Instant::now();
            let made = Capture::from_source("videotestsrc is-live=true pattern=smpte horizontal-speed=8 ! video/x-raw,width=1920,height=1080,framerate=60/1", (1920, 1080), options, None);
            let mut capture = made.map_err(|e| println!("  does not open: {e}")).ok()?;
            let first = capture.next_frame(second * 5);
            println!("  {} low power {:?}, first frame after {} ms: {}", capture.encoder_name(), capture.low_power(), t0.elapsed().as_millis(),
                match first { Ok(Some(f)) => format!("{}x{}, key {}, {} KB", f.width, f.height, f.key, f.data.len() / 1000), Ok(None) => "NONE".into(), Err(e) => format!("FAILED {e}") });
            Some(capture)
        };
        for codec in ["h264", "hevc"] {
            let options = VideoOptions { codecs: vec![codec.into()], width: 1920, height: 1080, fps: 60, kbps: 8000, ..sample_options() };
            println!("== {codec}");
            let Some(mut capture) = open(options.clone()) else { continue };
            if capture.codec() != codec {
                println!("  no {codec} encoder here");
                continue;
            }
            println!("  running: {}", measured(&mut capture, 0, second * 5));
            capture.request_keyframe();
            println!("  key frame asked for: {}", measured(&mut capture, 0, second * 2));
            println!("  ignores requests {}, a bitrate costs a key frame {}", capture.ignores_requests(), capture.bitrate_costs_a_key());
            for kbps in [2000, 6000, 16000, 8000] {
                capture.set_bitrate(kbps);
                println!("  {kbps} kbps, at first: {}", measured(&mut capture, 0, second));
                println!("  {kbps} kbps, then: {}", measured(&mut capture, 0, second * 2));
            }
            for turn in 0..MAX_VA_CHAINS + 2 {
                let Some(id) = capture.add_lane(4000, false) else { println!("  second encoder, turn {turn}: REFUSED"); break };
                capture.lane_keyframe(id);
                println!("  second encoder {id}, turn {turn}: {}", measured(&mut capture, id, second));
                if turn == 0 {
                    println!("  the first beside it: {}", measured(&mut capture, 0, second * 2));
                }
                capture.remove_lane(id);
            }
            println!("  alone again: {}", measured(&mut capture, 0, second));
            for size in [(1280, 720), (1920, 1080)] {
                let t0 = std::time::Instant::now();
                println!("  {size:?}: {:?} in {} ms, {}", capture.set_size(size), t0.elapsed().as_millis(), measured(&mut capture, 0, second * 2));
            }
            for fps in [30, 60] {
                let t0 = std::time::Instant::now();
                println!("  {fps} fps: {:?} in {} ms, {}", capture.set_fps(fps), t0.elapsed().as_millis(), measured(&mut capture, 0, second * 2));
            }
            println!("  encoders in use {}", VA_CHAINS.load(Ordering::Relaxed));
            drop(capture);
            for preset in ["balanced", "quality"] {
                if let Some(mut capture) = open(VideoOptions { preset: preset.into(), ..options.clone() }) {
                    println!("  {preset}: {}", measured(&mut capture, 0, second * 3));
                }
            }
            for turn in 0..4 {
                if let Some(mut capture) = open(options.clone()) {
                    println!("  stream {turn}: {}", measured(&mut capture, 0, second));
                }
            }
            println!("  encoders in use {}", VA_CHAINS.load(Ordering::Relaxed));
        }
        println!("done");
    }
    #[test]
    fn viewers_coming_and_going_do_not_use_up_the_gpu() {
        crate::fake_va::alone("capture::tests::va_lanes_come_and_go");
    }
    #[test]
    #[ignore = "run by viewers_coming_and_going_do_not_use_up_the_gpu"]
    fn va_lanes_come_and_go() {
        crate::fake_va::register(false);
        let mut capture = synthetic(VideoOptions { fps: 60, ..sample_options() });
        assert_eq!(capture.encoder_name(), "vah264lpenc");
        let id = capture.add_lane(4000, false).unwrap();
        let used = VA_CHAINS.load(Ordering::Relaxed);
        for turn in 0..MAX_VA_CHAINS + 2 {
            watch(&mut capture, id, 10);
            capture.remove_lane(id);
            watch(&mut capture, id, 10);
            assert_eq!(capture.add_lane(2000 + turn as u32, false), Some(id));
            capture.lane_keyframe(id);
            let frames: Vec<bool> = (0..30).filter_map(|_| {
                capture.wait_frame(Duration::from_millis(100));
                let _ = capture.lane_frame(0, Duration::ZERO);
                capture.lane_frame(id, Duration::ZERO).unwrap().map(|f| f.key)
            }).collect();
            assert!(frames.contains(&true), "turn {turn}: {frames:?}");
        }
        assert_eq!(VA_CHAINS.load(Ordering::Relaxed), used);
    }
    #[test]
    fn a_stopped_chain_goes_on_for_the_next_stream() {
        crate::fake_va::alone("capture::tests::va_chains_come_and_go");
    }
    #[test]
    #[ignore = "run by a_stopped_chain_goes_on_for_the_next_stream"]
    fn va_chains_come_and_go() {
        crate::fake_va::register(false);
        let options = VideoOptions { fps: 60, ..sample_options() };
        let used = || VA_CHAINS.load(Ordering::Relaxed);
        for turn in 0..MAX_VA_CHAINS as u32 + 2 {
            let mut capture = synthetic(VideoOptions { kbps: 2000 + 100 * turn, ..options.clone() });
            assert_eq!(capture.encoder_name(), "vah264lpenc");
            assert_eq!(capture.pipeline.by_name("encoder").unwrap().property::<u32>("bitrate"), 2000 + 100 * turn);
            let id = capture.add_lane(3000, false).unwrap();
            let from = crate::now_us();
            let first = capture.next_frame(Duration::from_secs(1)).unwrap().unwrap();
            assert!(first.key && first.capture_us + 1_000_000 > from, "turn {turn}");
            capture.lane_keyframe(id);
            let got = (0..40).filter_map(|_| {
                capture.wait_frame(Duration::from_millis(100));
                let _ = capture.lane_frame(0, Duration::ZERO);
                capture.lane_frame(id, Duration::ZERO).unwrap()
            }).filter(|f| f.key).count();
            assert!(got > 0, "turn {turn}");
            assert_eq!(used(), 2, "turn {turn}");
        }
        // To and fro between two sizes, past the limit on chains.
        let mut capture = synthetic(options.clone());
        for _ in 0..MAX_VA_CHAINS {
            assert_eq!(capture.set_size((160, 90)), Some((160, 90)));
            assert_eq!(capture.set_size((0, 0)), Some((320, 180)));
            assert!(capture.next_frame(Duration::from_secs(1)).unwrap().unwrap().key);
        }
        assert_eq!(used(), 3);
        // Two streams at once never share one.
        let other = synthetic(options.clone());
        assert_eq!(used(), 4);
        drop((capture, other));
        // One that failed is not used again.
        let mut capture = synthetic(options);
        assert_eq!(used(), 4);
        crate::fake_va::FAIL_AFTER[1].store(1, Ordering::Relaxed);
        while capture.next_frame(Duration::from_millis(100)).is_ok() {}
        let idle = IDLE.lock().unwrap().len();
        drop(capture);
        assert_eq!(IDLE.lock().unwrap().len(), idle);
    }
    #[test]
    fn no_encoder_waits_for_another() {
        for (first, second) in [(2u64, 8u64), (40, 1)] {
            let (mut capture, id) = two_lanes();
            for (encoder, ms) in [(capture.pipeline.by_name("encoder"), first), (capture.lanes[0].bin.by_name(&format!("encoder{id}")), second)] {
                encoder.unwrap().static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                    std::thread::sleep(Duration::from_millis(ms));
                    gst::PadProbeReturn::Ok
                });
            }
            watch(&mut capture, id, 30);
            let seen = watch(&mut capture, id, 120);
            assert!(seen[1].0 > 20 && seen[1].1 < Duration::from_millis(second + 6), "{first} and {second} ms: {seen:?}");
        }
    }
    #[test]
    fn an_intel_gpu_with_only_low_power_encoders_is_used() {
        crate::fake_va::alone("capture::tests::low_power_only");
    }
    #[test]
    #[ignore = "run by an_intel_gpu_with_only_low_power_encoders_is_used"]
    fn low_power_only() {
        crate::fake_va::register(true);
        for codec in ["h264", "hevc"] {
            let mut capture = synthetic(VideoOptions { codecs: vec![codec.into()], fps: 60, ..sample_options() });
            let encoder = capture.pipeline.by_name("encoder").unwrap();
            assert_eq!(capture.encoder_name(), if codec == "hevc" { "vah265lpenc" } else { "vah264lpenc" });
            assert_eq!(encoder.property::<u32>("cpb-size"), 16_000, "two seconds of 8 Mbps");
            // A key frame when asked for, which these elements give only by starting over.
            let keys = |capture: &mut Capture, n: usize| (0..n).filter(|_| capture.next_frame(Duration::from_secs(1)).unwrap().unwrap().key).count();
            keys(&mut capture, 20);
            if !keys_by_restart(capture.encoder_name()) {
                assert!(!capture.ignores_requests());
            }
            assert_eq!(keys(&mut capture, 20), 0);
            capture.request_keyframe();
            assert_eq!(keys(&mut capture, 10), 1, "{codec}");
            capture.set_bitrate(2000);
            assert_eq!((encoder.property::<u32>("bitrate"), encoder.property::<u32>("cpb-size")), (2000, 4000));
        }
    }
    #[test]
    fn a_failing_gpu_encoder_is_opened_again_and_then_replaced() {
        crate::fake_va::alone("capture::tests::failing_encoder");
    }
    #[test]
    #[ignore = "run by a_failing_gpu_encoder_is_opened_again_and_then_replaced"]
    fn failing_encoder() {
        crate::fake_va::register(false);
        crate::fake_va::FAIL_AFTER[1].store(10, Ordering::Relaxed);
        let mut capture = synthetic(sample_options());
        let error = |capture: &mut Capture| (0..200).find_map(|_| capture.next_frame(Duration::from_millis(100)).err()).expect("the encoder fails");
        assert!(!capture.go_on("screen: gone"), "not the encoder's");
        let e = error(&mut capture);
        assert!(capture.go_on(&e), "{e}");
        assert_eq!(capture.encoder_name(), "vah264lpenc", "once can be anything");
        assert!(capture.next_frame(Duration::from_secs(1)).unwrap().unwrap().key);
        let e = error(&mut capture);
        assert!(capture.go_on(&e), "{e}");
        assert_eq!(capture.encoder_name(), "x264enc");
        for i in 0..30 {
            assert_eq!(capture.next_frame(Duration::from_secs(1)).unwrap().unwrap().key, i == 0);
        }
        assert_eq!(synthetic(sample_options()).encoder_name(), "x264enc", "the next stream does not try it first");
    }
    #[test]
    fn a_gpu_that_refuses_full_colour_is_not_replaced_by_the_processor_for_it() {
        crate::fake_va::alone("capture::tests::refused_full_colour");
    }
    #[test]
    #[ignore = "run by a_gpu_that_refuses_full_colour_is_not_replaced_by_the_processor_for_it"]
    fn refused_full_colour() {
        let options = VideoOptions { chroma444: true, ..sample_options() };
        assert!(synthetic(options.clone()).packed(), "without a GPU encoder the processor does it");
        crate::fake_va::register(false);
        crate::fake_va::REFUSE_LINES.store(300, Ordering::Relaxed);
        let capture = synthetic(options);
        assert_eq!((capture.encoder_name(), capture.packed()), ("vah264lpenc", false));
    }
    #[test]
    fn intel_gets_the_preset_and_the_buffer_follows_the_bitrate() {
        assert_eq!(["fast", "balanced", "quality", ""].map(target_usage), [None, Some(4), Some(1), None]);
        let options = sample_options();
        let encoder = candidates(&options).into_iter().find(|e| e.factory == "vah264lpenc").unwrap();
        assert!(encoder.properties.contains("cpb-size=16000"), "{}", encoder.properties);
        let lower = with_bitrate(&encoder, 2001);
        assert!(lower.contains("bitrate=2001") && lower.contains("cpb-size=4002"), "{lower}");
        // The owner's choice keeps VA encoders together, the one for older GPUs first.
        let order: Vec<_> = candidates(&VideoOptions { encoder: "vaapi".into(), ..options }).iter().map(|e| e.factory).collect();
        assert_eq!(order[..3], ["vah264enc", "vah264lpenc", "vaapih264enc"]);
    }
    #[test]
    fn va_chain_budget_includes_every_attempt_that_can_keep_gpu_surfaces() {
        let chains = AtomicUsize::new(0);
        for _ in 0..MAX_VA_CHAINS {
            assert!(reserve_va_chain(&chains, MAX_VA_CHAINS));
        }
        assert!(!reserve_va_chain(&chains, MAX_VA_CHAINS));
        assert_eq!(chains.load(Ordering::Relaxed), MAX_VA_CHAINS);
    }
    #[test]
    fn every_source_variant_is_pinned_to_the_display_size() {
        let all = source_variants("pipewiresrc fd=3 path=7", 60, (1366, 768), false);
        for variant in &all[..3] {
            assert!(variant.contains(",width=1366,height=768"), "{variant}");
        }
        // a scaled display reports a logical size that is not the stream's pixel size: unpinned fallbacks follow
        for variant in &all[3..] {
            assert!(!variant.contains("width="), "{variant}");
        }
        // an unknown size pins nothing instead of asking for 0x0
        for variant in source_variants("pipewiresrc fd=3 path=7", 60, (0, 0), true) {
            assert!(!variant.contains("width="), "{variant}");
        }
        assert_eq!(pinned((1920, 1080)), ",width=1920,height=1080");
        assert_eq!(pinned((0, 1080)), "");
    }
    fn synthetic(options: VideoOptions) -> Capture {
        Capture::synthetic(options)
    }
    fn wait_for_size(capture: &mut Capture, w: u32, h: u32) -> bool {
        for _ in 0..60 {
            if let Ok(Some(f)) = capture.next_frame(Duration::from_millis(100)) {
                if (f.width, f.height) == (w, h) {
                    return true;
                }
            }
        }
        false
    }
    /// Frames of the first lane and lane `id` together, pulled as the host's loop does: the first
    /// lane waits, the others are drained after it.
    fn frames(capture: &mut Capture, id: u32, n: usize) -> (Vec<EncodedFrame>, Vec<EncodedFrame>) {
        let (mut first, mut other) = (Vec::new(), Vec::new());
        for _ in 0..300 {
            if let Ok(Some(f)) = capture.lane_frame(0, Duration::from_millis(50)) {
                first.push(f);
            }
            while let Ok(Some(f)) = capture.lane_frame(id, Duration::from_millis(5)) {
                other.push(f);
            }
            if first.len() >= n && other.len() >= n {
                break;
            }
        }
        (first, other)
    }
    #[test]
    fn a_second_viewer_gets_its_own_encoder_on_the_same_frames() {
        let mut capture = synthetic(VideoOptions { width: 0, height: 0, fps: 30, kbps: 4000, codecs: vec!["h264".into()], encoder: "software".into(), preset: "fast".into(), chroma444: false });
        let lane = capture.add_lane(600, false).expect("a second encoder on the tee");
        let (first, second) = frames(&mut capture, lane, 30);
        assert!(second.len() >= 30, "the new lane encodes: {}", second.len());
        assert!(first.len() >= 30, "the first lane keeps encoding: {}", first.len());
        assert!(second[0].key, "a new lane starts on a key frame");
        assert_eq!((second[0].width, second[0].height), (320, 180));
        // its own key frames: asking lane 2 for one leaves lane 1 alone
        capture.lane_keyframe(lane);
        let (first, second) = frames(&mut capture, lane, 10);
        assert!(second.iter().any(|f| f.key), "lane 2 got its key frame");
        assert!(!first.iter().any(|f| f.key), "lane 1 did not");
        // its own bitrate, on its own encoder
        capture.set_lane_bitrate(lane, 300);
        let rate = |name: &str| capture.pipeline.by_name(name).unwrap().property::<u32>("bitrate");
        assert_eq!((rate("encoder"), rate(&format!("encoder{lane}"))), (4000, 300));
        assert_eq!(capture.set_size((160, 90)), None, "no resize while encoders share the picture");
        capture.remove_lane(lane);
        assert!(capture.lanes.is_empty());
        let mut after = 0;
        for _ in 0..100 {
            if let Ok(Some(_)) = capture.next_frame(Duration::from_millis(50)) {
                after += 1;
            }
            if after == 20 {
                break;
            }
        }
        assert_eq!(after, 20, "the first lane runs on after the other leaves");
    }
    #[test]
    fn the_running_stream_changes_size_and_comes_back_to_the_display_size() {
        let mut capture = synthetic(VideoOptions { width: 0, height: 0, fps: 30, kbps: 2000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false });
        assert_eq!(capture.size(), (320, 180));
        assert_eq!(capture.set_size_in_place((160, 90)), Some((160, 90)));
        assert!(wait_for_size(&mut capture, 160, 90), "frames at the smaller size");
        assert_eq!(capture.set_size_in_place((0, 0)), Some((320, 180)));
        assert!(wait_for_size(&mut capture, 320, 180), "frames at the display size again");
    }
    #[test]
    fn frames_carry_the_time_they_were_captured() {
        gst::init().unwrap();
        for factory in ["x264enc", "openh264enc"] {
            if gst::ElementFactory::find(factory).is_none() {
                continue;
            }
            let options = VideoOptions { encoder: "software".into(), fps: 30, ..sample_options() };
            // Every picture spends 50 ms on its way to the encoder.
            let source = "videotestsrc is-live=true pattern=ball ! video/x-raw,width=320,height=180 ! identity sleep-time=50000";
            let mut capture = Capture::build(source, (320, 180), options, None, Some(factory), true).unwrap();
            let mut ages = Vec::new();
            while ages.len() < 20 {
                if let Some(f) = capture.next_frame(Duration::from_millis(500)).unwrap() {
                    ages.push(crate::now_us().saturating_sub(f.capture_us) / 1000);
                }
            }
            let mean = ages[5..].iter().sum::<u64>() / 15;
            assert!((25..400).contains(&mean), "{factory}: {ages:?} ms");
        }
    }
    #[test]
    fn a_new_chain_takes_over_without_touching_the_display_size() {
        let mut capture = synthetic(VideoOptions { width: 0, height: 0, fps: 30, kbps: 2000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false });
        let native = capture.native;
        assert_eq!(capture.set_size_by_new_chain((160, 90)), Some((160, 90)));
        assert_eq!(capture.native, native, "a small picture does not redefine the display");
        let first = capture.next_frame(Duration::from_secs(2)).unwrap().expect("the new chain's first frame");
        assert!(first.key && (first.width, first.height) == (160, 90));
        assert_eq!(capture.set_size_by_new_chain((0, 0)), Some((320, 180)));
        assert!(wait_for_size(&mut capture, 320, 180));
    }
    /// A real desktop's stream (its PipeWire node in SECPAR_TEST_NODE), taken as DMA-BUFs and then as copies.
    /// scripts/test-linux-screen.sh starts a headless desktop for it.
    #[test]
    #[ignore = "needs a graphics card with VA-API and a desktop"]
    fn desktop_live_pictures_stay_on_the_card() {
        gst::init().unwrap();
        let node: u32 = std::env::var("SECPAR_TEST_NODE").expect("SECPAR_TEST_NODE").parse().unwrap();
        let hub = Arc::new(crate::pwscreen::Hub::default());
        *FEED.lock().unwrap() = Some((node, hub.clone()));
        let ticks = || {
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            let rest: Vec<u64> = stat.rsplit_once(')').unwrap().1.split_whitespace().skip(11).take(2).map(|n| n.parse().unwrap()).collect();
            rest[0] + rest[1]
        };
        for (card, size) in [(true, (0, 0)), (false, (0, 0)), (true, (1280, 720)), (false, (1280, 720))] {
            if card { crate::convert::forgive() } else { crate::convert::give_up("comparing") }
            let options = VideoOptions { width: size.0, height: size.1, encoder: "vaapi".into(), ..sample_options() };
            let started = std::time::Instant::now();
            let mut capture = Capture::from_source(crate::pwscreen::SOURCE, (1920, 1080), options, None).unwrap();
            assert_eq!(capture.on_card, card);
            let (start, before, start_up) = (std::time::Instant::now(), ticks(), started.elapsed());
            let (mut frames, mut age) = (0u64, 0u64);
            while start.elapsed() < Duration::from_secs(6) {
                if let Ok(Some(f)) = capture.next_frame(Duration::from_millis(200)) {
                    frames += 1;
                    age += crate::now_us().saturating_sub(f.capture_us);
                }
            }
            let secs = start.elapsed().as_secs_f64();
            eprintln!("{} {:?}: {:.1} fps, {:.1} ms from capture to encoded, processor {:.0}%, started in {} ms, pointer {}",
                if card { "graphics card" } else { "processor" }, capture.size(), frames as f64 / secs, age as f64 / frames.max(1) as f64 / 1000.0,
                (ticks() - before) as f64 / secs, start_up.as_millis(), hub.live());
            assert!(frames > 60, "{frames} frames");
        }
    }
    /// The whole chain on a computer with a graphics card: `cargo test --lib graphics_card -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a graphics card with VA-API"]
    fn the_graphics_card_converts_a_stream_through_a_resize_a_second_viewer_and_a_failure() {
        gst::init().unwrap();
        let options = VideoOptions { width: 1280, height: 720, fps: 60, kbps: 8000, codecs: vec!["h264".into()], encoder: "vaapi".into(), preset: "fast".into(), chroma444: false };
        let mut capture = Capture::from_source("videotestsrc is-live=true pattern=smpte ! video/x-raw,format=BGRx,width=1920,height=1080,framerate=60/1 ! vapostproc ! video/x-raw(memory:DMABuf),format=DMA_DRM", (1920, 1080), options, None).unwrap();
        assert!(capture.on_card, "{} converts on the processor", capture.encoder_name());
        assert!(wait_for_size(&mut capture, 1280, 720));
        assert_eq!(capture.set_size((0, 0)), Some((1920, 1080)));
        assert!(capture.on_card && wait_for_size(&mut capture, 1920, 1080));
        let lane = capture.add_lane(2000, false).expect("a second encoder");
        let (first, second) = frames(&mut capture, lane, 30);
        assert!(first.len() >= 30 && second.len() >= 30, "{} and {}", first.len(), second.len());
        capture.remove_lane(lane);
        // Only the failure may move it, not the race between the two ways.
        capture.race.settle();
        assert!(capture.on_card, "the graphics card fell behind before the failure");
        let source = capture.pipeline.by_name("isolate").unwrap();
        source.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, |_, _| gst::PadProbeReturn::Drop);
        gst::element_error!(source, gst::StreamError::Failed, ["a failure for the test"]);
        // Pictures made before the failure come out first.
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while capture.on_card && std::time::Instant::now() < until {
            capture.next_frame(Duration::from_millis(100)).expect("the stream goes on");
        }
        assert!(!capture.on_card, "with the processor converting");
        assert!(wait_for_size(&mut capture, 1920, 1080));
    }
    #[test]
    fn a_size_change_never_reaches_the_pipewire_source() {
        gst::init().unwrap();
        let options = VideoOptions { width: 0, height: 0, fps: 30, kbps: 2000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false };
        let encoder = candidates(&options).pop().unwrap();
        let pipeline = gst::parse::launch(&description("videotestsrc name=fake_source is-live=true pattern=ball ! video/x-raw,width=320,height=180", &encoder, &options, (320, 180), false))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
        isolate_source(&pipeline);
        let reached = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter = reached.clone();
        // what pipewiresrc would see: upstream events leaving the first element
        pipeline.by_name("fake_source").unwrap().static_pad("src").unwrap().add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_, info| {
            if let Some(gst::PadProbeData::Event(e)) = info.data.as_ref() {
                if e.type_() == gst::EventType::Reconfigure {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            gst::PadProbeReturn::Ok
        });
        pipeline.set_state(gst::State::Playing).unwrap();
        let sink = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
        assert!(sink.try_pull_sample(gst::ClockTime::from_seconds(3)).is_some());
        let before = reached.load(std::sync::atomic::Ordering::SeqCst);
        let filter = pipeline.by_name("size").unwrap();
        let caps = gst::Caps::builder("video/x-raw").field("format", "I420").field("framerate", gst::Fraction::new(30, 1)).field("width", 160i32).field("height", 90i32).build();
        filter.set_property("caps", caps);
        let mut got = false;
        for _ in 0..40 {
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(100)) {
                let s = sample.caps().and_then(|c| c.structure(0).map(|s| s.get::<i32>("width").unwrap_or(0))).unwrap_or(0);
                if s == 160 {
                    got = true;
                    break;
                }
            }
        }
        let _ = pipeline.set_state(gst::State::Null);
        assert!(got, "the picture changed size");
        assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), before, "no reconfigure reached the source");
    }
    #[test]
    fn the_encoder_is_told_the_source_is_live() {
        gst::init().unwrap();
        let options = VideoOptions { width: 0, height: 0, fps: 30, kbps: 2000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false };
        let encoder = candidates(&options).pop().unwrap();
        // not a live source: the answer upstream is "not live", as pipewiresrc gives while it negotiates
        let pipeline = gst::parse::launch(&description("videotestsrc", &encoder, &options, (320, 180), false)).unwrap().downcast::<gst::Pipeline>().unwrap();
        let pad = pipeline.by_name("size").unwrap().static_pad("src").unwrap();
        let ask = |pad: &gst::Pad| {
            let mut query = gst::query::Latency::new();
            pad.query(&mut query);
            query.result().0
        };
        assert!(!ask(&pad), "without the claim this chain is not live");
        claim_live(pipeline.upcast_ref(), "size");
        assert!(ask(&pad), "the encoder must see a live source and so keep no output delay");
    }
    #[test]
    fn aspect_ratio_and_native_request_are_preserved() {
        assert_eq!(fit((1920, 1200), (1280, 720)), (1152, 720));
        assert_eq!(fit((1920, 1080), (0, 0)), (1920, 1080));
    }
    #[test]
    fn only_raw_frames_may_be_dropped() {
        let options = VideoOptions {
            width: 320,
            height: 180,
            fps: 60,
            kbps: 2000,
            codecs: vec!["h264".into()],
            encoder: "auto".into(),
            preset: "fast".into(),
            chroma444: false,
        };
        let candidate = candidates(&options).pop().unwrap();
        let text = description("videotestsrc", &candidate, &options, (320, 180), false);
        assert!(text.find("leaky=downstream").unwrap() < text.find("name=encoder").unwrap());
        assert!(text.contains("alignment=au"));
        assert!(text.contains("max-buffers=2 drop=false"));
    }
    /// Packed 4:4:4 through a real encoder and decoder: a red picture comes back with Y on top,
    /// red's Cb in the bottom half and red's Cr in the chroma plane, as clients unpack it.
    #[test]
    fn packed_frames_survive_encoding_with_their_layout() {
        gst::init().unwrap();
        for needed in ["videotestsrc", "x264enc", "avdec_h264", "rawvideoparse"] {
            if gst::ElementFactory::find(needed).is_none() {
                return eprintln!("{needed} is not installed");
            }
        }
        let options = VideoOptions { width: 320, height: 180, fps: 30, kbps: 4000, codecs: vec!["h264".into()], encoder: "software".into(), preset: "fast".into(), chroma444: true };
        let encoder = candidates(&options).into_iter().find(|e| e.factory == "x264enc").unwrap();
        let text = description("videotestsrc num-buffers=10 pattern=solid-color foreground-color=0xffff0000 ! video/x-raw,width=320,height=180", &encoder, &options, (320, 180), true);
        assert!(text.contains("format=Y444") && text.contains("height=360"), "{text}");
        let text = text.replace("appsink name=output", "avdec_h264 ! video/x-raw,format=I420 ! appsink name=output");
        let pipeline = gst::parse::launch(&text).unwrap().downcast::<gst::Pipeline>().unwrap();
        let sink = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(10)).expect("a decoded frame");
        let _ = pipeline.set_state(gst::State::Null);
        let caps = sample.caps().unwrap().structure(0).unwrap().to_owned();
        assert_eq!((caps.get::<i32>("width").unwrap(), caps.get::<i32>("height").unwrap()), (320, 360));
        let buffer = sample.buffer().unwrap().map_readable().unwrap();
        let (w, h) = (320usize, 180usize);
        let near = |got: u8, want: i32| (got as i32 - want).abs() <= 4;
        // BT.709 limited range for pure red: Y 63, Cb 102, Cr 240.
        assert!(near(buffer[(h / 2) * w + w / 2], 63), "Y {}", buffer[(h / 2) * w + w / 2]);
        assert!(near(buffer[(h + h / 2) * w + w / 2], 102), "Cb {}", buffer[(h + h / 2) * w + w / 2]);
        // In I420 the decoder's two chroma planes hold, between them, the Cr samples.
        let chroma = &buffer[w * 2 * h..];
        assert!(chroma.iter().take(w * h / 2).all(|c| near(*c, 240)), "Cr");
    }
    /// Full colour keeps one-pixel colour detail through a real encoder and decoder: columns that
    /// alternate red and blue every pixel come back alternating, where 4:2:0 averages them to one
    /// purple. Measured as the share of the source's column-to-column Cr swing that survives,
    /// after unpacking the way clients do (Cb below the picture, Cr pairs in the chroma planes).
    #[test]
    fn packed_frames_keep_one_pixel_colour_detail() {
        gst::init().unwrap();
        for needed in ["appsrc", "x264enc", "avdec_h264", "rawvideoparse"] {
            if gst::ElementFactory::find(needed).is_none() {
                return eprintln!("{needed} is not installed");
            }
        }
        let (w, h) = (640usize, 360usize);
        // BGRx: even columns red, odd columns blue.
        let mut frame = vec![0u8; w * h * 4];
        for (i, px) in frame.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(if i % 2 == 0 { &[0, 0, 255, 0] } else { &[255, 0, 0, 0] });
        }
        let run = |packed: bool| -> f64 {
            let options = VideoOptions { width: w as u32, height: h as u32, fps: 30, kbps: 6000, codecs: vec!["h264".into()], encoder: "software".into(), preset: "fast".into(), chroma444: packed };
            let encoder = candidates(&options).into_iter().find(|e| e.factory == "x264enc").unwrap();
            let source = format!("appsrc name=src format=time caps=video/x-raw,format=BGRx,width={w},height={h},framerate=30/1");
            let text = description(&source, &encoder, &options, (w as u32, h as u32), packed);
            let text = text.replace("appsink name=output", "avdec_h264 ! video/x-raw,format=I420 ! appsink name=output");
            let pipeline = gst::parse::launch(&text).unwrap().downcast::<gst::Pipeline>().unwrap();
            let src = pipeline.by_name("src").unwrap().downcast::<gstreamer_app::AppSrc>().unwrap();
            let sink = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
            pipeline.set_state(gst::State::Playing).unwrap();
            for n in 0..10u64 {
                let mut buffer = gst::Buffer::from_slice(frame.clone());
                buffer.get_mut().unwrap().set_pts(gst::ClockTime::from_mseconds(n * 33));
                src.push_buffer(buffer).unwrap();
            }
            let _ = src.end_of_stream();
            let mut last = None;
            while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(5)) {
                last = Some(sample);
            }
            let _ = pipeline.set_state(gst::State::Null);
            let sample = last.expect("a decoded frame");
            let b = sample.buffer().unwrap().map_readable().unwrap().to_vec();
            // Cr per pixel of the middle row, unpacked as each layout is drawn.
            let y = h / 2;
            let cr: Vec<f64> = if packed {
                // I420 of a w x 2h frame: Y (w*2h), U (w/2 * h), V (w/2 * h). Chroma row y holds
                // Cr of picture row y: pixel 2k in U, 2k+1 in V.
                let (u, v) = (w * 2 * h, w * 2 * h + w / 2 * h);
                (0..w).map(|x| b[if x % 2 == 0 { u } else { v } + y * (w / 2) + x / 2] as f64).collect()
            } else {
                let v = w * h + w / 2 * (h / 2);
                (0..w).map(|x| b[v + (y / 2) * (w / 2) + x / 2] as f64).collect()
            };
            // Red's Cr is 240 and blue's 118 (BT.709 limited): a swing of 122 per column.
            let swing: f64 = cr[8..w - 8].windows(2).map(|p| (p[1] - p[0]).abs()).sum::<f64>() / (w - 17) as f64;
            swing / 122.0
        };
        let (subsampled, full) = (run(false), run(true));
        eprintln!("one-pixel colour detail kept: 4:2:0 {:.0}%, full colour {:.0}%", subsampled * 100., full * 100.);
        assert!(subsampled < 0.1, "4:2:0 can't hold it: {subsampled}");
        assert!(full > 0.9, "full colour lost it: {full}");
    }
    #[test]
    fn frames_carry_when_they_were_captured_and_encoded() {
        gst::init().unwrap();
        for encoder in ["x264enc", "openh264enc"] {
            if gst::ElementFactory::find(encoder).is_none() { eprintln!("{encoder} not installed"); continue; }
            let options = VideoOptions { width: 640, height: 360, ..sample_options() };
            let mut capture = Capture::build("videotestsrc is-live=true pattern=ball", (640, 360), options, None, Some(encoder), true).unwrap();
            let second = capture.add_lane(2000, false).unwrap();
            let (mut n, mut encode) = ([0, 0], 0);
            for _ in 0..40 {
                for (i, id) in [0, second].into_iter().enumerate() {
                    let Some(f) = capture.lane_frame(id, Duration::from_millis(100)).unwrap() else { continue };
                    assert!(f.capture_us <= f.encode_us && f.encode_us <= f.encoded_us, "{encoder} {} {} {}", f.capture_us, f.encode_us, f.encoded_us);
                    assert!(f.encoded_us - f.capture_us < 1_000_000, "{encoder}: a capture time from another clock");
                    n[i] += u32::from(f.encode_us > f.capture_us);
                    encode += f.encoded_us - f.encode_us;
                }
            }
            eprintln!("{encoder}: timed {n:?} of 40, encode {} us avg", encode / 80);
            assert!(n.iter().all(|n| *n > 20), "{encoder}: {n:?}");
        }
    }
    #[test]
    fn synthetic_video_encodes_complete_annexb_frames_and_forces_idr() {
        gst::init().unwrap();
        let options = VideoOptions {
            width: 320,
            height: 180,
            fps: 60,
            kbps: 2000,
            codecs: vec!["h264".into()],
            encoder: "auto".into(),
            preset: "fast".into(),
            chroma444: false,
        };
        let mut capture = Capture::from_source(
            "videotestsrc is-live=true pattern=ball",
            (320, 180),
            options,
            None,
        )
        .expect("Synthetic H264 encoder requires x264 or OpenH264; no desktop capture is involved");
        let first = capture.next_frame(Duration::from_secs(1)).unwrap().unwrap();
        assert!(first.key);
        assert_eq!((first.width, first.height), (320, 180));
        assert!(first.data.windows(3).any(|b| b == [0, 0, 1]));
        capture.request_keyframe();
        let mut key = false;
        for _ in 0..10 {
            if let Some(frame) = capture.next_frame(Duration::from_millis(100)).unwrap() {
                assert!(frame.capture_us <= crate::now_us());
                key |= frame.key;
            }
        }
        assert!(key, "On-demand recovery keyframe");
    }
    #[test]
    fn startup_preserves_the_actual_capture_failure() {
        gst::init().unwrap();
        let options=VideoOptions {width:320,height:180,fps:30,kbps:2000,codecs:vec!["h264".into()],encoder:"auto".into(),preset:"fast".into(),chroma444:false};
        let result=Capture::from_source("secpar_missing_capture_source",(320,180),options,None);
        let error=result.err().expect("Missing synthetic source must fail");
        assert!(error.contains("secpar_missing_capture_source"),"{error}");
        assert!(error.contains("264enc"),"Encoder attempt must be identified: {error}");
    }
}
