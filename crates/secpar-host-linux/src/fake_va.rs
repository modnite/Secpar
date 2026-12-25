//! VA encoders for tests on machines without a GPU: GStreamer's software encoders under the VA
//! elements' names, with what matters of their behaviour (sys/va in gst-plugins-bad): setting the
//! bitrate starts over with a key frame, and a key frame request alone gives none, as before 1.26.
use gstreamer::{self as gst, glib, prelude::*, subclass::prelude::*};
use std::sync::{Mutex, atomic::{AtomicU32, Ordering}};

/// The frame at which every `vah265…` and every `vah264…` encoder fails, 0 for never.
pub static FAIL_AFTER: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// How long a `vah265…` frame takes.
pub static HEVC_MS: AtomicU32 = AtomicU32::new(0);

/// How long a frame takes in the encoders that aren't low power ones.
pub static PLAIN_MS: AtomicU32 = AtomicU32::new(0);
/// A picture with more lines is refused, 0 for no limit.
pub static REFUSE_LINES: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
pub struct Set {
    bitrate: u32,
    cpb: u32,
    key_int: u32,
    usage: u32,
}

macro_rules! fake {
    ($module:ident, $Outer:ident, $name:literal, $inner:literal, $hevc:literal) => {
glib::wrapper! {
    pub struct $Outer(ObjectSubclass<$module::FakeVa>) @extends gst::Bin, gst::Element, gst::Object;
}
mod $module {
    use super::*;
    #[derive(Default)]
    pub struct FakeVa {
        pub set: Mutex<Set>,
        pub inner: Mutex<Option<gst::Element>>,
        pub restart: Mutex<bool>,
        pub frames: AtomicU32,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for FakeVa {
        const NAME: &'static str = $name;
        type Type = super::$Outer;
        type ParentType = gst::Bin;
    }
    impl ObjectImpl for FakeVa {
        fn properties() -> &'static [glib::ParamSpec] {
            static P: std::sync::OnceLock<Vec<glib::ParamSpec>> = std::sync::OnceLock::new();
            P.get_or_init(|| {
                let uint = |name: &str| glib::ParamSpecUInt::builder(name).build();
                vec![uint("bitrate"), uint("cpb-size"), uint("key-int-max"), uint("target-usage"), glib::ParamSpecString::builder("rate-control").build()]
            })
        }
        fn set_property(&self, _: usize, value: &glib::Value, p: &glib::ParamSpec) {
            let mut set = self.set.lock().unwrap();
            match p.name() {
                "bitrate" => {
                    set.bitrate = value.get().unwrap();
                    *self.restart.lock().unwrap() = true;
                    if let Some(e) = self.inner.lock().unwrap().as_ref() {
                        e.set_property("bitrate", set.bitrate);
                    }
                }
                "cpb-size" => set.cpb = value.get().unwrap(),
                "key-int-max" => set.key_int = value.get().unwrap(),
                "target-usage" => set.usage = value.get().unwrap(),
                _ => {}
            }
        }
        fn property(&self, _: usize, p: &glib::ParamSpec) -> glib::Value {
            let set = self.set.lock().unwrap();
            match p.name() {
                "bitrate" => set.bitrate.to_value(),
                "cpb-size" => set.cpb.to_value(),
                "key-int-max" => set.key_int.to_value(),
                "target-usage" => set.usage.to_value(),
                _ => "cbr".to_value(),
            }
        }
        fn constructed(&self) {
            self.parent_constructed();
            let bin = self.obj();
            let hevc = $hevc;
            let make = |f: &str| gst::ElementFactory::make(f).build().unwrap();
            let (convert, encoder) = (make("videoconvert"), make($inner));
            encoder.set_property_from_str("tune", "zerolatency");
            encoder.set_property_from_str("speed-preset", "ultrafast");
            encoder.set_property_from_str("key-int-max", "1000");
            bin.add_many([&convert, &encoder]).unwrap();
            convert.link(&encoder).unwrap();
            let sink = gst::GhostPad::with_target(&convert.static_pad("sink").unwrap()).unwrap();
            let src = gst::GhostPad::with_target(&encoder.static_pad("src").unwrap()).unwrap();
            // Named like the real pads.
            let named = |pad: gst::GhostPad, name: &str| {
                pad.set_property("name", name);
                pad.set_active(true).unwrap();
                bin.add_pad(&pad).unwrap();
                pad
            };
            named(sink, "sink");
            let src = named(src, "src");
            src.add_probe(gst::PadProbeType::EVENT_UPSTREAM, |_, info| match &info.data {
                Some(gst::PadProbeData::Event(e)) if e.type_() == gst::EventType::CustomUpstream => gst::PadProbeReturn::Drop,
                _ => gst::PadProbeReturn::Ok,
            });
            let weak = bin.downgrade();
            encoder.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |pad, _| {
                let Some(bin) = weak.upgrade() else { return gst::PadProbeReturn::Ok };
                let me = bin.imp();
                let n = me.frames.fetch_add(1, Ordering::Relaxed) + 1;
                let fail = FAIL_AFTER[usize::from(!hevc)].load(Ordering::Relaxed);
                let most = REFUSE_LINES.load(Ordering::Relaxed) as i32;
                let lines = pad.current_caps().and_then(|c| c.structure(0)?.get::<i32>("height").ok()).unwrap_or(0);
                if fail > 0 && n >= fail || most > 0 && lines > most {
                    gst::element_error!(bin, gst::StreamError::Encode, ("Failed to encode the frame"));
                    return gst::PadProbeReturn::Drop;
                }
                let plain = PLAIN_MS.load(Ordering::Relaxed);
                if plain > 0 && $name.ends_with("Plain") {
                    std::thread::sleep(std::time::Duration::from_millis(plain as u64));
                }
                if hevc {
                    std::thread::sleep(std::time::Duration::from_millis(HEVC_MS.load(Ordering::Relaxed) as u64));
                }
                if std::mem::take(&mut *me.restart.lock().unwrap()) && n > 1 {
                    let event = gstreamer_video::DownstreamForceKeyUnitEvent::builder().all_headers(true).build();
                    pad.send_event(event);
                }
                gst::PadProbeReturn::Ok
            });
            encoder.set_property("bitrate", 2000u32);
            *self.inner.lock().unwrap() = Some(encoder);
        }
    }
    impl GstObjectImpl for FakeVa {}
    impl ElementImpl for FakeVa {}
    impl BinImpl for FakeVa {}
}
    }
}
fake!(h264, FakeH264, "SecparFakeVaH264", "x264enc", false);
fake!(hevc, FakeHevc, "SecparFakeVaHevc", "x265enc", true);
fake!(plain, FakePlain, "SecparFakeVaPlain", "x264enc", false);

/// The low power elements only, as GStreamer registers them on an Intel Arc or Core Ultra. For the
/// whole process: see [`alone`].
pub fn register(hevc: bool) {
    gst::init().unwrap();
    let rank = gst::Rank::NONE;
    gst::Element::register(None, "vah264lpenc", rank, FakeH264::static_type()).unwrap();
    if hevc {
        gst::Element::register(None, "vah265lpenc", rank, FakeHevc::static_type()).unwrap();
    }
}

/// The older H.264 encoder beside the low power one, as on Skylake to Tiger Lake.
pub fn register_plain() {
    gst::Element::register(None, "vah264enc", gst::Rank::NONE, FakePlain::static_type()).unwrap();
}

/// Runs one ignored test in a process of its own, so its encoders stay out of the others.
pub fn alone(test: &str) {
    let _ = gst::init();
    if let Some(missing) = ["x264enc", "x265enc"].iter().find(|f| gst::ElementFactory::find(f).is_none()) {
        eprintln!("skipped: the pretend VA encoders need {missing}");
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args([test, "--exact", "--ignored", "--nocapture"]).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}
