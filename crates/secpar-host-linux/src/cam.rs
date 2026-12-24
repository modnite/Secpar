//! A client's camera on this computer (docs/stream-protocol.md, Camera): the JPEG frames its CAM
//! packets carry, decoded by GStreamer and written to a v4l2loopback device, which apps (browsers,
//! video calls, OBS) list as a webcam.
//!
//! The device itself comes from the v4l2loopback kernel module, which only root can load, so Secpar
//! uses one the owner made with `card_label="Secpar Camera"` (or the module's unnamed default).
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::AppSrc;
use secpar_host_core::cam::{Assembler, HEIGHT, WIDTH};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, atomic::{AtomicBool, Ordering}};
use std::time::Duration;

/// The v4l2loopback device to write to: one labelled Secpar first, else the module's default label.
fn device() -> Option<PathBuf> {
    if !std::path::Path::new("/sys/module/v4l2loopback").exists() {
        return None;
    }
    let mut found: Vec<(bool, String)> = std::fs::read_dir("/sys/class/video4linux")
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = std::fs::read_to_string(entry.path().join("name")).ok()?;
            let node = entry.file_name().to_string_lossy().into_owned();
            let ours = name.contains("Secpar");
            (ours || name.starts_with("Dummy video device")).then_some((ours, node))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.first().map(|(_, node)| PathBuf::from("/dev").join(node))
}

/// Whether this computer can show a client's camera: a v4l2loopback device and the GStreamer
/// elements that decode into it.
pub fn available() -> bool {
    device().is_some()
        && gst::init().is_ok()
        && ["v4l2sink", "jpegdec", "videoconvert", "videoscale"].iter().all(|e| gst::ElementFactory::find(e).is_some())
}

/// The reason [available] is false, for Hosting settings.
pub fn missing() -> &'static str {
    if std::path::Path::new("/sys/module/v4l2loopback").exists() {
        // Loaded for another app, such as OBS: loading it again does nothing, but it can take one more.
        return "Cameras need one more loopback device: sudo v4l2loopback-ctl add -x 1 -n \"Secpar Camera\"";
    }
    "Cameras need the v4l2loopback module: sudo modprobe v4l2loopback card_label=\"Secpar Camera\" exclusive_caps=1"
}

/// One client's camera. Dropping it stops writing to the device.
pub struct Cam {
    frames: mpsc::SyncSender<Vec<u8>>,
    assembler: Assembler,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Cam {
    pub fn start() -> Result<Cam, String> {
        let device = device().ok_or_else(|| missing().to_string())?;
        let (frames, rx) = mpsc::sync_channel::<Vec<u8>>(2);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("secpar-cam".into())
                .spawn(move || show(&device, rx, &stop, ready_tx))
                .map_err(|_| "Could not start the camera thread".to_string())?
        };
        let started = ready_rx.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| Err("The camera did not start".into()));
        let cam = Cam { frames, assembler: Assembler::default(), stop, worker: Some(worker) };
        started.map(|_| cam)
    }

    /// One CAM packet: the header's frame number, piece and piece count, and its plaintext.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, payload: &[u8]) {
        if let Some(jpeg) = self.assembler.push(frame, frag, count, payload) {
            // A busy decoder skips a frame rather than falling behind.
            let _ = self.frames.try_send(jpeg);
        }
    }
}

impl Drop for Cam {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if self.assembler.dropped > 0 {
            eprintln!("secpar: cam: {} frames dropped", self.assembler.dropped);
        }
    }
}

fn show(device: &std::path::Path, frames: mpsc::Receiver<Vec<u8>>, stop: &AtomicBool, ready: mpsc::Sender<Result<(), String>>) {
    let setup = (|| -> Result<(gst::Pipeline, AppSrc), String> {
        gst::init().map_err(|_| "Could not initialize GStreamer")?;
        let caps = gst::Caps::builder("image/jpeg").field("width", WIDTH as i32).field("height", HEIGHT as i32).field("framerate", gst::Fraction::new(0, 1)).build();
        let src = AppSrc::builder().caps(&caps).is_live(true).format(gst::Format::Time).do_timestamp(true).build();
        let make = |name: &str| gst::ElementFactory::make(name).build().map_err(|_| format!("Missing the GStreamer element {name}"));
        let (decode, convert, scale) = (make("jpegdec")?, make("videoconvert")?, make("videoscale")?);
        let filter = gst::ElementFactory::make("capsfilter")
            .property("caps", gst::Caps::builder("video/x-raw").field("format", "YUY2").field("width", WIDTH as i32).field("height", HEIGHT as i32).build())
            .build()
            .map_err(|_| "Missing the GStreamer element capsfilter")?;
        let sink = gst::ElementFactory::make("v4l2sink")
            .property("device", device.to_string_lossy().as_ref())
            .property("sync", false)
            .build()
            .map_err(|_| "Missing the GStreamer Video4Linux plugin")?;
        let pipeline = gst::Pipeline::new();
        let chain = [src.upcast_ref(), &decode, &convert, &scale, &filter, &sink];
        pipeline.add_many(chain).map_err(|_| "Could not build the camera pipeline")?;
        gst::Element::link_many(chain).map_err(|_| "Could not link the camera pipeline")?;
        pipeline.set_state(gst::State::Playing).map_err(|_| "Could not open the virtual camera (is another app writing to it?)")?;
        Ok((pipeline, src))
    })();
    let (pipeline, src) = match setup {
        Ok(parts) => {
            let _ = ready.send(Ok(()));
            parts
        }
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    while !stop.load(Ordering::Relaxed) {
        let Ok(jpeg) = frames.recv_timeout(Duration::from_millis(100)) else { continue };
        if src.push_buffer(gst::Buffer::from_mut_slice(jpeg)).is_err() {
            break;
        }
    }
    let _ = src.end_of_stream();
    let _ = pipeline.set_state(gst::State::Null);
}
