//! A client's camera on this computer (docs/stream-protocol.md, Camera): the JPEG frames its CAM
//! packets carry, decoded by GStreamer and written to a v4l2loopback device, which apps (browsers,
//! video calls, OBS) list as a webcam.
//!
//! The devices come from the v4l2loopback kernel module, which only root can load. Hosting's "Set up
//! cameras" loads it and lets the person at the seat add devices, so that every client gets one with
//! its own name. Without that, clients share the devices the owner made.
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::AppSrc;
use secpar_host_core::cam::{size, Input, Picture};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Devices that clients of this process write to now.
static IN_USE: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

/// The loopback devices Secpar may write to, (node, name): its own, and the module's unnamed default.
fn devices() -> Vec<(PathBuf, String)> {
    if !Path::new("/sys/module/v4l2loopback").exists() {
        return vec![];
    }
    std::fs::read_dir("/sys/class/video4linux")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = std::fs::read_to_string(entry.path().join("name")).ok()?.trim().to_string();
            (name.starts_with("Secpar") || name.starts_with("Dummy video device")).then(|| (Path::new("/dev").join(entry.file_name()), name))
        })
        .collect()
}

/// The name a client's camera has in apps. The module takes 31 bytes.
fn label(client: &str) -> String {
    let mut client = client.trim().to_string();
    while client.len() > 31 - "Secpar Camera ()".len() {
        client.pop();
    }
    match client.trim_end() {
        "" => "Secpar Camera".into(),
        client => format!("Secpar Camera ({client})"),
    }
}

/// Which free device a client gets: the one with its own name, else one without a client's name, else
/// any other.
fn pick(devices: &[(PathBuf, String)], in_use: &[PathBuf], label: &str) -> Option<PathBuf> {
    let rank = |name: &str| if name == label { 0 } else if name == "Secpar Camera" { 1 } else if name.starts_with("Secpar") { 2 } else { 3 };
    let mut free: Vec<_> = devices.iter().filter(|(path, _)| !in_use.contains(path)).collect();
    free.sort_by_key(|(path, name)| (rank(name), path.clone()));
    free.first().map(|(path, _)| path.clone())
}

fn ctl() -> Option<&'static str> {
    ["/usr/bin/v4l2loopback-ctl", "/usr/sbin/v4l2loopback-ctl", "/bin/v4l2loopback-ctl"].into_iter().find(|p| Path::new(p).exists())
}

/// Whether this person may add loopback devices.
fn can_add() -> bool {
    ctl().is_some() && std::fs::OpenOptions::new().read(true).write(true).open("/dev/v4l2loopback").is_ok()
}

/// Adds a device; it is ready once udev let this person write to it.
fn add(label: &str) -> Option<PathBuf> {
    let out = Command::new(ctl()?).args(["add", "-x", "1", "-n", label]).output().ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).split_whitespace().find(|w| w.starts_with("/dev/video"))?);
    let until = Instant::now() + Duration::from_secs(2);
    while std::fs::OpenOptions::new().read(true).write(true).open(&path).is_err() {
        if Instant::now() > until {
            remove(&path);
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(path)
}

/// Fails while an app has the device open. It then stays, and the same client gets it again.
fn remove(path: &Path) {
    if let Some(ctl) = ctl() {
        let _ = Command::new(ctl).arg("delete").arg(path).output();
    }
}

/// A device that one client writes to.
struct Device {
    path: PathBuf,
    added: bool,
}

impl Device {
    fn claim(client: &str) -> Result<Device, String> {
        let label = label(client);
        let mut in_use = IN_USE.lock().unwrap();
        let there = devices();
        let own = there.iter().any(|(path, name)| *name == label && !in_use.contains(path));
        let added = if !own && can_add() { add(&label) } else { None };
        let (path, added) = match added {
            Some(path) => (path, true),
            None => {
                let path = pick(&there, &in_use, &label).ok_or_else(|| if there.is_empty() { missing() } else { "Another device is using the camera here" })?;
                // One left behind because an app had it open.
                (path, own && label != "Secpar Camera" && can_add())
            }
        };
        in_use.push(path.clone());
        Ok(Device { path, added })
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if self.added {
            remove(&self.path);
        }
        IN_USE.lock().unwrap().retain(|p| *p != self.path);
    }
}

/// Whether this computer can show a client's camera: a v4l2loopback device, or leave to add one, and
/// the GStreamer elements that decode into it.
pub fn available() -> bool {
    (!devices().is_empty() || can_add())
        && gst::init().is_ok()
        && ["v4l2sink", "jpegdec", "videoconvert", "videoscale", "funnel"].iter().all(|e| gst::ElementFactory::find(e).is_some())
}

/// Whether the module is on this computer, so that "Set up cameras" can load it.
pub fn installed() -> bool {
    Path::new("/sys/module/v4l2loopback").exists()
        || ["/usr/sbin/modinfo", "/sbin/modinfo", "/usr/bin/modinfo"].into_iter().find(|p| Path::new(p).exists()).is_some_and(|p| Command::new(p).args(["-n", "v4l2loopback"]).output().is_ok_and(|o| o.status.success()))
}

/// The reason [available] is false, for Hosting settings.
pub fn missing() -> &'static str {
    if installed() { "Cameras aren't set up" } else { "Cameras need the v4l2loopback package" }
}

/// One client's camera. Dropping it stops writing to the device.
pub struct Cam {
    input: Input,
    ask: Box<dyn Fn() + Send>,
    /// 1080, or None for 720.
    pub height: Option<u32>,
    // Goes after the input, which writes to it.
    _device: Device,
}

impl Cam {
    /// `client`: the device whose camera this is; apps show the name. `ask` asks it for a full picture.
    pub fn start(client: &str, height: Option<u32>, ask: impl Fn() + Send + 'static) -> Result<Cam, String> {
        let device = Device::claim(client)?;
        gst::init().map_err(|_| "Could not initialize GStreamer")?;
        let sink = gst::ElementFactory::make("v4l2sink")
            .property("device", device.path.to_string_lossy().as_ref())
            .property("sync", false)
            .build()
            .map_err(|_| "Missing the GStreamer Video4Linux plugin")?;
        let screen = Screen::start(size(height), sink)?;
        let input = Input::start(move |picture| screen.show(picture))?;
        Ok(Cam { input, ask: Box::new(ask), height, _device: device })
    }

    /// One CAM packet: the header's frame number, piece and piece count, and its plaintext.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, payload: &[u8]) {
        if self.input.push(frame, frag, count, payload) {
            (self.ask)();
        }
    }
}

impl Drop for Cam {
    fn drop(&mut self) {
        let frames = &self.input.frames;
        if frames.dropped + frames.saved > 0 {
            eprintln!("secpar: cam: {} frames dropped, {} saved by spare packets", frames.dropped, frames.saved);
        }
    }
}

/// Pictures on their way to the device, as YUY2 of its size.
struct Screen {
    pipeline: gst::Pipeline,
    jpeg: AppSrc,
    planes: AppSrc,
    size: (u32, u32),
}

impl Screen {
    fn start((w, h): (u32, u32), sink: gst::Element) -> Result<Screen, String> {
        let make = |name: &str| gst::ElementFactory::make(name).build().map_err(|_| format!("Missing the GStreamer element {name}"));
        let source = |caps: gst::Caps| AppSrc::builder().caps(&caps).is_live(true).format(gst::Format::Time).do_timestamp(true).build();
        let caps = |name: &str| gst::Caps::builder(name).field("width", w as i32).field("height", h as i32).field("framerate", gst::Fraction::new(0, 1));
        let jpeg = source(caps("image/jpeg").build());
        // What a JPEG holds: BT.601, full range.
        let planes = source(caps("video/x-raw").field("format", "I420").field("colorimetry", "1:4:0:0").build());
        let pipeline = gst::Pipeline::new();
        let both = make("funnel")?;
        pipeline.add_many([&both, &sink]).map_err(|_| "Could not build the camera pipeline")?;
        both.link(&sink).map_err(|_| "Could not link the camera pipeline")?;
        for (src, decode) in [(&jpeg, Some("jpegdec")), (&planes, None)] {
            let (convert, scale) = (make("videoconvert")?, make("videoscale")?);
            let filter = gst::ElementFactory::make("capsfilter")
                .property("caps", gst::Caps::builder("video/x-raw").field("format", "YUY2").field("width", w as i32).field("height", h as i32).build())
                .build()
                .map_err(|_| "Missing the GStreamer element capsfilter")?;
            let decode = decode.map(make).transpose()?;
            let mut chain = vec![src.clone().upcast::<gst::Element>()];
            chain.extend(decode);
            chain.extend([convert, scale, filter]);
            pipeline.add_many(&chain).map_err(|_| "Could not build the camera pipeline")?;
            chain.push(both.clone());
            gst::Element::link_many(&chain).map_err(|_| "Could not link the camera pipeline")?;
        }
        let screen = Screen { pipeline, jpeg, planes, size: (w, h) };
        screen.pipeline.set_state(gst::State::Playing).map_err(|_| "Could not open the virtual camera (is another app writing to it?)")?;
        Ok(screen)
    }

    fn show(&self, picture: Picture) {
        let _ = match picture {
            Picture::Jpeg(data) => self.jpeg.push_buffer(gst::Buffer::from_mut_slice(data)),
            Picture::Planes(p) if (p.w as u32, p.h as u32) == self.size => self.planes.push_buffer(gst::Buffer::from_mut_slice(p.data)),
            Picture::Planes(_) => return,
        };
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_the_module() {
        assert_eq!(label("Phone"), "Secpar Camera (Phone)");
        assert_eq!(label("  "), "Secpar Camera");
        assert_eq!(label("A laptop with a long name"), "Secpar Camera (A laptop with a)");
        assert!(label("ééééééééééééééééééééé").len() <= 31);
    }

    #[test]
    fn two_clients_never_share_a_device() {
        let d = |n: u8, name: &str| (PathBuf::from(format!("/dev/video{n}")), name.to_string());
        let all = [d(4, "Dummy video device (0x0000)"), d(2, "Secpar Camera"), d(3, "Secpar Camera (Phone)")];
        let mut in_use = vec![];
        for (client, want) in [("Phone", Some(3)), ("Laptop", Some(2)), ("Tablet", Some(4)), ("Other", None)] {
            let got = pick(&all, &in_use, &label(client));
            assert_eq!(got, want.map(|n: u8| PathBuf::from(format!("/dev/video{n}"))), "{client}");
            in_use.extend(got);
        }
    }

    /// Both kinds of picture come out as the device takes them, whichever comes after which.
    #[test]
    fn jpeg_and_video_reach_the_device_alike() {
        gst::init().unwrap();
        for height in [None, Some(1080)] {
            let (w, h) = size(height);
            let sink = gstreamer_app::AppSink::builder().sync(false).max_buffers(4).build();
            let screen = Screen::start((w, h), sink.clone().upcast()).unwrap();
            let planes = secpar_cam264::Planes::from_rgb(&[200, 60, 40].repeat((w * h) as usize), w as usize, h as usize).unwrap();
            let jpeg = planes.jpeg(90).unwrap();
            for picture in [Picture::Jpeg(jpeg.clone()), Picture::Planes(planes.clone()), Picture::Planes(planes), Picture::Jpeg(jpeg)] {
                screen.show(picture);
                let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(5)).expect("a picture");
                let caps = sample.caps().unwrap().structure(0).unwrap().to_owned();
                assert_eq!((caps.get::<&str>("format"), caps.get::<i32>("width"), caps.get::<i32>("height")), (Ok("YUY2"), Ok(w as i32), Ok(h as i32)));
                let data = sample.buffer().unwrap().map_readable().unwrap();
                // Y U Y V in the middle.
                let at = (h / 2 * w * 2 + w) as usize & !3;
                for (got, want) in data[at..at + 4].iter().zip([99, 94, 99, 200]) {
                    assert!(got.abs_diff(want) <= 12, "{:?}", &data[at..at + 4]);
                }
            }
        }
    }
}
