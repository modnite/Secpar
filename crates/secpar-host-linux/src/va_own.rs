//! Secpar's own VA encoder for Intel chips (`native/va`), as a GStreamer element that takes the place of
//! GStreamer's. Those start over with a key frame for every loss and every change of bitrate. This one
//! changes the bitrate as it goes, keeps a picture a second, and heals a loss with one frame made from
//! the kept picture alone.
use gstreamer::{self as gst, glib, prelude::*, subclass::prelude::*};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const NAME: &str = "secparvaenc";
/// Pictures the chip works on at once.
const DEPTH: usize = 2;
const NO_SURFACE: u32 = u32::MAX;

#[repr(C)]
struct Options {
    hevc: u32,
    low_power: u32,
    width: u32,
    height: u32,
    fps: u32,
    kbps: u32,
    quality: u32,
    buffer_ms: u32,
}
extern "C" {
    fn secpar_va_display(node: *const c_char) -> *mut c_void;
    fn secpar_va_of_memory(memory: *mut c_void, surface: *mut u32) -> *mut c_void;
    fn secpar_va_takes_memory() -> c_int;
    fn secpar_va_open(display: *mut c_void, options: *const Options, error: *mut c_char, room: usize) -> *mut c_void;
    fn secpar_va_close(own: *mut c_void);
    fn secpar_va_like(own: *mut c_void, bits: u32);
    fn secpar_va_bitrate(own: *mut c_void, kbps: u32, buffer_ms: u32);
    fn secpar_va_upload(own: *mut c_void, y: *const u8, y_stride: usize, uv: *const u8, uv_stride: usize, error: *mut c_char, room: usize) -> u32;
    fn secpar_va_submit(own: *mut c_void, surface: u32, from: c_int, keep: c_int, key: *mut c_int, error: *mut c_char, room: usize) -> c_int;
    fn secpar_va_collect(own: *mut c_void, at: c_int, surface: u32, size: *mut usize, error: *mut c_char, room: usize) -> *const u8;
}
type Text = [c_char; 160];
fn text(t: &Text) -> String {
    // SAFETY: snprintf ends what it writes, and the rest is zero.
    unsafe { CStr::from_ptr(t.as_ptr()) }.to_string_lossy().into_owned()
}

/// One open encoder. `submit` and `collect` may run at the same time, each on one thread.
struct Native {
    raw: *mut c_void,
    display: *mut c_void,
}
// SAFETY: the C++ side keeps what `submit` and `collect` touch apart; everything else runs with `submit`.
unsafe impl Send for Native {}
unsafe impl Sync for Native {}
impl Drop for Native {
    fn drop(&mut self) {
        unsafe { secpar_va_close(self.raw) }
    }
}
impl Native {
    fn open(display: *mut c_void, options: &Options) -> Result<Native, String> {
        let mut error: Text = [0; 160];
        let raw = unsafe { secpar_va_open(display, options, error.as_mut_ptr(), error.len()) };
        if raw.is_null() { Err(text(&error)) } else { Ok(Native { raw, display }) }
    }
}

/// The picture's place on the chip, for one that GStreamer's converter left there.
fn on_chip(buffer: &gst::BufferRef) -> Option<(*mut c_void, u32)> {
    if buffer.n_memory() == 0 {
        return None;
    }
    let memory = buffer.peek_memory(0);
    if !memory.is_type("VAMemory") {
        return None;
    }
    let mut surface = NO_SURFACE;
    let display = unsafe { secpar_va_of_memory(memory.as_ptr() as *mut c_void, &mut surface) };
    (!display.is_null()).then_some((display, surface))
}

mod imp {
    use super::*;
    use gstreamer_video::prelude::*;

    struct Set {
        kbps: u32,
        buffer_ms: u32,
        like: u32,
        key_int: u32,
        usage: u32,
        hevc: bool,
        low_power: bool,
        device: String,
    }
    impl Default for Set {
        fn default() -> Self {
            Set { kbps: 8000, buffer_ms: 0, like: 0, key_int: 600, usage: 0, hevc: false, low_power: false, device: "/dev/dri/renderD128".into() }
        }
    }
    /// What goes out, in this order.
    enum Item {
        Event(gst::Event),
        Picture { own: Arc<Native>, at: c_int, surface: u32, input: gst::Buffer, key: bool, mark: u32 },
    }
    #[derive(Default)]
    struct Line {
        items: VecDeque<Item>,
        /// Pictures the chip has and those not yet handed on.
        pictures: usize,
        stopping: bool,
        /// Why nothing more goes out.
        flow: Option<gst::FlowError>,
    }
    #[derive(Default)]
    struct Chain {
        info: Option<gstreamer_video::VideoInfo>,
        own: Option<Arc<Native>>,
        /// Frames since the last key frame and since the last kept one.
        since_key: u32,
        since_kept: u32,
    }
    #[derive(Default)]
    pub struct SecparVaEnc {
        set: Mutex<Set>,
        chain: Mutex<Chain>,
        line: Arc<(Mutex<Line>, Condvar)>,
        worker: Mutex<Option<std::thread::JoinHandle<()>>>,
        force_key: AtomicBool,
        pub go_back: AtomicBool,
        pub keep: AtomicBool,
        /// Counts the kept pictures.
        pub kept: AtomicU32,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SecparVaEnc {
        const NAME: &'static str = "SecparVaEnc";
        type Type = super::SecparVaEnc;
        type ParentType = gst::Element;
        fn with_class(_: &Self::Class) -> Self {
            Self::default()
        }
    }
    impl ObjectImpl for SecparVaEnc {
        fn properties() -> &'static [glib::ParamSpec] {
            static P: std::sync::OnceLock<Vec<glib::ParamSpec>> = std::sync::OnceLock::new();
            P.get_or_init(|| {
                let uint = |name: &str| glib::ParamSpecUInt::builder(name).build();
                vec![uint("bitrate"), uint("buffer"), uint("like"), uint("key-int-max"), uint("target-usage"), glib::ParamSpecBoolean::builder("low-power").build(),
                    glib::ParamSpecString::builder("codec").build(), glib::ParamSpecString::builder("device").build()]
            })
        }
        fn set_property(&self, _: usize, value: &glib::Value, p: &glib::ParamSpec) {
            let mut set = self.set.lock().unwrap();
            match p.name() {
                "bitrate" => set.kbps = value.get().unwrap(),
                "buffer" => set.buffer_ms = value.get().unwrap(),
                "like" => set.like = value.get().unwrap(),
                "key-int-max" => set.key_int = value.get().unwrap(),
                "target-usage" => set.usage = value.get().unwrap(),
                "low-power" => set.low_power = value.get().unwrap(),
                "codec" => set.hevc = value.get::<Option<String>>().unwrap().as_deref() == Some("hevc"),
                "device" => set.device = value.get::<Option<String>>().unwrap().unwrap_or_default(),
                _ => {}
            }
        }
        fn property(&self, _: usize, p: &glib::ParamSpec) -> glib::Value {
            let set = self.set.lock().unwrap();
            match p.name() {
                "bitrate" => set.kbps.to_value(),
                "buffer" => set.buffer_ms.to_value(),
                "like" => set.like.to_value(),
                "key-int-max" => set.key_int.to_value(),
                "target-usage" => set.usage.to_value(),
                "low-power" => set.low_power.to_value(),
                "codec" => (if set.hevc { "hevc" } else { "h264" }).to_value(),
                _ => set.device.to_value(),
            }
        }
        fn constructed(&self) {
            self.parent_constructed();
            let me = self.obj();
            let class = me.class();
            let sink = gst::Pad::builder_from_template(&class.pad_template("sink").unwrap())
                .chain_function(|_, parent, buffer| Self::catch_panic_pad_function(parent, || Err(gst::FlowError::Error), |me| me.chain(buffer)))
                .event_function(|pad, parent, event| Self::catch_panic_pad_function(parent, || false, |me| me.sink_event(pad, event)))
                .build();
            let src = gst::Pad::builder_from_template(&class.pad_template("src").unwrap())
                .event_function(|pad, parent, event| Self::catch_panic_pad_function(parent, || false, |me| me.src_event(pad, event)))
                .build();
            me.add_pad(&sink).unwrap();
            me.add_pad(&src).unwrap();
        }
    }
    impl GstObjectImpl for SecparVaEnc {}
    impl ElementImpl for SecparVaEnc {
        fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
            static M: std::sync::OnceLock<gst::subclass::ElementMetadata> = std::sync::OnceLock::new();
            Some(M.get_or_init(|| gst::subclass::ElementMetadata::new("Secpar VA encoder", "Codec/Encoder/Video/Hardware", "H.264 and HEVC on Intel chips", "Secpar")))
        }
        fn pad_templates() -> &'static [gst::PadTemplate] {
            static T: std::sync::OnceLock<Vec<gst::PadTemplate>> = std::sync::OnceLock::new();
            T.get_or_init(|| {
                let raw = |memory: &str| format!("video/x-raw{memory},format=NV12,width=[64,8192],height=[64,8192],framerate=[1/1,240/1]");
                let sink = if unsafe { secpar_va_takes_memory() } != 0 { format!("{};{}", raw("(memory:VAMemory)"), raw("")) } else { raw("") };
                let coded = "video/x-h264,stream-format=byte-stream,alignment=au;video/x-h265,stream-format=byte-stream,alignment=au";
                let make = |name, direction, caps: &str| gst::PadTemplate::new(name, direction, gst::PadPresence::Always, &caps.parse::<gst::Caps>().unwrap()).unwrap();
                vec![make("sink", gst::PadDirection::Sink, &sink), make("src", gst::PadDirection::Src, coded)]
            })
        }
        fn change_state(&self, change: gst::StateChange) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
            match change {
                gst::StateChange::ReadyToPaused => self.start(),
                gst::StateChange::PausedToReady => {
                    self.line.0.lock().unwrap().stopping = true;
                    self.line.1.notify_all();
                }
                _ => {}
            }
            let done = self.parent_change_state(change)?;
            if change == gst::StateChange::PausedToReady {
                // The pads are off, so nothing holds the worker.
                if let Some(worker) = self.worker.lock().unwrap().take() {
                    let _ = worker.join();
                }
                *self.line.0.lock().unwrap() = Line::default();
                *self.chain.lock().unwrap() = Chain::default();
            }
            Ok(done)
        }
    }

    impl SecparVaEnc {
        fn pad(&self, name: &str) -> gst::Pad {
            self.obj().static_pad(name).unwrap()
        }
        fn start(&self) {
            *self.line.0.lock().unwrap() = Line::default();
            let (line, src, element) = (self.line.clone(), self.pad("src"), self.obj().downgrade());
            let worker = std::thread::Builder::new().name("secpar-va-out".into()).spawn(move || while hand_on(&line, &src, &element) {});
            *self.worker.lock().unwrap() = worker.ok();
        }
        fn push(&self, item: Item) {
            let mut line = self.line.0.lock().unwrap();
            line.pictures += matches!(item, Item::Picture { .. }) as usize;
            line.items.push_back(item);
            self.line.1.notify_all();
        }
        fn fail(&self, error: &str) -> gst::FlowError {
            gst::element_imp_error!(self, gst::StreamError::Encode, ("Secpar's VA encoder: {error}"));
            gst::FlowError::Error
        }

        fn sink_event(&self, pad: &gst::Pad, event: gst::Event) -> bool {
            if let gst::EventView::Caps(caps) = event.view() {
                return self.set_caps(caps.caps());
            }
            if !event.is_serialized() {
                return gst::Pad::event_default(pad, Some(&*self.obj()), event);
            }
            if event.type_() == gst::EventType::FlushStop {
                return self.pad("src").push_event(event);
            }
            self.push(Item::Event(event));
            true
        }
        fn src_event(&self, pad: &gst::Pad, event: gst::Event) -> bool {
            if gstreamer_video::UpstreamForceKeyUnitEvent::parse(&event).is_ok() {
                self.force_key.store(true, Ordering::Relaxed);
                return true;
            }
            gst::Pad::event_default(pad, Some(&*self.obj()), event)
        }
        fn set_caps(&self, caps: &gst::CapsRef) -> bool {
            let Ok(info) = gstreamer_video::VideoInfo::from_caps(caps) else { return false };
            let hevc = self.set.lock().unwrap().hevc;
            let mut out = gst::Caps::builder(if hevc { "video/x-h265" } else { "video/x-h264" })
                .field("stream-format", "byte-stream").field("alignment", "au").field("profile", if hevc { "main" } else { "high" })
                .field("width", info.width() as i32).field("height", info.height() as i32).field("framerate", info.fps());
            if let Some(c) = caps.structure(0).and_then(|s| s.get::<String>("colorimetry").ok()) {
                out = out.field("colorimetry", c);
            }
            let mut chain = self.chain.lock().unwrap();
            if chain.info.as_ref().is_none_or(|old| (old.width(), old.height(), old.fps()) != (info.width(), info.height(), info.fps())) {
                chain.own = None; // the worker still holds the old one for what it has
            }
            chain.info = Some(info);
            self.push(Item::Event(gst::event::Caps::new(&out.build())));
            true
        }

        fn chain(&self, input: gst::Buffer) -> Result<gst::FlowSuccess, gst::FlowError> {
            let mut chain = self.chain.lock().unwrap();
            let Some(info) = chain.info.clone() else { return Err(gst::FlowError::NotNegotiated) };
            {
                let line = self.line.0.lock().unwrap();
                let line = self.line.1.wait_while(line, |l| l.pictures >= DEPTH && !l.stopping && l.flow.is_none()).unwrap();
                if line.stopping {
                    return Err(gst::FlowError::Flushing);
                }
                if let Some(flow) = line.flow {
                    return Err(flow);
                }
            }
            let place = on_chip(&input);
            let set = self.set.lock().unwrap();
            let (kbps, key_int, like) = (set.kbps, set.key_int, set.like);
            let buffer_ms = if set.buffer_ms == 0 { super::buffer_ms(set.hevc, set.low_power) } else { set.buffer_ms };
            let fps = (info.fps().numer() as f64 / info.fps().denom().max(1) as f64).round().max(1.0) as u32;
            // The converter's display is another handle for the same chip: a picture belongs to its own.
            if place.is_some_and(|(display, _)| chain.own.as_ref().is_some_and(|o| o.display != display)) {
                chain.own = None;
            }
            if chain.own.is_none() {
                let display = match place {
                    Some((display, _)) => display,
                    None => unsafe { secpar_va_display(CString::new(set.device.as_str()).unwrap_or_default().as_ptr()) },
                };
                let options = Options { hevc: set.hevc as u32, low_power: set.low_power as u32, width: info.width(), height: info.height(), fps, kbps, quality: set.usage, buffer_ms };
                chain.own = Some(Arc::new(Native::open(display, &options).map_err(|e| self.fail(&e))?));
            }
            drop(set);
            let own = chain.own.clone().unwrap();
            let mut error: Text = [0; 160];
            let surface = match place {
                Some((_, surface)) => surface,
                None => {
                    let frame = gstreamer_video::VideoFrameRef::from_buffer_ref_readable(&input, &info).map_err(|_| self.fail("could not read the picture"))?;
                    let (y, uv) = (frame.plane_data(0).map_err(|_| gst::FlowError::Error)?, frame.plane_data(1).map_err(|_| gst::FlowError::Error)?);
                    let (ys, uvs) = (frame.plane_stride()[0] as usize, frame.plane_stride()[1] as usize);
                    let (w, h) = (info.width() as usize, info.height() as usize);
                    if y.len() < ys * (h - 1) + w || uv.len() < uvs * (h / 2 - 1) + w {
                        return Err(self.fail("the picture is too small"));
                    }
                    unsafe { secpar_va_upload(own.raw, y.as_ptr(), ys, uv.as_ptr(), uvs, error.as_mut_ptr(), error.len()) }
                }
            };
            if surface == NO_SURFACE {
                return Err(self.fail(&text(&error)));
            }
            let keeps = self.keep.load(Ordering::Relaxed);
            let force = self.force_key.swap(false, Ordering::Relaxed) || chain.since_key >= key_int;
            let back = self.go_back.swap(false, Ordering::Relaxed);
            let from = if force { 2 } else if back { 1 } else { 0 };
            // Not the repair itself: it may get lost too.
            let keep = keeps && (force || (!back && chain.since_kept + 1 >= fps));
            let mut key = 0;
<<<<<<< HEAD
            unsafe {
                secpar_va_bitrate(own.raw, kbps, buffer_ms);
                secpar_va_like(own.raw, like);
            }
=======
            unsafe { secpar_va_bitrate(own.raw, kbps, buffer_ms) };
>>>>>>> 96b948edf3034f507aae0f11f89243d7a5876d9c
            let at = unsafe { secpar_va_submit(own.raw, surface, from, if keep { 1 } else if keeps { 2 } else { 0 }, &mut key, error.as_mut_ptr(), error.len()) };
            if at < 0 {
                return Err(self.fail(&text(&error)));
            }
            let key = key != 0;
            let keep = keep || (keeps && key); // so a loss in the first second needs no key frame either
            chain.since_key = if key { 1 } else { chain.since_key + 1 };
            chain.since_kept = if keep { 0 } else { chain.since_kept.saturating_add(1) };
            let number = if keep { self.kept.fetch_add(1, Ordering::Relaxed) + 1 } else { 0 };
            if key && !keep {
                self.kept.fetch_add(1, Ordering::Relaxed); // the kept one is gone
            }
            let mark = number << 1 | (from == 1 && !key) as u32;
            self.push(Item::Picture { own, at, surface, input, key, mark });
            Ok(gst::FlowSuccess::Ok)
        }
    }

    /// Hands on the next thing in line. False when there will be no more.
    fn hand_on(line: &(Mutex<Line>, Condvar), src: &gst::Pad, element: &glib::WeakRef<super::SecparVaEnc>) -> bool {
        let item = {
            let mut l = line.1.wait_while(line.0.lock().unwrap(), |l| l.items.is_empty() && !l.stopping).unwrap();
            if l.stopping {
                // The chip must be done with the pictures before anyone else gets them.
                let left = std::mem::take(&mut l.items);
                drop(l);
                for item in left {
                    let _ = take(&item);
                }
                return false;
            }
            l.items.pop_front().unwrap()
        };
        let flow = match &item {
            Item::Event(event) => {
                src.push_event(event.clone());
                return true;
            }
            Item::Picture { input, key, mark, .. } => match take(&item) {
                Ok(bytes) => {
                    let mut out = gst::Buffer::from_mut_slice(bytes);
                    let b = out.get_mut().unwrap();
                    b.set_pts(input.pts());
                    b.set_duration(input.duration());
                    b.set_offset(*mark as u64);
                    if !key {
                        b.set_flags(gst::BufferFlags::DELTA_UNIT);
                    }
                    src.push(out).map(|_| ())
                }
                Err(error) => {
                    if let Some(e) = element.upgrade() {
                        e.imp().fail(&error);
                    }
                    Err(gst::FlowError::Error)
                }
            },
        };
        drop(item);
        let mut l = line.0.lock().unwrap();
        l.pictures -= 1;
        if let Err(error) = flow {
            l.flow.get_or_insert(error);
        }
        line.1.notify_all();
        true
    }
    fn take(item: &Item) -> Result<Vec<u8>, String> {
        let Item::Picture { own, at, surface, .. } = item else { return Ok(Vec::new()) };
        let (mut error, mut size): (Text, usize) = ([0; 160], 0);
        let bytes = unsafe { secpar_va_collect(own.raw, *at, *surface, &mut size, error.as_mut_ptr(), error.len()) };
        if bytes.is_null() {
            return Err(text(&error));
        }
        // SAFETY: the bytes stay until this number is submitted again, which waits for this picture.
        Ok(unsafe { std::slice::from_raw_parts(bytes, size) }.to_vec())
    }
}
glib::wrapper! {
    pub struct SecparVaEnc(ObjectSubclass<imp::SecparVaEnc>) @extends gst::Element, gst::Object;
}
impl SecparVaEnc {
    /// Keeps a picture a second to go back to, from the next one on.
    pub fn keep(&self, on: bool) {
        self.imp().keep.store(on, Ordering::Relaxed);
    }
    /// The next picture is made from the kept one alone.
    pub fn go_back(&self) {
        self.imp().go_back.store(true, Ordering::Relaxed);
    }
    /// The number of the picture kept now.
    pub fn kept(&self) -> u32 {
        self.imp().kept.load(Ordering::Relaxed)
    }
}

/// What a picture may borrow from the bitrate to come, in ms. The driver takes it from the first picture
/// only. Picked on two chips and ten scenes by what a viewer sees at each moment: more makes single pictures
/// and repairs late, less a stream start blurry. A buffer that starts full holds normal H.264 at 43 dB. Low
/// power H.264 loses nothing with a short one; normal H.264 falls up to 11 dB at 16 Mbps.
fn buffer_ms(hevc: bool, low_power: bool) -> u32 {
    match (hevc, low_power) {
        (false, true) => 175,
        (true, false) => 1500,
        _ => 2000,
    }
}

/// Set when it failed here: GStreamer's encoders from then on, until the host restarts.
static BROKEN: AtomicBool = AtomicBool::new(false);
pub fn give_up(why: &str) {
    if !BROKEN.swap(true, Ordering::Relaxed) {
        eprintln!("secpar: GStreamer's VA encoders from now on: {why}");
    }
}

/// Whether it takes the place of `factory`, one of GStreamer's VA encoders: on Intel chips where its
/// pictures come out right.
pub fn fits(factory: &str) -> bool {
    // SECPAR_VA=gstreamer|own: one of the two, for comparing them on a machine.
    let forced = std::env::var("SECPAR_VA").ok();
    if BROKEN.load(Ordering::Relaxed) || forced.as_deref() == Some("gstreamer") || !crate::gpus::intel(factory) || std::env::var("SECPAR_ENCODER_PROPS").is_ok_and(|p| !p.trim().is_empty()) {
        return false;
    }
    // In HEVC streams start sharper with GStreamer's.
    if is_hevc(factory) && forced.as_deref() != Some("own") {
        return false;
    }
    static TRIALS: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
    let mut trials = TRIALS.lock().unwrap();
    if let Some((_, good)) = trials.iter().find(|(f, _)| f == factory) {
        return *good;
    }
    let result = gst::Element::register(None, NAME, gst::Rank::NONE, SecparVaEnc::static_type()).map_err(|e| e.to_string()).and_then(|_| trial(factory));
    match &result {
        Ok(db) => eprintln!("secpar: Secpar's own encoder in place of {factory}: {db:.0} dB in its trial"),
        Err(why) => eprintln!("secpar: {factory} stays GStreamer's: {why}"),
    }
    trials.push((factory.to_string(), result.is_ok()));
    result.is_ok()
}
fn is_hevc(factory: &str) -> bool {
    factory.contains("h265")
}
fn device(factory: &str) -> String {
    let element = gst::ElementFactory::make(factory).build().ok();
    element.filter(|e| e.find_property("device-path").is_some()).and_then(|e| e.property::<Option<String>>("device-path")).unwrap_or_else(|| "/dev/dri/renderD128".into())
}
/// The element in place of `factory`, with those of its properties that both have.
pub fn describe(factory: &str, properties: &str, name: &str) -> String {
    let same: Vec<&str> = properties.split_whitespace().filter(|p| ["bitrate=", "key-int-max=", "target-usage="].iter().any(|k| p.starts_with(k))).collect();
    format!("{NAME} name={name} codec={} low-power={} device={} {}", if is_hevc(factory) { "hevc" } else { "h264" }, factory.ends_with("lpenc"), device(factory), same.join(" "))
}

/// The quality a decoder must see in every picture of the trial.
const GOOD: f64 = 32.0;
/// Encodes a few known pictures, one of them a repair, and has the chip's decoder show them: a wrong
/// parameter shows as a picture that drifts away, and nothing reports an error. Answers the worst one's dB.
fn trial(factory: &str) -> Result<f64, String> {
    const W: usize = 640;
    const H: usize = 360;
    let hevc = is_hevc(factory);
    let decoder = format!("{}dec", factory.strip_suffix("lpenc").or(factory.strip_suffix("enc")).unwrap_or(factory));
    if gst::ElementFactory::find(&decoder).is_none() {
        return Err(format!("there is no {decoder} to check its pictures with"));
    }
    let device = CString::new(device(factory)).map_err(|e| e.to_string())?;
    let display = unsafe { secpar_va_display(device.as_ptr()) };
    if display.is_null() {
        return Err("its driver isn't Intel's current one".into());
    }
    let own = Native::open(display, &Options { hevc: hevc as u32, low_power: factory.ends_with("lpenc") as u32, width: W as u32, height: H as u32, fps: 60, kbps: 20_000, quality: 0, buffer_ms: 500 })?;
    let pictures: Vec<Vec<u8>> = (0..12).map(|n| known(n, W, H)).collect();
    let mut coded = Vec::new();
    for (n, p) in pictures.iter().enumerate() {
        let (mut error, mut key, mut size): (Text, c_int, usize) = ([0; 160], 0, 0);
        let bytes = unsafe {
            let surface = secpar_va_upload(own.raw, p.as_ptr(), W, p[W * H..].as_ptr(), W, error.as_mut_ptr(), error.len());
            let at = if surface == NO_SURFACE { -1 } else { secpar_va_submit(own.raw, surface, (n == 8) as c_int, (n == 0) as c_int, &mut key, error.as_mut_ptr(), error.len()) };
            if at < 0 { std::ptr::null() } else { secpar_va_collect(own.raw, at, surface, &mut size, error.as_mut_ptr(), error.len()) }
        };
        if bytes.is_null() {
            return Err(text(&error));
        }
        coded.push(unsafe { std::slice::from_raw_parts(bytes, size) }.to_vec());
    }
    let (kind, parser) = if hevc { ("h265", "h265parse") } else { ("h264", "h264parse") };
    let pipeline = gst::parse::launch(&format!("appsrc name=in format=time caps=video/x-{kind},stream-format=byte-stream,alignment=au,framerate=60/1 ! {parser} ! {decoder} ! video/x-raw,format=NV12 ! appsink name=out sync=false"))
        .map_err(|e| e.to_string())?.downcast::<gst::Pipeline>().map_err(|_| "no pipeline")?;
    let worst = (|| {
        let source = pipeline.by_name("in").and_then(|e| e.downcast::<gstreamer_app::AppSrc>().ok()).ok_or("no source")?;
        let sink = pipeline.by_name("out").and_then(|e| e.downcast::<gstreamer_app::AppSink>().ok()).ok_or("no sink")?;
        pipeline.set_state(gst::State::Playing).map_err(|_| "its decoder didn't start")?;
        for (n, bytes) in coded.into_iter().enumerate() {
            let mut buffer = gst::Buffer::from_mut_slice(bytes);
            buffer.get_mut().unwrap().set_pts(gst::ClockTime::from_mseconds(n as u64 * 17));
            source.push_buffer(buffer).map_err(|_| "its decoder took no picture")?;
        }
        let _ = source.end_of_stream();
        let mut worst = f64::MAX;
        for (n, p) in pictures.iter().enumerate() {
            let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(1)).ok_or_else(|| format!("picture {n} can't be decoded"))?;
            worst = worst.min(difference(&sample, p, W, H)?);
        }
        if worst < GOOD { Err(format!("a picture has only {worst:.1} dB")) } else { Ok(worst) }
    })();
    // Tearing down one of GStreamer's VA pipelines can abort the process (`capture::discard`).
    crate::capture::park(pipeline);
    worst
}
/// A picture with edges and a shade that moves, as NV12.
fn known(n: usize, w: usize, h: usize) -> Vec<u8> {
    let mut p = vec![128u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            let block = ((x + n * 4) / 40 + y / 40) % 3;
            p[y * w + x] = (50 + block * 50 + (x + y + n * 2) % 64 / 2) as u8;
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            p[w * h + y * w + x * 2] = (90 + (x + n * 2) / 20 % 4 * 20) as u8;
            p[w * h + y * w + x * 2 + 1] = (90 + y / 20 % 4 * 20) as u8;
        }
    }
    p
}
fn difference(sample: &gst::Sample, p: &[u8], w: usize, h: usize) -> Result<f64, String> {
    use gstreamer_video::prelude::*;
    let info = sample.caps().and_then(|c| gstreamer_video::VideoInfo::from_caps(c).ok()).ok_or("a picture without a format")?;
    let frame = gstreamer_video::VideoFrameRef::from_buffer_ref_readable(sample.buffer().ok_or("an empty picture")?, &info).map_err(|_| "a picture that can't be read")?;
    if (info.width() as usize, info.height() as usize) != (w, h) {
        return Err(format!("a picture is {}x{}", info.width(), info.height()));
    }
    let mut sum = 0u64;
    for (plane, rows, from) in [(0, h, 0), (1, h / 2, w * h)] {
        let (data, stride) = (frame.plane_data(plane).map_err(|e| e.to_string())?, frame.plane_stride()[plane as usize] as usize);
        for y in 0..rows {
            sum += data[y * stride..][..w].iter().zip(&p[from + y * w..][..w]).map(|(a, b)| (*a as i64 - *b as i64).pow(2) as u64).sum::<u64>();
        }
    }
    Ok(10.0 * (255.0 * 255.0 * (w * h * 3 / 2) as f64 / sum.max(1) as f64).log10())
}
